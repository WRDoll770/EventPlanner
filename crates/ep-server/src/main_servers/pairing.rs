//! Ein Admin auf Server 1 verbindet einen neuen, leeren Server als Server 2 oder
//! findet Server 2 nach dem Einspielen eines Backups wieder. Danach gleichen beide
//! bei jedem Verbinden ihre Serverlisten ab.

use std::time::Duration;

use ep_core::{
    ListComparison, MainServer, Person, RoleChangeError, ServerList, SignedServerList,
    compare_lists,
};
use ep_store::Store;
use ep_sync::{PublicKey, SecretKey, accept_lists, forgotten_lists};
use tokio::time::timeout;
use tracing::{info, warn};

use super::link::{Expected, Greeted, LinkError, greet, send_lists};
use crate::{error::ApiError, server::AppState, sync::server_key};

/// So lange wartet das Trennen darauf, dass Server 2 davon erfährt.
#[allow(dead_code)]
const TELL_TIMEOUT: Duration = Duration::from_secs(5);

/// Verbindet den Server unter `address`, wenn er `code` kennt: den Einmalcode aus
/// seinem Protokoll oder das Geheimnis aus seiner [Anfrage](super::request).
///
/// Server 2 speichert zuerst, Server 1 danach. Bricht es dazwischen ab, weiß
/// Server 1 noch von nichts, und derselbe Aufruf geht noch einmal: Server 2
/// nimmt den Code an, bis die Konten angekommen sind.
pub async fn pair(
    state: &AppState,
    actor: Person,
    own_address: String,
    address: String,
    code: &[u8],
) -> Result<(), LinkError> {
    let store = &state.store;
    let key = server_key(state).await?;
    let known = store.server_lists().await?;
    let current = known.last().map(|signed| &signed.list);
    if current.is_some_and(|list| list.second().is_some()) {
        return Err(RoleChangeError::SecondServerExists.into());
    }
    let own_key = ep_core::PublicKey::from(key.public());

    let mut greeted = greet(&address, key, Expected::Code(code)).await?;
    let base = current.cloned().unwrap_or_else(|| {
        ServerList::new(MainServer {
            key: own_key,
            address: own_address,
        })
    });
    let second = MainServer {
        key: greeted.other.into(),
        address,
    };
    let list = base.connect_second(actor, own_key, second)?;
    let mut new = Vec::new();
    if current.is_none() {
        new.push(key.sign_list(base));
    }
    new.push(key.sign_list(list));

    let all = [&known[..], &new[..]].concat();
    send_lists(&mut greeted.sender, &mut greeted.receiver, all).await?;
    let term = current.map(ServerList::term);
    if !store.add_server_lists(term, &new).await? {
        // Jemand anderes war gleichzeitig schneller.
        return Err(RoleChangeError::SecondServerExists.into());
    }
    Ok(())
}

/// Findet Server 2 unter `address` wieder, wenn dieser Server ein Backup aus der
/// Zeit vor dem Verbinden eingespielt hat.
///
/// Ein Einmalcode ist nicht nötig: Server 2 erkennt Server 1 an dessen Schlüssel,
/// denn der steht im Backup. Server 1 erkennt Server 2 an der Serverliste, die er
/// früher selbst unterschrieben hat.
pub async fn reconnect(state: &AppState, address: &str) -> Result<(), LinkError> {
    let known = state.store.server_list().await?;
    if known.as_ref().is_some_and(|list| list.second().is_some()) {
        return Err(RoleChangeError::SecondServerExists.into());
    }
    let key = server_key(state).await?;
    let greeted = greet(address, key, Expected::Lists).await?;
    let known = known.as_ref();
    adopt_lists(&state.store, key, known, greeted.other, &greeted.lists).await
}

/// Nimmt Server 2 aus der Serverliste und liefert, wer er war.
///
/// Was er beim Einspringen angenommen und noch nicht zurückgebracht hat, liegt
/// noch auf den Geräten. Sie senden es neu, denn es war nie endgültig bestätigt.
pub async fn remove(state: &AppState, actor: Person) -> Result<MainServer, ApiError> {
    let key = server_key(state).await?;
    let list = state.store.server_list().await?;
    let list = list.ok_or(RoleChangeError::NoSecondServer)?;
    let new = list.remove_second(actor, key.public().into())?;
    let second = list.second().cloned();
    let second = second.ok_or(RoleChangeError::NoSecondServer)?;
    let known = Some(list.term());
    if !state
        .store
        .add_server_lists(known, &[key.sign_list(new)])
        .await?
    {
        return Err(ApiError::ServerChanging);
    }
    Ok(second)
}

