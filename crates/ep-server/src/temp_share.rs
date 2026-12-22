//! Tempshare: reicht Dateien vom Originalgerät an Empfänger weiter, ohne sie zu
//! speichern. Den Ablauf beschreibt `docs/server.md`.
//!
//! Dateinamen, Links und Schlüssel gehören nicht ins Protokoll.

mod connection;
mod download;
mod local_address;
mod page;
mod relay;

use axum::http::Method;
use ep_core::{Object, Permission};
use ep_sync::temp_share::PATH;

use crate::{
    auth::SignedIn,
    error::ApiError,
    server::{AppState, Endpoint},
};

pub use relay::Relay;

pub fn endpoints() -> [Endpoint; 7] {
    [
        Endpoint::new(Method::GET, PATH, connection::connect),
        Endpoint::new(Method::GET, "/s/{link}", page::show),
        Endpoint::new(Method::POST, "/s/{link}", page::enter_password).also_while_standing_in(),
        Endpoint::new(Method::GET, "/s/{link}/{file}", download::download),
        Endpoint::new(Method::GET, local_address::PATH, local_address::show),
        Endpoint::new(Method::PUT, local_address::PATH, local_address::save),
        Endpoint::new(Method::DELETE, local_address::PATH, local_address::remove),
    ]
}

/// Beendet alle Tempshares, deren Absender nicht mehr teilen darf oder abgemeldet
/// ist, auch wenn dessen Gerät gerade getrennt ist.
pub async fn recheck(state: &AppState) {
    for (connection, owner) in state.temp_shares.owners() {
        let is_over = match owner.reload(state).await {
            Ok(owner) => !may_share(&owner),
            // Bei einem Fehler der Datenbank ist nichts entschieden.
            Err(error) => matches!(error, ApiError::NotSignedIn),
        };
        if is_over {
            state.temp_shares.end_connection(connection);
        }
    }
}

fn may_share(owner: &SignedIn) -> bool {
    let person = owner.person;
    person
        .check(Permission::ShareTemporarily, Object::TempShare)
        .is_ok()
}
