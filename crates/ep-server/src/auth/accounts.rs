//! Nutzerverwaltung: Konten ansehen, sperren und löschen, Rechte schalten, Protokoll.
//!
//! Den Adminstatus zeigt sie nur an. Eine Adresse, um ihn zu ändern, gibt es nicht.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{FromRequestParts, Path, Query, State, rejection::QueryRejection},
    http::{StatusCode, request::Parts},
};
use ep_core::{AccountName, Id, InitialSetup, Permission, Person};
use ep_store::{AccountOverview, LoginSource, PermissionChange, Store, StoreError};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use tracing::info;

use super::{AccountInfo, Body, OidcSettings, SignedIn, now, oidc::Oidc};
use crate::{error::ApiError, server::AppState, temp_share};

/// So viele Einträge des Protokolls kommen höchstens auf einmal.
pub const LOG_PAGE: u32 = 100;

/// Eine angemeldete Person, die Konten verwalten darf. Alle anderen lehnt der
/// Server ab, bevor er die Anfrage liest.
pub struct Admin(Person);

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let person = SignedIn::from_request_parts(parts, state).await?.person;
        person.check_account_overview()?;
        Ok(Self(person))
    }
}

#[derive(Serialize)]
pub struct ListedAccount {
    #[serde(flatten)]
    info: AccountInfo,
    is_local: bool,
    is_blocked: bool,
}

pub async fn list(
    State(state): State<AppState>,
    Admin(_): Admin,
) -> Result<Json<Vec<ListedAccount>>, ApiError> {
    let setup = state.store.initial_setup().await?;
    let accounts = state.store.accounts().await?;
    let oidc = state.auth.oidc.active().await;
    let list = accounts.into_iter().map(|overview| {
        // Ohne den Anbieter kann sich die Person nicht anmelden und ist deshalb auch
        // kein Admin.
        let person = person(&overview, &setup, oidc.as_deref())
            .unwrap_or_else(|| Person::from_keycloak_login(overview.account, None));
        ListedAccount {
            info: AccountInfo::new(person, &overview.name),
            is_local: overview.source == LoginSource::Local,
            is_blocked: overview.is_blocked,
        }
    });
    Ok(Json(list.collect()))
}

/// Die Person zu einem Konto. `None`, wenn sie sich nach den Einstellungen nicht über
/// den Anbieter anmelden darf.
fn person(overview: &AccountOverview, setup: &InitialSetup, oidc: Option<&Oidc>) -> Option<Person> {
    match &overview.source {
        LoginSource::Local => Some(Person::from_local_login(overview.account, setup)),
        LoginSource::Oidc {
            issuer,
            access_role,
            admin_role,
        } => oidc?.person(
            overview.account,
            issuer,
            access_role.as_deref(),
            admin_role.as_deref(),
        ),
    }
}

/// Alle, die sich gerade anmelden dürfen, mit ihren Rechten.
pub async fn people(store: &Store, oidc: &OidcSettings) -> Result<HashMap<Id, Person>, StoreError> {
    let setup = store.initial_setup().await?;
    let revoked = store.revoked_oidc_accounts().await?;
    let oidc = oidc.active().await;
    let accounts = store.accounts().await?;
    Ok(accounts
        .iter()
        .filter(|overview| !overview.is_blocked && !revoked.contains(&overview.account.id()))
        .filter_map(|overview| person(overview, &setup, oidc.as_deref()))
        .map(|person| (person.account().id(), person))
        .collect())
}

/// Wird das Konto Owner eines Projekts, das es angelegt hat? Siehe
/// [`Person::owns_new_projects`].
pub fn owns_new_projects(people: &HashMap<Id, Person>, account: Id) -> bool {
    people
        .get(&account)
        .copied()
        .is_some_and(Person::owns_new_projects)
}

#[derive(Serialize)]
pub struct ListedName {
    id: String,
    name: String,
    is_blocked: bool,
    is_deleted: bool,
}

