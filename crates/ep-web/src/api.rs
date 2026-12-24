//! Anfragen an den Hauptserver. Im Browser ist das der, mit dem die Seite gerade
//! arbeitet, siehe [`servers`]. In der Desktop-App wählt ihn die App.

pub mod accounts;
pub mod app_passwords;
pub mod backups;
pub mod calendar_link;
pub mod chat_state;
pub mod drive;
pub mod files;
pub mod lan;
pub mod local_address;
pub mod login_service;
pub mod main_servers;
pub mod project_access;
pub mod push;
pub mod shares;
pub mod temp_server;

use std::collections::BTreeMap;

use ep_core::{Id, Permission, PermissionSet};
use ep_version::Version;
use ep_web_store::{
    Absence, RightsByProject, StoreError,
    app::{self, ServerAnswer, ServerRequest},
    is_desktop_app,
};
use js_sys::{Array, JSON, Object, Reflect};
use leptos::prelude::window;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{servers, session::Account};

/// So lange darf eine Antwort dauern. Die Anmeldung rechnet absichtlich langsam.
const TIMEOUT_MILLIS: u32 = 15_000;

/// Warum eine Anfrage scheitert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    /// Kein Netz, oder der Server antwortet nicht oder nicht verständlich.
    Unreachable,
    /// Der Server ist da, kann das aber gerade nicht, und nennt den Grund. Das kommt
    /// zum Beispiel vor, solange Server 2 einspringt.
    Unavailable(String),
    /// Unter dieser Adresse gibt es keinen Hauptserver, nur die Website.
    NoServer,
    NotSignedIn,
    /// Der Server lehnt ab und nennt den Grund.
    Refused(String),
}

impl ApiError {
    /// Als ganzer Satz für die Person.
    pub fn text(&self) -> String {
        match self {
            Self::Unreachable | Self::NoServer => {
                "Der Server ist gerade nicht erreichbar. Bitte versuch es später noch einmal."
                    .to_owned()
            }
            Self::NotSignedIn => "Bitte melde dich an.".to_owned(),
            Self::Refused(reason) | Self::Unavailable(reason) => {
                format!("{}.", reason.trim_end_matches('.'))
            }
        }
    }
}

/// Was der Server vor der Anmeldung über sich verrät.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    pub is_set_up: bool,
    /// Gibt es zusätzlich die Anmeldung über Keycloak oder Ähnliches?
    pub has_oidc: bool,
}

/// Diese Adresse öffnet der Browser selbst, sie leitet zum Anmeldedienst.
pub const OIDC_LOGIN: &str = "api/oidc/login";

pub async fn server_info() -> Result<ServerInfo, ApiError> {
    let answer = send("GET", "api/server", &[]).await?;
    let flag = |name| field(&answer, name).and_then(|value| value.as_bool());
    match (flag("is_set_up"), flag("has_oidc")) {
        (Some(is_set_up), Some(has_oidc)) => Ok(ServerInfo {
            is_set_up,
            has_oidc,
        }),
        _ => Err(ApiError::Unreachable),
    }
}

