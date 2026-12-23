//! Wer darf was in einem einzelnen Projekt? Owner, Rollen und Einträge für Personen.
//!
//! Alles gilt sofort: Der Server liest die Rechte bei jeder Anfrage und jeder Änderung
//! neu. Jede Anfrage ändert nur eine Sache. So überschreibt niemand etwas, das jemand
//! anderes gleichzeitig geändert hat. Was sich ändert, schreibt `ep-store` ins Protokoll.

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{Method, StatusCode},
    response::IntoResponse,
};
use ep_core::{Id, Permission, PermissionSet, Person, RoleName};
use ep_store::{
    AccessChange, ChangedAccess, LoggedMember, LoggedPerson, LoggedRole, ProjectAccessError,
    StoreError,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use tracing::info;

use crate::{
    auth::{Body, LOG_PAGE, LogQuery, SignedIn, now, people, random_id, read_permission},
    error::ApiError,
    server::{AppState, Endpoint},
};

const ROLE: &str = "/api/projects/{project}/access/roles/{role}";
const MEMBER: &str = "/api/projects/{project}/access/people/{account}";

pub fn endpoints() -> [Endpoint; 10] {
    [
        Endpoint::new(Method::GET, "/api/projects/{project}/access", show),
        Endpoint::new(Method::GET, "/api/projects/{project}/access/log", show_log),
        Endpoint::new(
            Method::POST,
            "/api/projects/{project}/access/roles",
            create_role,
        ),
        Endpoint::new(Method::PUT, ROLE, rename_role),
        Endpoint::new(Method::DELETE, ROLE, delete_role),
        Endpoint::new(
            Method::PUT,
            "/api/projects/{project}/access/roles/{role}/permission",
            change_role_permission,
        ),
        Endpoint::new(Method::DELETE, MEMBER, remove_member),
        Endpoint::new(
            Method::PUT,
            "/api/projects/{project}/access/people/{account}/role",
            change_member_role,
        ),
        Endpoint::new(
            Method::PUT,
            "/api/projects/{project}/access/people/{account}/permission",
            change_member_permission,
        ),
        Endpoint::new(
            Method::PUT,
            "/api/projects/{project}/access/people/{account}/owner",
            change_owner,
        ),
    ]
}

#[derive(Deserialize)]
struct ProjectPath {
    project: String,
}

impl ProjectPath {
    fn read(&self) -> Result<Id, ApiError> {
        read(&self.project, ProjectAccessError::UnknownProject)
    }
}

#[derive(Deserialize)]
struct RolePath {
    project: String,
    role: String,
}

impl RolePath {
    fn read(&self) -> Result<(Id, Id), ApiError> {
        Ok((
            read(&self.project, ProjectAccessError::UnknownProject)?,
            read(&self.role, ProjectAccessError::UnknownRole)?,
        ))
    }
}

#[derive(Deserialize)]
struct MemberPath {
    project: String,
    account: String,
}

impl MemberPath {
    fn read(&self) -> Result<(Id, Id), ApiError> {
        Ok((
            read(&self.project, ProjectAccessError::UnknownProject)?,
            read(&self.account, ProjectAccessError::UnknownAccount)?,
        ))
    }
}

fn read(id: &str, unknown: ProjectAccessError) -> Result<Id, ApiError> {
    id.parse().map_err(|_| unknown.into())
}

type Codes = Vec<&'static str>;

fn codes(permissions: PermissionSet) -> Codes {
    permissions.iter().map(Permission::code).collect()
}

#[derive(Serialize)]
struct Overview {
    /// Darf die fragende Person bestimmen, wer Owner ist?
    may_change_owners: bool,
    roles: Vec<ListedRole>,
    /// Alle Konten, auch ohne Eintrag in diesem Projekt.
    people: Vec<ListedMember>,
}

#[derive(Serialize)]
struct ListedRole {
    id: String,
    name: String,
    permissions: Codes,
}

#[derive(Serialize)]
struct ListedMember {
    id: String,
    name: String,
    /// Admins dürfen in jedem Projekt alles.
    is_admin: bool,
    is_blocked: bool,
    is_owner: bool,
    /// Fehlt, solange nur die allgemeinen Rechte gelten.
    entry: Option<ListedEntry>,
    /// Was die Person allgemein darf. Es gilt auch hier, wenn es nicht verboten ist.
    general: Codes,
    /// Was aus beidem folgt. Bei Admins steht hier alles.
    permissions: Codes,
}

#[derive(Serialize)]
struct ListedEntry {
    role: Option<String>,
    /// Einzeln erlaubt.
    granted: Codes,
    /// Ausdrücklich verboten. Das geht vor.
    revoked: Codes,
}

async fn show(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<ProjectPath>,
) -> Result<Json<Overview>, ApiError> {
    let store = &state.store;
    let access = store.project_access(person, path.read()?).await??;
    let able = people(store, &state.auth.oidc).await?;
    let accounts = store.accounts().await?.into_iter().map(|overview| {
        let id = overview.account.id();
        let member = access.members.get(&id).copied().unwrap_or_default();
        let is_admin = able.get(&id).is_some_and(|person| person.is_admin());
        let permissions = if is_admin {
            PermissionSet::ALL_IN_PROJECT
        } else {
            member.access.permissions(overview.account.permissions())
        };
        ListedMember {
            id: id.to_string(),
            name: overview.name.as_str().to_owned(),
            is_admin,
            is_blocked: overview.is_blocked,
            is_owner: member.is_owner,
            entry: member.entry.map(|entry| ListedEntry {
                role: entry.role.map(|role| role.to_string()),
                granted: codes(entry.exceptions.granted()),
                revoked: codes(entry.exceptions.revoked()),
            }),
            general: codes(overview.account.permissions().in_project()),
            permissions: codes(permissions),
        }
    });
    Ok(Json(Overview {
        may_change_owners: person.check_changing_owners().is_ok(),
        people: accounts.collect(),
        roles: access
            .roles
            .into_iter()
            .map(|role| ListedRole {
                id: role.id.to_string(),
                name: role.name.as_str().to_owned(),
                permissions: codes(role.permissions),
            })
            .collect(),
    }))
}

#[derive(Serialize)]
struct LogPage {
    /// Das Neueste zuerst.
    entries: Vec<LogEntry>,
    /// Gibt es Älteres?
    has_more: bool,
}

#[derive(Serialize)]
struct LogEntry {
    number: i64,
    /// Millisekunden seit 1970.
    changed_at: u64,
    author: NamedPerson,
    /// Fehlt, wenn es um eine Rolle geht.
    account: Option<NamedPerson>,
    before: LoggedState,
    after: LoggedState,
    /// Bis zum Umstellen ersetzte ein Eintrag die allgemeinen Rechte. Bei Rollen immer
    /// `false`.
    replaced_general: bool,
}

#[derive(Serialize)]
struct NamedPerson {
    id: String,
    name: String,
    is_deleted: bool,
}

/// Der Stand vor oder nach einer Änderung.
#[derive(Serialize)]
#[serde(untagged)]
enum LoggedState {
    /// `null`, wenn es die Rolle da nicht gab.
    Role(Option<RoleState>),
    Member(MemberState),
}

#[derive(Serialize)]
struct RoleState {
    name: String,
    permissions: Codes,
}

#[derive(Serialize)]
struct MemberState {
    is_owner: bool,
    /// Wie in der Übersicht, nur steht in `role` der damalige Name.
    entry: Option<ListedEntry>,
}

impl From<LoggedPerson> for NamedPerson {
    fn from(person: LoggedPerson) -> Self {
        Self {
            id: person.id.to_string(),
            name: person.name.as_str().to_owned(),
            is_deleted: person.is_deleted,
        }
    }
}

impl From<Option<LoggedRole>> for LoggedState {
    fn from(role: Option<LoggedRole>) -> Self {
        Self::Role(role.map(|role| RoleState {
            name: role.name.as_str().to_owned(),
            permissions: codes(role.permissions),
        }))
    }
}

impl From<LoggedMember> for LoggedState {
    fn from(member: LoggedMember) -> Self {
        Self::Member(MemberState {
            is_owner: member.is_owner,
            entry: member.entry.map(|entry| ListedEntry {
                role: entry.role.map(|role| role.as_str().to_owned()),
                granted: codes(entry.granted),
                revoked: codes(entry.revoked),
            }),
        })
    }
}

impl From<AccessChange> for LogEntry {
    fn from(change: AccessChange) -> Self {
        let (account, before, after, replaced_general) = match change.what {
            ChangedAccess::Role { before, after } => (None, before.into(), after.into(), false),
            ChangedAccess::Member {
                person,
                before,
                after,
                replaced_general,
            } => (
                Some(person.into()),
                before.into(),
                after.into(),
                replaced_general,
            ),
        };
        Self {
            number: change.number,
            changed_at: change.at.as_unix_millis(),
            author: change.author.into(),
            account,
            before,
            after,
            replaced_general,
        }
    }
}

async fn show_log(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<ProjectPath>,
    query: Result<Query<LogQuery>, QueryRejection>,
) -> Result<Json<LogPage>, ApiError> {
    let project = path.read()?;
    let Query(query) = query.map_err(|_| ApiError::BadQuery)?;
    // Eine mehr, um zu wissen, ob es weitergeht.
    let changes = state
        .store
        .project_access_changes(person, project, query.before, LOG_PAGE + 1);
    let mut changes = changes.await??;
    let has_more = changes.len() > LOG_PAGE as usize;
    changes.truncate(LOG_PAGE as usize);
    Ok(Json(LogPage {
        entries: changes.into_iter().map(LogEntry::from).collect(),
        has_more,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameRequest {
    name: String,
}

impl NameRequest {
    /// Ein ungültiger Name bekommt eine eigene Meldung.
    fn read(&self) -> Result<RoleName, ApiError> {
        RoleName::new(&self.name).map_err(ApiError::RoleName)
    }
}

#[derive(Serialize)]
struct CreatedRole {
    id: String,
}

async fn create_role(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<ProjectPath>,
    Body(request): Body<NameRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let project = path.read()?;
    let name = request.read()?;
    let id = random_id();
    let store = &state.store;
    let created = store.create_project_role(person, project, id, &name, now());
    created.await??;
    log(person, project, &format!("Rolle {id} ist angelegt"));
    let created = CreatedRole { id: id.to_string() };
    Ok((StatusCode::CREATED, Json(created)))
}

async fn rename_role(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<RolePath>,
    Body(request): Body<NameRequest>,
) -> Result<StatusCode, ApiError> {
    let (project, role) = path.read()?;
    let name = request.read()?;
    let store = &state.store;
    let renamed = store.rename_project_role(person, project, role, &name, now());
    renamed.await??;
    log(person, project, &format!("Rolle {role} ist umbenannt"));
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_role(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<RolePath>,
) -> Result<StatusCode, ApiError> {
    let (project, role) = path.read()?;
    let deleted = state
        .store
        .delete_project_role(person, project, role, now());
    deleted.await??;
    log(person, project, &format!("Rolle {role} ist gelöscht"));
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RolePermissionRequest {
    #[serde(deserialize_with = "read_permission")]
    permission: Permission,
    enabled: bool,
}

async fn change_role_permission(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<RolePath>,
    Body(request): Body<RolePermissionRequest>,
) -> Result<StatusCode, ApiError> {
    let (project, role) = path.read()?;
    let RolePermissionRequest {
        permission,
        enabled,
    } = request;
    let changed =
        state
            .store
            .change_role_permission(person, project, role, permission, enabled, now());
    let what = format!("Rolle {role}, {}: {enabled}", permission.code());
    finish(&state, person, project, changed.await, &what).await
}

async fn remove_member(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<MemberPath>,
) -> Result<StatusCode, ApiError> {
    let (project, account) = path.read()?;
    let removed = state
        .store
        .remove_project_member(person, project, account, now());
    let what = format!("Eintrag von {account} ist gelöscht");
    finish(&state, person, project, removed.await, &what).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberRoleRequest {
    /// `null` heißt: keine Rolle.
    #[serde(deserialize_with = "read_role")]
    role: Option<Id>,
}

fn read_role<'de, D: Deserializer<'de>>(source: D) -> Result<Option<Id>, D::Error> {
    Option::<String>::deserialize(source)?
        .map(|text| text.parse().map_err(D::Error::custom))
        .transpose()
}

async fn change_member_role(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<MemberPath>,
    Body(MemberRoleRequest { role }): Body<MemberRoleRequest>,
) -> Result<StatusCode, ApiError> {
    let (project, account) = path.read()?;
    let changed = state
        .store
        .change_member_role(person, project, account, role, now());
    let what = match role {
        Some(role) => format!("{account} hat jetzt Rolle {role}"),
        None => format!("{account} hat jetzt keine Rolle"),
    };
    finish(&state, person, project, changed.await, &what).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberPermissionRequest {
    #[serde(deserialize_with = "read_permission")]
    permission: Permission,
    /// `null` heißt: wie allgemein und in der Rolle. Fehlen darf es nicht.
    #[serde(deserialize_with = "Option::deserialize")]
    enabled: Option<bool>,
}

async fn change_member_permission(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<MemberPath>,
    Body(request): Body<MemberPermissionRequest>,
) -> Result<StatusCode, ApiError> {
    let (project, account) = path.read()?;
    let MemberPermissionRequest {
        permission,
        enabled,
    } = request;
    let changed =
        state
            .store
            .change_member_permission(person, project, account, permission, enabled, now());
    let enabled = enabled.map_or("nicht eigens eingestellt".to_owned(), |enabled| {
        enabled.to_string()
    });
    let what = format!("{account}, {}: {enabled}", permission.code());
    finish(&state, person, project, changed.await, &what).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerRequest {
    enabled: bool,
}

async fn change_owner(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(path): Path<MemberPath>,
    Body(OwnerRequest { enabled }): Body<OwnerRequest>,
) -> Result<StatusCode, ApiError> {
    let (project, account) = path.read()?;
    let changed = state
        .store
        .change_project_owner(person, project, account, enabled, now());
    let what = format!("{account}, Owner: {enabled}");
    finish(&state, person, project, changed.await, &what).await
}

/// Nach jeder Änderung, von der abhängt, wer was darf.
async fn finish(
    state: &AppState,
    person: Person,
    project: Id,
    changed: Result<Result<(), ProjectAccessError>, StoreError>,
    what: &str,
) -> Result<StatusCode, ApiError> {
    changed??;
    // Geräte bekommen sofort, was die Person jetzt lesen darf, und löschen den Rest.
    state.sync.shares_changed().await;
    log(person, project, what);
    Ok(StatusCode::NO_CONTENT)
}

fn log(person: Person, project: Id, what: &str) {
    let author = person.account().id();
    info!("Zugriff auf Projekt {project}: {what}, von {author}");
}
