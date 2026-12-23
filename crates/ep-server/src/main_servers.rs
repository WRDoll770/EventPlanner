//! Der zweite Hauptserver: verbinden, Zustand zeigen, weiterleiten, einspringen und
//! die Rollen ändern. Den Ablauf beschreibt `docs/ZWEITER-SERVER.md`.

mod copier;
mod deputy;
mod fetcher;
mod forward;
mod gate;
mod interim;
mod link;
mod pairing;
mod receiver;
mod request;
mod seal;
mod website;

use axum::{
    Json,
    extract::State,
    http::{Method, StatusCode},
    response::IntoResponse,
};
use ep_core::{Denied, Id, Person, Role, ServerList, Term};
use ep_store::{Store, StoreError};
use ep_sync::{SecretKey, client::device_key, peer};
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::{
    auth::{Body, SignedIn, normalize_code},
    error::ApiError,
    server::{AppState, Endpoint},
    sync::server_key,
};

pub use copier::Copier;
use copier::{CopyStatus, Link};
pub use deputy::{Deputy, distribute, spawn, through_gate};
pub use forward::FORWARDED_HOST;
pub use gate::Gate;
pub use link::LinkError;
pub use receiver::Receiving;
pub use request::{Joining, Requests};
pub use website::{ListedWebsite, answer_preflight, is_preflight};

const SWAP: &str = "/api/main-servers/swap";
const PROMOTE: &str = "/api/main-servers/promote";

/// Unter dieser Kennung liegen angefangene Dateien vom anderen Hauptserver. Sie
/// bleibt gleich, damit eine Übertragung nach einem Neustart weitergehen kann.
const UPLOADS: Id = Id::from_u128(0x4576_656e_7450_6c61_6e6e_6572_5365_7232);

pub fn endpoints() -> [Endpoint; 12] {
    let [ask, accept, decline, join, leave] = request::endpoints();
    [
        Endpoint::new(Method::GET, "/api/main-servers", show),
        Endpoint::new(Method::POST, "/api/main-servers/second", connect_second),
        Endpoint::new(Method::DELETE, "/api/main-servers/second", remove_second),
        Endpoint::new(
            Method::POST,
            "/api/main-servers/second/reconnect",
            reconnect_second,
        ),
        Endpoint::new(Method::POST, SWAP, swap),
        Endpoint::new(Method::POST, PROMOTE, promote).also_while_standing_in(),
        Endpoint::new(Method::GET, peer::PATH, receiver::connect),
        ask,
        accept,
        decline,
        join,
        leave,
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

/// Hat dieser Server gerade die Rolle von Server 2?
pub async fn is_second(store: &Store) -> Result<bool, StoreError> {
    let Some(list) = store.server_list().await? else {
        return Ok(false);
    };
    let own_key = device_key(store).await?.public();
    Ok(list.role_of(own_key.into()) != Some(Role::First))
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
    /// Springt Server 2 gerade ein? Dann ist über seine Kopie nichts bekannt.
    is_standing_in: bool,
    /// Neue Server, die Server 2 werden möchten.
    requests: Vec<request::OpenRequest>,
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
        is_standing_in: state.provisional_after.is_some(),
        requests: state.requests.open(),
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
    let code = normalize_code(&request.code);
    pair(&state, signed_in.person, own_address, address, &code).await
}

/// Verbindet Server 2 und beginnt mit der Kopie.
async fn pair(
    state: &AppState,
    actor: Person,
    own_address: String,
    address: String,
    code: &[u8],
) -> Result<(StatusCode, Json<SecondInfo>), ApiError> {
    pairing::pair(state, actor, own_address, address.clone(), code).await?;
    info!("Server 2 ist verbunden. Die Übertragung beginnt");
    state.requests.clear();
    state.copier.roles_changed();
    let info = second_info(state, address).await?;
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
    state.copier.roles_changed();
    Ok(Json(second_info(&state, address).await?))
}

#[derive(Serialize)]
struct Removed {
    /// Weiß Server 2 schon davon? Sonst erfährt er es, sobald er Server 1 wieder
    /// erreicht.
    was_told: bool,
}

/// Trennt Server 2. Geht nur auf Server 1, auch wenn Server 2 gerade aus ist.
async fn remove_second(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<Json<Removed>, ApiError> {
    check_admin(&signed_in)?;
    let second = pairing::remove(&state, signed_in.person).await?;
    state.copier.roles_changed();
    info!("Server 2 ist getrennt, auf Wunsch eines Admins");
    let was_told = pairing::tell_removed(&state, &second).await;
    Ok(Json(Removed { was_told }))
}

/// Tauscht die Rollen. Geht nur auf Server 1 und nur, wenn Server 2 alles hat.
async fn swap(State(state): State<AppState>, signed_in: SignedIn) -> Result<StatusCode, ApiError> {
    check_admin(&signed_in)?;
    state.deputy.swap(signed_in.person).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Macht Server 2 zu Server 1. Geht nur auf Server 2 und nur, wenn Server 1 nicht
/// erreichbar ist.
async fn promote(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<StatusCode, ApiError> {
    check_admin(&signed_in)?;
    state.deputy.promote(signed_in.person).await?;
    Ok(StatusCode::NO_CONTENT)
}
