//! Anfragen zum Zugriff auf ein Projekt. Ob sie erlaubt sind, entscheidet der Server.

use ep_core::{Id, Permission, PermissionSet, WallTime};
use js_sys::Array;
use wasm_bindgen::{JsCast, JsValue};

use super::{ApiError, field, read_list, send, text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectAccess {
    /// Darf die Person bestimmen, wer Owner ist?
    pub may_change_owners: bool,
    pub roles: Vec<Role>,
    /// Alle Konten, auch ohne Eintrag in diesem Projekt.
    pub people: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    pub id: Id,
    pub name: String,
    pub permissions: PermissionSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: Id,
    pub name: String,
    pub is_admin: bool,
    pub is_blocked: bool,
    pub is_owner: bool,
    /// Was sie allgemein darf.
    pub general: PermissionSet,
    pub entry: Entry,
    /// Was die Person in diesem Projekt darf.
    pub permissions: PermissionSet,
}

/// Was für eine Person in diesem Projekt eingestellt ist. Leer heißt: Es gelten nur
/// ihre allgemeinen Rechte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub role: Option<Id>,
    /// Einzeln erlaubt.
    pub granted: PermissionSet,
    /// Ausdrücklich verboten.
    pub revoked: PermissionSet,
}

/// Eine Zeile im Protokoll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessChange {
    /// Steigt mit jedem Eintrag, aber mit Lücken.
    pub number: u32,
    pub at: WallTime,
    pub author: LoggedPerson,
    pub what: ChangedAccess,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedPerson {
    pub id: Id,
    pub name: String,
    pub is_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangedAccess {
    /// `None`, solange es die Rolle noch nicht oder nicht mehr gibt.
    Role {
        before: Option<LoggedRole>,
        after: Option<LoggedRole>,
    },
    Member {
        person: LoggedPerson,
        before: LoggedMember,
        after: LoggedMember,
        /// Damals ersetzte ein Eintrag noch die allgemeinen Rechte.
        replaced_general: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedRole {
    pub name: String,
    pub permissions: PermissionSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedMember {
    pub is_owner: bool,
    /// Fehlt, solange nur die allgemeinen Rechte gelten.
    pub entry: Option<LoggedEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedEntry {
    /// Der Name von damals.
    pub role: Option<String>,
    pub granted: PermissionSet,
    pub revoked: PermissionSet,
}

fn path(project: Id, rest: &str) -> String {
    format!("api/projects/{project}/access{rest}")
}

pub async fn load(project: Id) -> Result<ProjectAccess, ApiError> {
    let answer = send("GET", &path(project, ""), &[]).await?;
    let list = |name| field(&answer, name).ok_or(ApiError::Unreachable);
    let may_change_owners = list("may_change_owners")?.as_bool();
    Ok(ProjectAccess {
        may_change_owners: may_change_owners.ok_or(ApiError::Unreachable)?,
        roles: read_list(&list("roles")?, read_role)?,
        people: read_list(&list("people")?, read_member)?,
    })
}

pub async fn create_role(project: Id, name: &str) -> Result<(), ApiError> {
    let body = [("name", name.into())];
    let created = send("POST", &path(project, "/roles"), &body).await;
    created.map(drop)
}

pub async fn rename_role(project: Id, role: Id, name: &str) -> Result<(), ApiError> {
    let path = path(project, &format!("/roles/{role}"));
    send("PUT", &path, &[("name", name.into())]).await.map(drop)
}

pub async fn delete_role(project: Id, role: Id) -> Result<(), ApiError> {
    let path = path(project, &format!("/roles/{role}"));
    send("DELETE", &path, &[]).await.map(drop)
}

pub async fn change_role_permission(
    project: Id,
    role: Id,
    permission: Permission,
    enabled: bool,
) -> Result<(), ApiError> {
    let path = path(project, &format!("/roles/{role}/permission"));
    let body = [
        ("permission", permission.code().into()),
        ("enabled", enabled.into()),
    ];
    send("PUT", &path, &body).await.map(drop)
}

/// `None` nimmt der Person ihre Rolle.
pub async fn change_member_role(project: Id, person: Id, role: Option<Id>) -> Result<(), ApiError> {
    let path = path(project, &format!("/people/{person}/role"));
    let role = role.map_or(JsValue::NULL, |role| role.to_string().into());
    send("PUT", &path, &[("role", role)]).await.map(drop)
}

/// Danach gelten für die Person hier nur ihre allgemeinen Rechte.
pub async fn reset_member(project: Id, person: Id) -> Result<(), ApiError> {
    let path = path(project, &format!("/people/{person}"));
    send("DELETE", &path, &[]).await.map(drop)
}

/// `None` heißt: wie allgemein und in der Rolle.
pub async fn change_permission(
    project: Id,
    person: Id,
    permission: Permission,
    enabled: Option<bool>,
) -> Result<(), ApiError> {
    let path = path(project, &format!("/people/{person}/permission"));
    let body = [
        ("permission", permission.code().into()),
        ("enabled", enabled.map_or(JsValue::NULL, JsValue::from)),
    ];
    send("PUT", &path, &body).await.map(drop)
}

pub async fn change_owner(project: Id, person: Id, enabled: bool) -> Result<(), ApiError> {
    let path = path(project, &format!("/people/{person}/owner"));
    let body = [("enabled", enabled.into())];
    send("PUT", &path, &body).await.map(drop)
}

/// Die neuesten Einträge zuerst, auf Wunsch nur die vor einer Nummer. Dazu, ob es
/// ältere gibt.
pub async fn log(project: Id, before: Option<u32>) -> Result<(Vec<AccessChange>, bool), ApiError> {
    let query = before.map_or_else(String::new, |before| format!("?before={before}"));
    let answer = send("GET", &path(project, &format!("/log{query}")), &[]).await?;
    let read = |name| field(&answer, name).ok_or(ApiError::Unreachable);
    let has_more = read("has_more")?.as_bool().ok_or(ApiError::Unreachable)?;
    Ok((read_list(&read("entries")?, read_change)?, has_more))
}

/// Rechte eines neueren Servers kennt diese Seite noch nicht.
fn read_permissions(object: &JsValue, name: &str) -> Option<PermissionSet> {
    let codes: Array = field(object, name)?.dyn_into().ok()?;
    let codes = codes.iter().filter_map(|code| code.as_string());
    Some(
        codes
            .filter_map(|code| Permission::from_code(&code))
            .collect(),
    )
}

fn read_role(role: &JsValue) -> Option<Role> {
    Some(Role {
        id: text(role, "id")?.parse().ok()?,
        name: text(role, "name")?,
        permissions: read_permissions(role, "permissions")?,
    })
}

fn read_member(member: &JsValue) -> Option<Member> {
    let flag = |name| field(member, name)?.as_bool();
    let entry = field(member, "entry")?;
    Some(Member {
        id: text(member, "id")?.parse().ok()?,
        name: text(member, "name")?,
        is_admin: flag("is_admin")?,
        is_blocked: flag("is_blocked")?,
        is_owner: flag("is_owner")?,
        general: read_permissions(member, "general")?,
        entry: if entry.is_null() {
            Entry::default()
        } else {
            Entry {
                role: match text(&entry, "role") {
                    Some(role) => Some(role.parse().ok()?),
                    None => None,
                },
                granted: read_permissions(&entry, "granted")?,
                revoked: read_permissions(&entry, "revoked")?,
            }
        },
        permissions: read_permissions(member, "permissions")?,
    })
}

fn read_change(change: &JsValue) -> Option<AccessChange> {
    let number = |name| field(change, name)?.as_f64();
    let state = |name| field(change, name);
    let account = field(change, "account")?;
    Some(AccessChange {
        number: number("number")? as u32,
        at: WallTime::from_unix_millis(number("changed_at")? as u64),
        author: read_logged_person(&field(change, "author")?)?,
        what: if account.is_null() {
            ChangedAccess::Role {
                before: unless_null(&state("before")?, read_logged_role)?,
                after: unless_null(&state("after")?, read_logged_role)?,
            }
        } else {
            ChangedAccess::Member {
                person: read_logged_person(&account)?,
                before: read_logged_member(&state("before")?)?,
                after: read_logged_member(&state("after")?)?,
                replaced_general: field(change, "replaced_general")?.as_bool()?,
            }
        },
    })
}

/// Außen `None` heißt unverständlich, innen `null`.
fn unless_null<T>(value: &JsValue, read: impl Fn(&JsValue) -> Option<T>) -> Option<Option<T>> {
    if value.is_null() {
        Some(None)
    } else {
        read(value).map(Some)
    }
}

fn read_logged_person(person: &JsValue) -> Option<LoggedPerson> {
    Some(LoggedPerson {
        id: text(person, "id")?.parse().ok()?,
        name: text(person, "name")?,
        is_deleted: field(person, "is_deleted")?.as_bool()?,
    })
}

fn read_logged_role(role: &JsValue) -> Option<LoggedRole> {
    Some(LoggedRole {
        name: text(role, "name")?,
        permissions: read_permissions(role, "permissions")?,
    })
}

fn read_logged_member(member: &JsValue) -> Option<LoggedMember> {
    Some(LoggedMember {
        is_owner: field(member, "is_owner")?.as_bool()?,
        entry: unless_null(&field(member, "entry")?, |entry| {
            Some(LoggedEntry {
                role: text(entry, "role"),
                granted: read_permissions(entry, "granted")?,
                revoked: read_permissions(entry, "revoked")?,
            })
        })?,
    })
}
