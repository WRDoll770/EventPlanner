//! Der zweite Hauptserver: verbinden, Zustand zeigen und auf Server 2 alles
//! sperren, was nur Server 1 darf. Den Ablauf beschreibt
//! `docs/ZWEITER-SERVER.md`.

mod copier;
mod fetcher;
mod link;
mod pairing;
mod receiver;
mod seal;

use axum::{
    Json,
    extract::{Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use ep_core::{Denied, Id, Role, ServerList, Term};
use ep_store::{Store, StoreError};
use ep_sync::{SecretKey, client::device_key, peer};
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::{
    auth::{Body, SignedIn},
    error::ApiError,
    server::{AppState, Endpoint},
    sync::server_key,
};

pub use copier::Copier;
use copier::{CopyStatus, Link};
pub use link::LinkError;
pub use receiver::Receiving;

/// Unter dieser Kennung liegen angefangene Dateien vom anderen Hauptserver. Sie
/// bleibt gleich, damit eine Übertragung nach einem Neustart weitergehen kann.
const UPLOADS: Id = Id::from_u128(0x4576_656e_7450_6c61_6e6e_6572_5365_7232);

pub fn endpoints() -> [Endpoint; 4] {
    [
        Endpoint::new(Method::GET, "/api/main-servers", show),
        Endpoint::new(Method::POST, "/api/main-servers/second", connect_second),
        Endpoint::new(
            Method::POST,
            "/api/main-servers/second/reconnect",
            reconnect_second,
        ),
        Endpoint::new(Method::GET, peer::PATH, receiver::connect),
    ]
}

/// Die Nummer der geltenden Serverliste, wenn dieser Server endgültig bestätigen
/// darf. Sonst `None`.
pub async fn final_term(state: &AppState) -> Result<Option<Term>, StoreError> {
    final_term_for(&state.store, server_key(state).await?).await
}

async fn final_term_for(store: &Store, key: &SecretKey) -> Result<Option<Term>, StoreError> {
    let own_key = key.public().into();
    Ok(match store.server_list().await? {
        None => Some(Term::default()),
        Some(list) => (list.role_of(own_key) == Some(Role::First)).then(|| list.term()),
    })
}

async fn is_first(state: &AppState, list: &ServerList) -> Result<bool, StoreError> {
    let own_key = server_key(state).await?.public();
    Ok(list.role_of(own_key.into()) == Some(Role::First))
}

/// Hat dieser Server gerade die Rolle von Server 2?
pub async fn is_second(store: &Store) -> Result<bool, StoreError> {
    let Some(list) = store.server_list().await? else {
        return Ok(false);
    };
    let own_key = device_key(store).await?.public();
    Ok(list.role_of(own_key.into()) != Some(Role::First))
}

/// Server 2 hält bisher nur eine Kopie. Was hier jemand änderte, würde die
/// nächste Übertragung überschreiben. Deshalb lehnt er alles andere ab.
/// Weiterleiten und Einspringen kommen mit #81.
pub async fn only_on_first(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if ["/health", peer::PATH].contains(&request.uri().path()) {
        return next.run(request).await;
    }
    match first_elsewhere(&state).await {
        Ok(None) => next.run(request).await,
        Ok(Some(address)) => ApiError::SecondServer(address).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Die Adresse von Server 1, wenn dieser hier es nicht ist.
async fn first_elsewhere(state: &AppState) -> Result<Option<String>, StoreError> {
    let Some(list) = state.store.server_list().await? else {
        return Ok(None);
    };
    let is_first = is_first(state, &list).await?;
    Ok((!is_first).then(|| list.first().address.clone()))
}

fn check_admin(signed_in: &SignedIn) -> Result<(), ApiError> {
    if signed_in.person.is_admin() {
        Ok(())
    } else {
        Err(Denied::NotAdmin.into())
    }
}

#[derive(Serialize)]
struct MainServersInfo {
    /// Fehlt, solange es keinen zweiten Hauptserver gibt.
    first: Option<String>,
    second: Option<SecondInfo>,
}

#[derive(Serialize)]
struct SecondInfo {
    address: String,
    is_connected: bool,
    /// Hat Server 2 gerade alles, was Server 1 hat?
    is_complete: bool,
    /// So viele Änderungen fehlen Server 2 noch. Fehlt, wenn er sich seit dem
    /// Start von Server 1 noch nicht gemeldet hat.
    missing_changes: Option<u64>,
    /// So viele Dateien fehlen ihm noch, soweit Server 1 das schon weiß.
    missing_files: usize,
    /// So viele Dateien holt sich Server 1 gerade von ihm zurück.
    returning_files: usize,
    /// Warum die Verbindung getrennt ist oder eine Datei nicht ankommt.
    problem: Option<String>,
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<Json<MainServersInfo>, ApiError> {
    check_admin(&signed_in)?;
    let list = state.store.server_list().await?;
    let second = match list.as_ref().and_then(ServerList::second) {
        Some(second) => Some(second_info(&state, second.address.clone()).await?),
        None => None,
    };
    Ok(Json(MainServersInfo {
        first: list.map(|list| list.first().address.clone()),
        second,
    }))
}

async fn second_info(state: &AppState, address: String) -> Result<SecondInfo, ApiError> {
    // Zuerst der Zustand. Kommt danach etwas dazu, fehlt es höchstens zu Unrecht.
    let CopyStatus {
        link,
        stored,
        rows,
        files,
    } = state.copier.status();
    let latest = state.store.last_confirmation().await?;
    let latest = latest.map_or(0, |last| last.place.number);
    let has_rows = rows == Some(state.store.copy_revision().await?);
    let missing_changes = stored.map(|stored| latest.saturating_sub(stored));
    let is_connected = matches!(link, Link::Online);
    let problem = match link {
        Link::Offline(problem) => Some(problem),
        Link::Connecting => None,
        Link::Online if files.damaged > 0 => Some(format!(
            "{} Dateien sind auf Server 1 beschädigt und lassen sich nicht übertragen",
            files.damaged
        )),
        Link::Online if files.unusable > 0 => Some(format!(
            "{} Dateien fehlen auf Server 1 und sind auch auf Server 2 beschädigt",
            files.unusable
        )),
        Link::Online => None,
    };
    Ok(SecondInfo {
        address,
        is_connected,
        is_complete: is_connected
            && has_rows
            && missing_changes == Some(0)
            && files.are_compared
            && files.missing == 0,
        missing_changes,
        missing_files: files.missing,
        returning_files: files.returning,
        problem,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecondServer {
    /// Adresse des neuen Servers.
    address: String,
    /// Der Einmalcode aus seinem Protokoll.
    code: String,
    /// Unter dieser Adresse ist der Server erreichbar, der die Anfrage bekommt.
    own_address: String,
}

async fn connect_second(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<SecondServer>,
) -> Result<impl IntoResponse, ApiError> {
    check_admin(&signed_in)?;
    let address = peer::normalize_address(&request.address)?;
    let own_address = peer::normalize_address(&request.own_address)?;
    pairing::pair(
        &state,
        signed_in.person,
        own_address,
        address.clone(),
        &request.code,
    )
    .await?;
    info!("Server 2 ist verbunden. Die Übertragung beginnt");
    state.copier.wake();
    let info = second_info(&state, address).await?;
    Ok((StatusCode::CREATED, Json(info)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormerSecond {
    /// Adresse von Server 2.
    address: String,
}

/// Nach dem Einspielen eines Backups, das Server 2 noch nicht kennt.
async fn reconnect_second(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<FormerSecond>,
) -> Result<Json<SecondInfo>, ApiError> {
    check_admin(&signed_in)?;
    let address = peer::normalize_address(&request.address)?;
    pairing::reconnect(&state, &address).await?;
    state.copier.wake();
    Ok(Json(second_info(&state, address).await?))
}
