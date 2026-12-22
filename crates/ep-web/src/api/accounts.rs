//! Anfragen der Nutzerverwaltung. Ob sie erlaubt sind, entscheidet der Server.

use ep_core::{Id, Permission, WallTime};
use js_sys::Array;
use wasm_bindgen::{JsCast, JsValue};

use super::{ApiError, field, read_list, send, text};

/// Ein Konto, wie es ein Admin sieht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub id: Id,
    pub name: String,
    pub is_admin: bool,
    /// Meldet sich mit Name und Passwort an statt über Keycloak.
    pub is_local: bool,
    pub is_blocked: bool,
    pub permissions: Vec<Permission>,
}

/// Eine Zeile im Protokoll der Rechteänderungen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionChange {
    /// Fortlaufend, die erste hat die 1.
    pub number: u32,
    pub at: WallTime,
    pub author: String,
    pub person: String,
    pub permission: Permission,
    pub enabled: bool,
}

pub async fn list() -> Result<Vec<Person>, ApiError> {
    read_list(&send("GET", "api/accounts", &[]).await?, read_person)
}

/// Ein temporäres Passwort muss die Person nach der Anmeldung ersetzen.
pub async fn create(name: &str, password: &str, is_temporary: bool) -> Result<(), ApiError> {
    let body = [
        ("name", name.into()),
        ("password", password.into()),
        ("is_temporary", is_temporary.into()),
    ];
    send("POST", "api/accounts", &body).await.map(drop)
}

pub async fn change_permission(
    person: Id,
    permission: Permission,
    enabled: bool,
) -> Result<(), ApiError> {
    let body = [
        ("account", person.to_string().into()),
        ("permission", permission.code().into()),
        ("enabled", enabled.into()),
    ];
    send("PUT", "api/accounts/permission", &body)
        .await
        .map(drop)
}

pub async fn set_blocked(person: Id, blocked: bool) -> Result<(), ApiError> {
    let body = [
        ("account", person.to_string().into()),
        ("blocked", blocked.into()),
    ];
    send("PUT", "api/accounts/blocked", &body).await.map(drop)
}

/// Einträge und Name der Person bleiben im Verlauf.
pub async fn delete(person: Id) -> Result<(), ApiError> {
    let path = format!("api/accounts/{person}");
    send("DELETE", &path, &[]).await.map(drop)
}

/// Meldet danach alle Geräte dieser Person ab.
pub async fn reset_password(
    name: &str,
    new_password: &str,
    is_temporary: bool,
) -> Result<(), ApiError> {
    let body = [
        ("name", name.into()),
        ("new_password", new_password.into()),
        ("is_temporary", is_temporary.into()),
    ];
    send("PUT", "api/accounts/password", &body).await.map(drop)
}

/// Die neuesten Einträge zuerst, auf Wunsch nur die vor einer Nummer.
pub async fn permission_log(before: Option<u32>) -> Result<Vec<PermissionChange>, ApiError> {
    let mut path = "api/accounts/permission-log".to_owned();
    if let Some(before) = before {
        path.push_str(&format!("?before={before}"));
    }
    read_list(&send("GET", &path, &[]).await?, read_change)
}

fn read_person(person: &JsValue) -> Option<Person> {
    let flag = |name| field(person, name)?.as_bool();
    let permissions: Array = field(person, "permissions")?.dyn_into().ok()?;
    Some(Person {
        id: text(person, "id")?.parse().ok()?,
        name: text(person, "name")?,
        is_admin: flag("is_admin")?,
        is_local: flag("is_local")?,
        is_blocked: flag("is_blocked")?,
        permissions: permissions
            .iter()
            .map(|code| Permission::from_code(&code.as_string()?))
            .collect::<Option<_>>()?,
    })
}

fn read_change(change: &JsValue) -> Option<PermissionChange> {
    let number = |name| field(change, name)?.as_f64();
    Some(PermissionChange {
        number: number("number")? as u32,
        at: WallTime::from_unix_millis(number("changed_at")? as u64),
        author: text(&field(change, "author")?, "name")?,
        person: text(&field(change, "account")?, "name")?,
        permission: Permission::from_code(&text(change, "permission")?)?,
        enabled: field(change, "enabled")?.as_bool()?,
    })
}