/// Welcher Stand des Servers läuft. Das sagt er nur Angemeldeten.
pub async fn version() -> Result<Version, ApiError> {
    let answer = send("GET", "api/version", &[]).await?;
    Ok(Version {
        number: text(&answer, "version").ok_or(ApiError::Unreachable)?,
        commit: text(&answer, "commit"),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub account: Account,
    pub is_admin: bool,
    /// Hat das Konto hier ein eigenes Passwort?
    pub is_local: bool,
    /// Admins dürfen auch ohne einzelne Rechte alles.
    pub permissions: PermissionSet,
    /// Projekte, in denen etwas anderes gilt. Bei älteren Servern leer.
    pub projects: RightsByProject,
    /// Hat ein Admin das Passwort vergeben, und die Person noch kein eigenes?
    pub needs_new_password: bool,
}

/// Wer in diesem Browser angemeldet ist.
pub async fn session() -> Result<SessionInfo, ApiError> {
    read_session(&send("GET", "api/session", &[]).await?)
}

/// Wer in diesem Browser bei einem anderen Hauptserver angemeldet ist.
pub async fn session_at(server: &str) -> Result<SessionInfo, ApiError> {
    read_session(&send_to(Some(server), "GET", "api/session", &[]).await?)
}

/// Nimmt die Anmeldung vom jetzigen Hauptserver zu `server` mit.
///
/// Gelingt auch, wenn der Browser das Cookie dort ablehnt, weil die Adressen nicht
/// zur selben Domain gehören.
pub async fn hand_over_session(server: &str) -> Result<(), ApiError> {
    let offer = send("POST", "api/session/handover", &[]).await?;
    let code = field(&offer, "code").ok_or(ApiError::Unreachable)?;
    let path = "api/session/handover/accept";
    let accepted = send_to(Some(server), "POST", path, &[("code", code)]).await;
    accepted.map(drop)
}

fn read_session(answer: &JsValue) -> Result<SessionInfo, ApiError> {
    let text = |name| field(answer, name).and_then(|value| value.as_string());
    let id = text("id").and_then(|id| id.parse().ok());
    let flag = |name| field(answer, name).and_then(|value| value.as_bool());
    let (is_admin, is_local) = (flag("is_admin"), flag("is_local"));
    let permissions = field(answer, "permissions").map(|value| js_sys::Array::from(&value));
    match (id, text("name"), is_admin.zip(is_local), permissions) {
        (Some(id), Some(name), Some((is_admin, is_local)), Some(permissions)) => Ok(SessionInfo {
            account: Account { id, name },
            is_admin,
            is_local,
            // Ein neuerer Server kann Rechte nennen, die diese Seite nicht kennt.
            permissions: permissions
                .iter()
                .filter_map(|code| Permission::from_code(&code.as_string()?))
                .collect(),
            projects: field(answer, "projects")
                .and_then(|projects| js_sys::JSON::stringify(&projects).ok()?.as_string())
                .and_then(|text| RightsByProject::from_json(&text))
                .unwrap_or_default(),
            needs_new_password: flag("needs_new_password") == Some(true),
        }),
        _ => Err(ApiError::Unreachable),
    }
}

/// Alle Personen, die auf dem Server ein Konto haben oder hatten.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct People {
    pub names: BTreeMap<Id, String>,
    pub absent: BTreeMap<Id, Absence>,
}

pub async fn people() -> Result<People, ApiError> {
    let list = read_list(&send("GET", "api/people", &[]).await?, |person| {
        let id: Id = text(person, "id")?.parse().ok()?;
        // Ältere Server nennen beides nicht.
        let flag = |name| field(person, name).and_then(|value| value.as_bool()) == Some(true);
        let absence = Absence::new(flag("is_blocked"), flag("is_deleted"));
        Some((id, text(person, "name")?, absence))
    })?;
    let mut people = People::default();
    for (id, name, absence) in list {
        people.names.insert(id, name);
        people.absent.extend(absence.map(|absence| (id, absence)));
    }
    Ok(people)
}

pub async fn sign_in(name: &str, password: &str) -> Result<(), ApiError> {
    let body = [("name", name.into()), ("password", password.into())];
    send("POST", "api/session", &body).await.map(drop)
}

pub async fn sign_out() -> Result<(), ApiError> {
    send("DELETE", "api/session", &[]).await.map(drop)
}

/// Meldet danach alle anderen Geräte dieses Kontos ab.
pub async fn change_password(current: &str, new: &str) -> Result<(), ApiError> {
    let body = [
        ("current_password", current.into()),
        ("new_password", new.into()),
    ];
    send("PUT", "api/password", &body).await.map(drop)
}

/// Legt den lokalen Admin an. Angemeldet ist er danach noch nicht.
pub async fn set_up(code: &str, name: &str, password: &str) -> Result<(), ApiError> {
    let body = [
        ("code", code.into()),
        ("name", name.into()),
        ("password", password.into()),
    ];
    send("POST", "api/setup", &body).await.map(drop)
}

/// Was der erste Server zur Anfrage dieses neuen sagt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinAnswer {
    /// Ein Admin muss dort noch diese Zahl eintippen.
    Waiting(String),
    Declined,
}

/// Bittet den Server unter `first_address`, diesen neuen als zweiten aufzunehmen,
/// oder fragt nach, was daraus geworden ist.
pub async fn join(
    code: &str,
    first_address: &str,
    own_address: &str,
) -> Result<JoinAnswer, ApiError> {
    let body = [
        ("code", code.into()),
        ("first_address", first_address.into()),
        ("own_address", own_address.into()),
    ];
    let answer = send("POST", "api/setup/second", &body).await?;
    match (text(&answer, "state").as_deref(), text(&answer, "number")) {
        (Some("waiting"), Some(number)) => Ok(JoinAnswer::Waiting(number)),
        (Some("declined"), _) => Ok(JoinAnswer::Declined),
        _ => Err(ApiError::Unreachable),
    }
}

