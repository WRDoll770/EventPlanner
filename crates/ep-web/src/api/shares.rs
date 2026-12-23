//! Freigaben für Personen und Links nach außen. Was der Server dabei prüft, steht
//! in `docs/server.md`.

use ep_core::{Id, ObjectRef, WallTime};
use wasm_bindgen::JsValue;

use super::{ApiError, field, read_list, send, text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shares {
    /// Darf die angemeldete Person hier etwas ändern?
    pub may_change: bool,
    pub people: Vec<PersonShare>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonShare {
    pub account: Id,
    pub name: String,
    pub origin: Origin,
}

/// Woran eine Freigabe hängt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Am Eintrag selbst.
    Direct,
    /// An einem Ordner darüber. Ohne Kennung darf ihn die Person nicht sehen.
    Folder(Option<Id>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Links {
    pub may_change: bool,
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Fehlt, wenn die Person ihn nicht zurücknehmen darf.
    pub access: Option<LinkAccess>,
    pub protection: Protection,
    pub expires_at: Option<WallTime>,
    pub is_expired: bool,
    pub created_at: WallTime,
    pub created_by: Option<String>,
    pub origin: Origin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkAccess {
    pub id: String,
    /// Der Teil der Adresse nach dem Server.
    pub path: String,
}

/// Was ein Link zusätzlich verlangt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Protection {
    #[default]
    Open,
    Password,
    SignIn,
}

pub async fn shares(entry: ObjectRef) -> Result<Shares, ApiError> {
    let answer = send("GET", &query("api/files/shares", entry), &[]).await?;
    let people = field(&answer, "people").ok_or(ApiError::Unreachable)?;
    Ok(Shares {
        may_change: flag(&answer, "may_change").ok_or(ApiError::Unreachable)?,
        people: read_list(&people, |person| {
            Some(PersonShare {
                account: text(person, "account")?.parse().ok()?,
                name: text(person, "name")?,
                origin: origin(person)?,
            })
        })?,
    })
}

pub async fn share(entry: ObjectRef, account: Id, enabled: bool) -> Result<(), ApiError> {
    let ObjectRef { project, object } = entry;
    let body = [
        ("project", project.to_string().into()),
        ("entry", object.to_string().into()),
        ("account", account.to_string().into()),
        ("enabled", enabled.into()),
    ];
    send("PUT", "api/files/shares", &body).await.map(drop)
}

pub async fn links(entry: ObjectRef) -> Result<Links, ApiError> {
    let answer = send("GET", &query("api/files/links", entry), &[]).await?;
    let links = field(&answer, "links").ok_or(ApiError::Unreachable)?;
    Ok(Links {
        may_change: flag(&answer, "may_change").ok_or(ApiError::Unreachable)?,
        links: read_list(&links, read_link)?,
    })
}

/// `password` gilt nur bei [`Protection::Password`].
pub async fn create_link(
    entry: ObjectRef,
    protection: Protection,
    password: &str,
    expires_at: Option<WallTime>,
) -> Result<(), ApiError> {
    let ObjectRef { project, object } = entry;
    let mut body = vec![
        ("project", project.to_string().into()),
        ("entry", object.to_string().into()),
    ];
    match protection {
        Protection::Open => {}
        Protection::Password => body.push(("password", password.into())),
        Protection::SignIn => body.push(("needs_sign_in", true.into())),
    }
    if let Some(end) = expires_at {
        body.push(("expires_at", (end.as_unix_millis() as f64).into()));
    }
    send("POST", "api/files/links", &body).await.map(drop)
}

pub async fn revoke_link(id: &str) -> Result<(), ApiError> {
    let path = format!("api/files/links/{id}");
    send("DELETE", &path, &[]).await.map(drop)
}

fn read_link(link: &JsValue) -> Option<Link> {
    let time = |name| {
        let millis = field(link, name)?.as_f64()?;
        Some(WallTime::from_unix_millis(millis as u64))
    };
    let access = text(link, "id")
        .zip(text(link, "path"))
        .map(|(id, path)| LinkAccess { id, path });
    Some(Link {
        access,
        protection: match text(link, "protection")?.as_str() {
            "open" => Protection::Open,
            "password" => Protection::Password,
            "sign_in" => Protection::SignIn,
            _ => return None,
        },
        expires_at: time("expires_at"),
        is_expired: flag(link, "is_expired")?,
        created_at: time("created_at")?,
        created_by: text(link, "created_by"),
        origin: origin(link)?,
    })
}

fn origin(item: &JsValue) -> Option<Origin> {
    Some(if flag(item, "is_direct")? {
        Origin::Direct
    } else {
        Origin::Folder(text(item, "folder").and_then(|id| id.parse().ok()))
    })
}

fn flag(object: &JsValue, name: &str) -> Option<bool> {
    field(object, name)?.as_bool()
}

fn query(path: &str, entry: ObjectRef) -> String {
    let ObjectRef { project, object } = entry;
    format!("{path}?project={project}&entry={object}")
}
