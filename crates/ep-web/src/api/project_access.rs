//! Anfragen zum Zugriff auf ein Projekt. Ob sie erlaubt sind, entscheidet der Server.

use ep_core::{Id, Permission, PermissionSet};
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
    pub entry: Entry,
    /// Was die Person in diesem Projekt darf.
    pub permissions: PermissionSet,
}

/// Woher kommen die Rechte einer Person?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Kein Eintrag, es gelten ihre allgemeinen Rechte.
    General,
    /// Einzeln für dieses Projekt eingestellt.
    Single,
    /// Aus dieser Rolle, dazu einzelne Abweichungen.
    Role(Id),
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

/// Woher die Rechte der Person ab jetzt kommen.
pub async fn change_entry(project: Id, person: Id, entry: Entry) -> Result<(), ApiError> {
    let member = path(project, &format!("/people/{person}"));
    let role = match entry {
        Entry::General => return send("DELETE", &member, &[]).await.map(drop),
        Entry::Single => JsValue::NULL,
        Entry::Role(role) => role.to_string().into(),
    };
    let path = format!("{member}/role");
    send("PUT", &path, &[("role", role)]).await.map(drop)
}

/// `None` heißt: wie in der Rolle.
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

/// Rechte eines neueren Servers kennt diese Seite noch nicht.
fn read_permissions(object: &JsValue) -> Option<PermissionSet> {
    let codes: Array = field(object, "permissions")?.dyn_into().ok()?;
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
        permissions: read_permissions(role)?,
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
        entry: if entry.is_null() {
            Entry::General
        } else {
            match text(&entry, "role") {
                Some(role) => Entry::Role(role.parse().ok()?),
                None => Entry::Single,
            }
        },
        permissions: read_permissions(member)?,
    })
}
