//! Tempshare: reicht Dateien vom Originalgerät an Empfänger weiter, ohne sie zu
//! speichern. Den Ablauf beschreibt `docs/server.md`.
//!
//! Dateinamen, Links und Schlüssel gehören nicht ins Protokoll.

mod connection;
mod local_address;

use std::sync::Arc;

use axum::{
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
};
use ep_core::{Id, Object, Permission};
use ep_share_relay::{
    CHECKSUM, FILE, Host, Owner, PAGE, Relay, checksum, download, enter_password, show,
};
use ep_sync::temp_share::PATH;
use tokio::sync::watch;

use crate::{
    auth::{Password, SignedIn},
    caldav::is_protected,
    error::ApiError,
    server::{AppState, Endpoint},
};

/// Alle laufenden Tempshares.
#[derive(Default)]
pub struct TempShares {
    pub relay: Arc<Relay<SignedIn>>,
    /// Meldet nur, dass sich etwas geändert hat. Die Adresse steht im Speicher.
    local_address: watch::Sender<()>,
}

impl TempShares {
    fn local_address_changed(&self) {
        self.local_address.send_replace(());
    }

    fn watch_local_address(&self) -> watch::Receiver<()> {
        self.local_address.subscribe()
    }
}

impl Owner for SignedIn {
    fn account(&self) -> Id {
        self.person.account().id()
    }

    fn name(&self) -> &str {
        self.name.as_str()
    }
}

impl Host for AppState {
    type Owner = SignedIn;

    fn relay(&self) -> &Arc<Relay<SignedIn>> {
        &self.temp_shares.relay
    }

    async fn matches(&self, password: String, hash: String) -> Result<bool, Response> {
        let matching = self.auth.matches(Password::from(password), hash);
        matching.await.map_err(IntoResponse::into_response)
    }

    fn is_protected(&self, headers: &HeaderMap) -> bool {
        is_protected(headers)
    }
}

pub fn endpoints() -> [Endpoint; 8] {
    [
        Endpoint::new(Method::GET, PATH, connection::connect),
        Endpoint::new(Method::GET, PAGE, show::<AppState>),
        Endpoint::new(Method::POST, PAGE, enter_password::<AppState>).also_while_standing_in(),
        Endpoint::new(Method::GET, FILE, download::<AppState>),
        Endpoint::new(Method::GET, CHECKSUM, checksum::<AppState>),
        Endpoint::new(Method::GET, local_address::PATH, local_address::show),
        Endpoint::new(Method::PUT, local_address::PATH, local_address::save),
        Endpoint::new(Method::DELETE, local_address::PATH, local_address::remove),
    ]
}

/// Beendet alle Tempshares, deren Absender nicht mehr teilen darf oder abgemeldet
/// ist, auch wenn dessen Gerät gerade getrennt ist.
pub async fn recheck(state: &AppState) {
    for (connection, owner) in state.temp_shares.relay.owners() {
        let is_over = match owner.reload(state).await {
            Ok(owner) => !may_share(&owner),
            // Bei einem Fehler der Datenbank ist nichts entschieden.
            Err(error) => matches!(error, ApiError::NotSignedIn),
        };
        if is_over {
            state.temp_shares.relay.end_connection(connection);
        }
    }
}

fn may_share(owner: &SignedIn) -> bool {
    let person = owner.person;
    person
        .check(Permission::ShareTemporarily, Object::TempShare)
        .is_ok()
}