/// Danach kann der erste Server diesen nicht mehr aufnehmen.
pub async fn cancel_join(code: &str) -> Result<(), ApiError> {
    let path = "api/setup/second/cancel";
    send("POST", path, &[("code", code.into())]).await.map(drop)
}

/// Liefert das JSON der Antwort, bei einer leeren Antwort `null`.
async fn send(method: &str, path: &str, body: &[(&str, JsValue)]) -> Result<JsValue, ApiError> {
    send_to(servers::current().as_deref(), method, path, body).await
}

/// `server` ist die Adresse eines Hauptservers, von dem die Seite nicht stammt.
async fn send_to(
    server: Option<&str>,
    method: &str,
    path: &str,
    body: &[(&str, JsValue)],
) -> Result<JsValue, ApiError> {
    accept(ask(server, method, path, body).await?)
}

/// Wie [`send_to`], liefert aber Status und JSON, auch wenn der Server ablehnt.
async fn ask(
    server: Option<&str>,
    method: &str,
    path: &str,
    body: &[(&str, JsValue)],
) -> Result<(u16, Option<JsValue>), ApiError> {
    let unreachable = |_: JsValue| ApiError::Unreachable;
    let body = if body.is_empty() {
        None
    } else {
        let object = Object::new();
        for (name, value) in body {
            Reflect::set(&object, &(*name).into(), value).map_err(unreachable)?;
        }
        Some(JSON::stringify(&object).map_err(unreachable)?)
    };
    if is_desktop_app() {
        ask_app(method, path, body.map(String::from)).await
    } else {
        let body = body.map(|text| ("application/json", text.into()));
        let response = fetch(server, method, path, body, TIMEOUT_MILLIS).await;
        read_json(&response.map_err(unreachable)?)
            .await
            .map_err(unreachable)
    }
}

/// Das JSON einer Antwort, oder warum es keins gibt.
fn accept((status, content): (u16, Option<JsValue>)) -> Result<JsValue, ApiError> {
    let reason = content
        .as_ref()
        .and_then(|content| field(content, "error"))
        .and_then(|reason| reason.as_string());
    judge(status, content.is_some(), reason)?;
    Ok(content.unwrap_or(JsValue::NULL))
}

/// `body` ist die Art des Inhalts und der Inhalt.
async fn fetch(
    server: Option<&str>,
    method: &str,
    path: &str,
    body: Option<(&str, JsValue)>,
    timeout_millis: u32,
) -> Result<web_sys::Response, JsValue> {
    let options = web_sys::RequestInit::new();
    options.set_method(method);
    if let Some((kind, body)) = body {
        let headers = web_sys::Headers::new()?;
        headers.set("content-type", kind)?;
        options.set_headers_headers(&headers);
        options.set_body(&body);
    }
    fetch_with(server, path, &options, timeout_millis).await
}

/// Lädt die Bytes von `start` bis vor `end`.
async fn fetch_range(
    server: Option<&str>,
    path: &str,
    start: u64,
    end: u64,
    timeout_millis: u32,
) -> Result<web_sys::Response, JsValue> {
    let headers = web_sys::Headers::new()?;
    headers.set("range", &format!("bytes={start}-{}", end - 1))?;
    let options = web_sys::RequestInit::new();
    options.set_headers_headers(&headers);
    fetch_with(server, path, &options, timeout_millis).await
}

async fn fetch_with(
    server: Option<&str>,
    path: &str,
    options: &web_sys::RequestInit,
    timeout_millis: u32,
) -> Result<web_sys::Response, JsValue> {
    options.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(
        timeout_millis,
    )));
    if server.is_some() {
        // Sonst schickt der Browser das Cookie der Sitzung nicht mit.
        options.set_credentials(web_sys::RequestCredentials::Include);
    }
    let url = servers::url(server, path);
    let response = JsFuture::from(window().fetch_with_str_and_init(&url, options)).await?;
    Ok(response.unchecked_into())
}

/// Der Status und, falls vorhanden, das JSON.
async fn read_json(response: &web_sys::Response) -> Result<(u16, Option<JsValue>), JsValue> {
    let is_json = response
        .headers()
        .get("content-type")
        .is_ok_and(|kind| kind.is_some_and(|kind| kind.starts_with("application/json")));
    let content = if is_json {
        Some(JsFuture::from(response.json()?).await?)
    } else {
        None
    };
    Ok((response.status(), content))
}