/// Die Namen aller Konten für alle Angemeldeten, auch gesperrter und gelöschter,
/// weil deren Einträge bleiben. Ob jemand gesperrt oder gelöscht ist, steht dabei,
/// damit niemand vergeblich eine Nachricht schreibt. Rechte sehen nur Admins.
pub async fn list_names(
    State(state): State<AppState>,
    _: SignedIn,
) -> Result<Json<Vec<ListedName>>, ApiError> {
    let accounts = state.store.account_names().await?;
    let names = accounts.into_iter().map(|account| ListedName {
        id: account.id.to_string(),
        name: account.name.as_str().to_owned(),
        is_blocked: account.is_blocked,
        is_deleted: account.is_deleted,
    });
    Ok(Json(names.collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRequest {
    #[serde(deserialize_with = "read_id")]
    account: Id,
    #[serde(deserialize_with = "read_permission")]
    permission: Permission,
    enabled: bool,
}

/// Wirkt sofort, auch bei Geräten, die gerade verbunden sind: Der Server liest
/// die Rechte bei jeder Anfrage und jeder Änderung neu.
pub async fn change_permission(
    State(state): State<AppState>,
    Admin(author): Admin,
    Body(request): Body<PermissionRequest>,
) -> Result<StatusCode, ApiError> {
    let PermissionRequest {
        account,
        permission,
        enabled,
    } = request;
    let exists = state
        .store
        .change_permission(author, account, permission, enabled, now())
        .await??;
    if !exists {
        return Err(ApiError::UnknownAccount);
    }
    // Ohne das Recht „Kurz teilen“ enden laufende Tempshares sofort (E17).
    temp_share::recheck(&state).await;
    // Davon hängt ab, welche Dateien die Geräte der Person bekommen.
    state.sync.recheck_sign_ins();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockRequest {
    #[serde(deserialize_with = "read_id")]
    account: Id,
    blocked: bool,
}

/// Eine Sperre meldet alle Geräte des Kontos ab und trennt offene Verbindungen.
pub async fn set_blocked(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Body(request): Body<BlockRequest>,
) -> Result<StatusCode, ApiError> {
    if state.provisional_after.is_some() && !request.blocked {
        return Err(ApiError::NeedsFirstServer);
    }
    let setup = state.store.initial_setup().await?;
    admin.check_blocking(request.account, &setup)?;
    let exists = state
        .store
        .set_blocked(request.account, request.blocked)
        .await?;
    if !exists {
        return Err(ApiError::NotLocalAccount);
    }
    state.sync.recheck_sign_ins();
    temp_share::recheck(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Meldet alle Geräte des Kontos ab und trennt offene Verbindungen. Was diese
/// Person eingetragen hat, bleibt mit ihrem Namen.
pub async fn delete(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(account): Path<String>,
) -> Result<StatusCode, ApiError> {
    let account = account.parse().map_err(|_| ApiError::UnknownAccount)?;
    let setup = state.store.initial_setup().await?;
    admin.check_deletion(account, &setup)?;
    let author = admin.account().id();
    if !state.store.delete_account(author, account, now()).await? {
        return Err(ApiError::UnknownAccount);
    }
    state.sync.recheck_sign_ins();
    temp_share::recheck(&state).await;
    info!("Konto {account} ist gelöscht, von {author}");
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogQuery {
    /// Nur Einträge vor dieser Nummer, zum Weiterblättern.
    pub before: Option<i64>,
}

#[derive(Serialize)]
pub struct LogEntry {
    number: i64,
    /// Millisekunden seit 1970.
    changed_at: u64,
    author: PersonName,
    account: PersonName,
    permission: &'static str,
    enabled: bool,
}

#[derive(Serialize)]
struct PersonName {
    id: String,
    name: String,
}

impl From<(Id, AccountName)> for PersonName {
    fn from((id, name): (Id, AccountName)) -> Self {
        Self {
            id: id.to_string(),
            name: name.as_str().to_owned(),
        }
    }
}

impl From<PermissionChange> for LogEntry {
    fn from(change: PermissionChange) -> Self {
        Self {
            number: change.number,
            changed_at: change.at.as_unix_millis(),
            author: change.author.into(),
            account: change.account.into(),
            permission: change.permission.code(),
            enabled: change.enabled,
        }
    }
}

/// Die neuesten Rechteänderungen zuerst.
pub async fn permission_log(
    State(state): State<AppState>,
    Admin(_): Admin,
    query: Result<Query<LogQuery>, QueryRejection>,
) -> Result<Json<Vec<LogEntry>>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::BadQuery)?;
    let changes = state
        .store
        .permission_changes(query.before, LOG_PAGE)
        .await?;
    Ok(Json(changes.into_iter().map(LogEntry::from).collect()))
}

pub fn read_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map_err(D::Error::custom)
}

pub fn read_permission<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Permission, D::Error> {
    let code = String::deserialize(deserializer)?;
    Permission::from_code(&code).ok_or_else(|| D::Error::custom("unbekanntes Recht"))
}