/// Sagt dem früheren Server 2, dass er keiner mehr ist. `false`, wenn er gerade
/// nicht antwortet. Er fragt dann selbst nach, siehe [`Copier::announce_again`].
///
/// [`Copier::announce_again`]: super::Copier::announce_again
pub async fn tell_removed(state: &AppState, second: &MainServer) -> bool {
    let started = std::time::Instant::now();
    let tell = async {
        let key = server_key(state).await?;
        let mut greeted = greet(&second.address, key, Expected::Key(second.key)).await?;
        eprintln!("DIAG begruesst nach {:?}", started.elapsed());
        exchange_lists(&state.store, key, &mut greeted).await
    };
    let told = timeout(Duration::from_secs(60), tell).await;
    eprintln!("DIAG fertig nach {:?}: {told:?}", started.elapsed());
    match told {
        Ok(Ok(())) => true,
        Ok(Err(problem)) => {
            warn!("Server 2 weiß noch nicht, dass er getrennt ist: {problem}");
            false
        }
        Err(_) => false,
    }
}

/// Gleicht die Serverlisten ab. Danach haben beide Server dieselben.
///
/// Ist dieser Server nach der neuesten nicht mehr Server 1, kommt
/// [`LinkError::Replaced`]. Die neue Rolle gilt dann schon.
pub async fn exchange_lists(
    store: &Store,
    key: &SecretKey,
    greeted: &mut Greeted,
) -> Result<(), LinkError> {
    let ours = store.server_lists().await?;
    match compare_lists(&ours, &greeted.lists) {
        ListComparison::Same => Ok(()),
        ListComparison::TheirsIsOlder(known) => {
            let is_new = |term| known.is_none_or(|known| term > known);
            let missing = ours.into_iter().filter(|s| is_new(s.list.term()));
            send_lists(
                &mut greeted.sender,
                &mut greeted.receiver,
                missing.collect(),
            )
            .await
        }
        ListComparison::TheirsIsNewer => {
            let known = ours.last().map(|signed| &signed.list);
            adopt_lists(store, key, known, greeted.other, &greeted.lists).await
        }
        ListComparison::Conflict(term) => Err(LinkError::ListConflict(term)),
    }
}

/// Übernimmt neuere Serverlisten, etwa nach einer Beförderung oder dem Einspielen
/// eines Backups. Unterschrieben haben muss sie einer der bekannten Hauptserver.
async fn adopt_lists(
    store: &Store,
    key: &SecretKey,
    known: Option<&ServerList>,
    other: PublicKey,
    received: &[SignedServerList],
) -> Result<(), LinkError> {
    // Ohne eine bekannte Liste ist der andere ein Fremder. Von ihm lässt sich
    // dieser Server die Rolle nicht nehmen.
    let Some(known) = known else {
        return recover_lists(store, key, other, received).await;
    };
    let missing = received.iter().filter(|s| s.list.term() > known.term());
    let missing: Vec<_> = missing.cloned().collect();
    let newest = accept_lists(Some(known), &missing).map_err(|_| LinkError::BadSignature)?;
    let newest = newest.ok_or(LinkError::Protocol)?;
    let own_role = newest.role_of(key.public().into());
    if newest.role_of(other.into()).is_none() {
        return Err(LinkError::NewerList);
    }
    if !store.add_server_lists(Some(known.term()), &missing).await? {
        // Die Liste hat sich gerade geändert. Der nächste Versuch beginnt neu.
        return Err(LinkError::Lost);
    }
    if own_role == known.role_of(key.public().into()) {
        info!("Die Serverliste ist wieder auf dem neuesten Stand");
        return Ok(());
    }
    if own_role.is_none() {
        warn!("Ein Admin hat diesen Server getrennt. Er ist kein Hauptserver mehr");
    } else {
        warn!("Inzwischen haben die Hauptserver andere Rollen. Dieser Server übernimmt seine neue");
    }
    Err(LinkError::Replaced)
}

/// Übernimmt nach dem Einspielen eines Backups von Server 2 die vergessenen
/// Serverlisten, wenn dieser Server danach immer noch Server 1 ist.
///
/// Wurde Server 2 inzwischen befördert, ändert sich hier nichts. Sonst gäbe es
/// zwei Server, die endgültig bestätigen.
async fn recover_lists(
    store: &Store,
    key: &SecretKey,
    second: PublicKey,
    received: &[SignedServerList],
) -> Result<(), LinkError> {
    let missing = forgotten_lists(key.public(), second, None, received)
        .map_err(|_| LinkError::BadSignature)?
        .ok_or(LinkError::NewerList)?;
    if !store.add_server_lists(None, &missing).await? {
        // Die Liste hat sich gerade geändert. Der nächste Versuch beginnt neu.
        return Err(LinkError::Lost);
    }
    info!("Die Serverliste ist nach dem Backup wieder auf dem neuesten Stand");
    Ok(())
}