/// In der Desktop-App hat die Seite kein Netz. Die App fragt für sie den
/// gewählten Server.
async fn ask_app(
    method: &str,
    path: &str,
    body: Option<String>,
) -> Result<(u16, Option<JsValue>), ApiError> {
    let request = ServerRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        body,
    };
    read_answer(app::request(&request).await)
}

fn read_answer(
    answer: Result<ServerAnswer, StoreError>,
) -> Result<(u16, Option<JsValue>), ApiError> {
    let answer = answer.map_err(|_| ApiError::Unreachable)?;
    let content = answer.body.map(|body| JSON::parse(&body)).transpose();
    Ok((answer.status, content.map_err(|_| ApiError::Unreachable)?))
}

/// Ordnet eine Antwort ein. `reason` ist der Grund, den der Server nennt.
fn judge(status: u16, is_json: bool, reason: Option<String>) -> Result<(), ApiError> {
    match (status, reason) {
        (204, _) => Ok(()),
        (200..=299, _) if is_json => Ok(()),
        (503, Some(reason)) => Err(ApiError::Unavailable(reason)),
        // Der Speicher des Servers ist voll. Warten hilft dagegen nicht.
        (507, Some(reason)) => Err(ApiError::Refused(reason)),
        // Der Server ist da, erreicht aber den anderen Hauptserver nicht.
        (502, Some(reason)) => Err(ApiError::Refused(reason)),
        (500.., _) => Err(ApiError::Unreachable),
        // Anmelden mit falschem Passwort ergibt auch 401, nennt aber den Grund.
        (_, Some(reason)) if status != 401 || reason != NOT_SIGNED_IN => {
            Err(ApiError::Refused(reason))
        }
        (401, _) => Err(ApiError::NotSignedIn),
        // Ein Webserver nur mit den Dateien der Seite kennt die Adresse nicht
        // oder liefert dafür die Startseite.
        (404 | 405 | 200..=299, _) => Err(ApiError::NoServer),
        _ => Err(ApiError::Unreachable),
    }
}

/// So begründet der Server, dass die Sitzung fehlt oder abgelaufen ist.
const NOT_SIGNED_IN: &str = "Bitte melde dich an";

fn field(object: &JsValue, name: &str) -> Option<JsValue> {
    Reflect::get(object, &name.into()).ok()
}

fn text(object: &JsValue, name: &str) -> Option<String> {
    field(object, name)?.as_string()
}

fn read_list<T>(
    answer: &JsValue,
    read: impl Fn(&JsValue) -> Option<T>,
) -> Result<Vec<T>, ApiError> {
    let list: &Array = answer.dyn_ref().ok_or(ApiError::Unreachable)?;
    list.iter()
        .map(|item| read(&item))
        .collect::<Option<_>>()
        .ok_or(ApiError::Unreachable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_told_apart() {
        let reason = |text: &str| Some(text.to_owned());
        assert_eq!(judge(204, false, None), Ok(()));
        assert_eq!(judge(200, true, None), Ok(()));
        assert_eq!(
            judge(401, true, reason(NOT_SIGNED_IN)),
            Err(ApiError::NotSignedIn)
        );
        assert_eq!(
            judge(401, true, reason("Name oder Passwort ist falsch")),
            Err(ApiError::Refused(
                "Name oder Passwort ist falsch".to_owned()
            ))
        );
        // Solange Server 2 einspringt, nennt er so den Grund.
        assert_eq!(
            judge(503, true, reason("Das geht nur mit Server 1")),
            Err(ApiError::Unavailable(
                "Das geht nur mit Server 1".to_owned()
            ))
        );
        // Nur die Dateien der Website, einmal mit Startseite für alles.
        for (status, is_json) in [(404, false), (200, false)] {
            assert_eq!(judge(status, is_json, None), Err(ApiError::NoServer));
        }
        assert_eq!(
            judge(507, true, reason("Kein Platz")),
            Err(ApiError::Refused("Kein Platz".to_owned()))
        );
        assert_eq!(
            judge(502, true, reason("Server 2 fehlt")),
            Err(ApiError::Refused("Server 2 fehlt".to_owned()))
        );
        for status in [500, 502, 503, 403, 302] {
            assert_eq!(judge(status, false, None), Err(ApiError::Unreachable));
        }
    }

    #[test]
    fn reasons_end_like_sentences() {
        for reason in ["Zu kurz", "Zu kurz."] {
            assert_eq!(ApiError::Refused(reason.to_owned()).text(), "Zu kurz.");
        }
    }
}
