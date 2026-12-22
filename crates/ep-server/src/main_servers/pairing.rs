//! Ein Admin auf Server 1 verbindet einen neuen, leeren Server als Server 2.

use ep_core::{MainServer, Person, RoleChangeError, ServerList};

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
