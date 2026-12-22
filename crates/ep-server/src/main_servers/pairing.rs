//! Ein Admin auf Server 1 verbindet einen neuen, leeren Server als Server 2 oder
//! findet Server 2 nach dem Einspielen eines Backups wieder.

use ep_core::{MainServer, Person, RoleChangeError, ServerList, SignedServerList};
use ep_store::Store;
use ep_sync::{PublicKey, SecretKey, forgotten_lists};
use tracing::info;

use super::link::{Expected, LinkError, greet, send_lists};
use crate::{auth::normalize_code, server::AppState, sync::server_key};

/// Verbindet den Server unter `address`, wenn `code` aus seinem Protokoll stammt.
///
/// Server 2 speichert zuerst, Server 1 danach. Bricht es dazwischen ab, weiß
/// Server 1 noch von nichts, und derselbe Aufruf geht noch einmal: Server 2
/// nimmt den Code an, bis die Konten angekommen sind.
pub async fn pair(
    state: &AppState,
    actor: Person,
    own_address: String,
    address: String,
    code: &str,
) -> Result<(), LinkError> {
    let store = &state.store;
    let key = server_key(state).await?;
    let known = store.server_lists().await?;
    let current = known.last().map(|signed| &signed.list);
    if current.is_some_and(|list| list.second().is_some()) {
        return Err(RoleChangeError::SecondServerExists.into());
    }
    let own_key = ep_core::PublicKey::from(key.public());

    let mut greeted = greet(&address, key, Expected::Code(&normalize_code(code))).await?;
    let base = current.cloned().unwrap_or_else(|| {
        ServerList::new(MainServer {
            key: own_key,
            address: own_address,
        })
    });
    let second = MainServer {
        key: greeted.second.into(),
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
    if known.is_some_and(|list| list.second().is_some()) {
        return Err(RoleChangeError::SecondServerExists.into());
    }
    let key = server_key(state).await?;
    let greeted = greet(address, key, Expected::Lists).await?;
    recover_lists(&state.store, key, greeted.second, &greeted.lists).await
}

/// Übernimmt von Server 2 neuere Serverlisten, wenn dieser Server danach immer
/// noch Server 1 ist.
///
/// Wurde Server 2 inzwischen befördert, ändert sich hier nichts. Sonst gäbe es
/// zwei Server, die endgültig bestätigen.
pub async fn recover_lists(
    store: &Store,
    key: &SecretKey,
    second: PublicKey,
    received: &[SignedServerList],
) -> Result<(), LinkError> {
    let known = store.server_list().await?;
    let missing = forgotten_lists(key.public(), second, known.as_ref(), received)
        .map_err(|_| LinkError::BadSignature)?
        .ok_or(LinkError::NewerList)?;
    let term = known.map(|list| list.term());
    if !store.add_server_lists(term, &missing).await? {
        // Die Liste hat sich gerade geändert. Der nächste Versuch beginnt neu.
        return Err(LinkError::Lost);
    }
    info!("Die Serverliste ist nach dem Backup wieder auf dem neuesten Stand");
    Ok(())
}
