//! Anfragen an den Hauptserver.

use std::{collections::BTreeMap, ops::Range, sync::Arc, time::Duration};

use ep_core::{ContentPurpose, GdtfFile, Id, ObjectRef};
use ep_json::{Absence, RightsByProject, ServerAnswer, ServerRequest};
use ep_store::ContentHash;
use reqwest::{
    Client, ClientBuilder, Method, RequestBuilder, Response, StatusCode, Url,
    header::{CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, RANGE, SET_COOKIE},
    redirect::Policy,
};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    AppError,
    detour::{CurrentWay, Proxy},
    media::MediaFile,
    saved::SavedAccount,
};

/// So lange darf eine Antwort dauern. Die Anmeldung rechnet absichtlich langsam.
const TIMEOUT: Duration = Duration::from_secs(15);
/// So lange darf ein einzelner Teil einer Datei brauchen, auch bei schlechtem Netz.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
/// Große Dateien brauchen lange. Eine tote Verbindung fällt schon vorher auf, siehe
/// [`SILENCE`].
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
/// So lange darf mitten in einer Antwort nichts kommen.
const SILENCE: Duration = Duration::from_secs(60);
/// Mehr nimmt die App nicht an. Listen von Personen sind viel
/// kleiner, und größere Bilder zeigt der Chat nicht von selbst.
const LARGEST_ANSWER: usize = 16 * 1024 * 1024;
/// So nennt der Server das Cookie der Sitzung.
const SESSION_COOKIE: &str = "__Host-ep_session";

#[derive(Clone)]
pub struct Http {
    direct: Client,
    /// Fehlt, wenn dieser Rechner den Proxy dafür nicht zulässt. Dann bleibt nur der
    /// direkte Weg.
    detour: Option<Detour>,
}

#[derive(Clone)]
struct Detour {
    client: Client,
    way: CurrentWay,
    /// Läuft, solange es jemanden gibt, der ihn braucht.
    _proxy: Arc<Proxy>,
}

pub struct Reply {
    pub answer: ServerAnswer,
    /// Neues Cookie der Sitzung, falls der Server eines gesetzt hat.
    pub session: Option<String>,
}

#[derive(Deserialize)]
struct SessionInfo {
    id: String,
    name: String,
    is_admin: bool,
    permissions: Vec<String>,
    /// Ältere Server kennen das noch nicht.
    #[serde(default)]
    projects: RightsByProject,
    /// Ältere Server kennen das noch nicht.
    #[serde(default)]
    needs_new_password: bool,
}

#[derive(Deserialize)]
struct PersonInfo {
    id: String,
    name: String,
    // Ältere Server kennen diese beiden noch nicht.
    #[serde(default)]
    is_blocked: bool,
    #[serde(default)]
    is_deleted: bool,
}

impl Http {
    /// Fragt über den festgelegten PC, sobald `way` das zulässt.
    pub async fn new(way: CurrentWay) -> Result<Self, AppError> {
        let direct = client().build().map_err(AppError::Http)?;
        let detour = match Proxy::start(way.clone()).await {
            Ok(proxy) => {
                let secret = HeaderValue::from_str(proxy.secret()).expect("nur einfache Zeichen");
                let through = reqwest::Proxy::https(proxy.url())
                    .map_err(AppError::Http)?
                    .custom_http_auth(secret);
                // Offene Verbindungen gelten nur für ihren Weg. Darum gibt es zwei.
                let client = client().proxy(through).build().map_err(AppError::Http)?;
                Some(Detour {
                    client,
                    way,
                    _proxy: Arc::new(proxy),
                })
            }
            Err(_) => None,
        };
        Ok(Self { direct, detour })
    }

    /// Unverschlüsselt geht nichts über ein anderes Gerät.
    fn client(&self, url: &Url) -> &Client {
        match &self.detour {
            Some(detour) if url.scheme() == "https" && detour.way.detour().is_some() => {
                &detour.client
            }
            _ => &self.direct,
        }
    }

    pub async fn send(
        &self,
        server: &str,
        session: Option<&str>,
        request: ServerRequest,
    ) -> Result<Reply, AppError> {
        let url = api_url(server, &request.path).ok_or(AppError::InvalidRequest)?;
        let method = match request.method.as_str() {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "DELETE" => Method::DELETE,
            _ => return Err(AppError::InvalidRequest),
        };
        let mut sending = with_session(self.client(&url).request(method, url), session)?;
        if let Some(body) = request.body {
            sending = sending.header(CONTENT_TYPE, "application/json").body(body);
        }
        read(sending).await
    }

    /// Schickt einen Teil einer Datei.
    pub async fn send_bytes(
        &self,
        server: &str,
        session: &str,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<ServerAnswer, AppError> {
        let url = api_url(server, path).ok_or(AppError::InvalidRequest)?;
        let sending = with_session(self.client(&url).put(url), Some(session))?
            .header(CONTENT_TYPE, "application/octet-stream")
            .timeout(TRANSFER_TIMEOUT)
            .body(bytes);
        Ok(read(sending).await?.answer)
    }

    /// Beginnt, eine Datei an einer Chat-Nachricht zu laden.
    pub async fn attachment(
        &self,
        server: &str,
        session: &str,
        message: Id,
        number: usize,
        purpose: ContentPurpose,
    ) -> Result<Response, AppError> {
        let path = attachment_path(message, number, purpose);
        self.content(server, session, &path).await
    }

    /// Beginnt, eine Datei aus einem Projekt oder der GDTF-Ablage zu laden. Ohne
    /// `version` ist es die Fassung, die gerade gilt. In der Ablage gibt es nur eine.
    pub async fn file(
        &self,
        server: &str,
        session: &str,
        file: ObjectRef,
        version: Option<Id>,
        purpose: ContentPurpose,
    ) -> Result<Response, AppError> {
        let path = file_path(file, version, purpose);
        self.content(server, session, &path).await
    }

    /// Lädt einen Teil eines 3D-Modells.
    pub async fn model_part(
        &self,
        server: &str,
        session: &str,
        project: Id,
        hash: &str,
        range: Range<u64>,
    ) -> Result<Vec<u8>, AppError> {
        // Die Prüfsumme kommt von der Oberfläche und steht gleich in einer Adresse.
        if range.is_empty() || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(AppError::InvalidRequest);
        }
        let length = usize::try_from(range.end - range.start);
        let length = length.map_err(|_| AppError::InvalidRequest)?;
        let path = format!("api/models/content?project={project}&hash={hash}");
        let url = api_url(server, &path).ok_or(AppError::InvalidRequest)?;
        let request = with_session(self.client(&url).get(url), Some(session))?
            .header(RANGE, format!("bytes={}-{}", range.start, range.end - 1))
            .timeout(TRANSFER_TIMEOUT);
        let response = request.send().await.map_err(AppError::Http)?;
        if !response.status().is_success() {
            return Err(refusal(response.status()));
        }
        // Mehr nimmt sie nicht an, auch wenn ein Dienst dazwischen die Angabe überging
        // und alles schickt.
        let content = read_content(response, length).await?;
        if content.len() == length {
            Ok(content)
        } else {
            Err(AppError::ServerFailed)
        }
    }

    /// Holt von einer Datei nur die Bytes von `first` bis `last`, um sie abzuspielen.
    /// Reicht die Datei nicht so weit, hat die Antwort den Status 416.
    pub async fn media_part(
        &self,
        server: &str,
        session: &str,
        file: MediaFile,
        first: u64,
        last: u64,
    ) -> Result<Response, AppError> {
        let show = ContentPurpose::Show;
        let path = match file {
            MediaFile::Project { file, version } => file_path(file, version, show),
            MediaFile::Attachment { message, number } => attachment_path(message, number, show),
        };
        let url = api_url(server, &path).ok_or(AppError::InvalidRequest)?;
        let response = with_session(self.client(&url).get(url), Some(session))?
            .header(RANGE, format!("bytes={first}-{last}"))
            .timeout(TRANSFER_TIMEOUT)
            .send()
            .await
            .map_err(AppError::Http)?;
        match response.status() {
            StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE => Ok(response),
            status => Err(refusal(status)),
        }
    }

    /// Beginnt, eine Version eines Plugins zu laden: eine Datei daraus oder alle als
    /// Archiv.
    pub async fn plugin_version(
        &self,
        server: &str,
        session: &str,
        plugin: Id,
        version: Id,
        file: Option<usize>,
    ) -> Result<Response, AppError> {
        let mut path = format!("api/plugins/content?plugin={plugin}&version={version}");
        if let Some(file) = file {
            path += &format!("&file={file}");
        }
        self.content(server, session, &path).await
    }

    /// Beginnt, ein Bild von der Seite eines Plugins zu laden.
    pub async fn plugin_image(
        &self,
        server: &str,
        session: &str,
        plugin: Id,
        image: ContentHash,
    ) -> Result<Response, AppError> {
        let path = format!("api/plugins/image?plugin={plugin}&image={image}");
        self.content(server, session, &path).await
    }

    async fn content(&self, server: &str, session: &str, path: &str) -> Result<Response, AppError> {
        let url = api_url(server, path).ok_or(AppError::InvalidRequest)?;
        let response = with_session(self.client(&url).get(url), Some(session))?
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(AppError::Http)?;
        match response.status() {
            StatusCode::OK => Ok(response),
            status => Err(refusal(status)),
        }
    }

    /// Wie [`Self::send`], versucht aber der Reihe nach alle Hauptserver. Liefert auch
    /// die Adresse, von der die Antwort kommt.
    pub async fn send_to_any(
        &self,
        servers: &[String],
        session: Option<&str>,
        request: ServerRequest,
    ) -> Result<(String, Reply), AppError> {
        let mut servers = servers.iter().peekable();
        while let Some(server) = servers.next() {
            let result = self.send(server, session, request.clone()).await;
            if servers.peek().is_some() && was_not_handled(&result, request.method == "GET") {
                continue;
            }
            return Ok((server.clone(), result?));
        }
        Err(AppError::InvalidRequest)
    }

    /// Der erste Hauptserver, der antwortet. Antwortet keiner, ist es der erste.
    pub async fn first_answering(&self, servers: &[String]) -> String {
        for server in servers {
            if self.check(server).await.is_ok() {
                return server.clone();
            }
        }
        servers.first().cloned().unwrap_or_default()
    }

    /// Antwortet unter dieser Adresse ein Event Planner?
    pub async fn check(&self, server: &str) -> Result<(), AppError> {
        #[derive(Deserialize)]
        #[expect(dead_code, reason = "es zählt nur, ob die Angabe da ist")]
        struct ServerInfo {
            is_set_up: bool,
        }
        self.get::<ServerInfo>(server, None, "api/server").await?;
        Ok(())
    }

    /// Wer mit `session` angemeldet ist, mit den Namen aller Personen. `None`,
    /// solange die Person ihr temporäres Passwort noch ersetzen muss.
    pub async fn account(
        &self,
        server: &str,
        session: &str,
    ) -> Result<Option<SavedAccount>, AppError> {
        let info: SessionInfo = self.get(server, Some(session), "api/session").await?;
        if info.needs_new_password {
            return Ok(None);
        }
        let people: Vec<PersonInfo> = self.get(server, Some(session), "api/people").await?;
        Ok(Some(SavedAccount {
            id: info.id,
            name: info.name,
            is_admin: info.is_admin,
            permissions: info.permissions,
            projects: info.projects,
            absent: people
                .iter()
                .filter_map(|person| {
                    let absence = Absence::new(person.is_blocked, person.is_deleted)?;
                    Some((person.id.clone(), absence))
                })
                .collect(),
            names: people
                .into_iter()
                .map(|person| (person.id, person.name))
                .collect::<BTreeMap<_, _>>(),
        }))
    }

    /// Fragt nach etwas, das es auf dem Server nicht geben muss. Ältere Server
    /// kennen auch die Frage nicht.
    pub async fn find<T: DeserializeOwned>(
        &self,
        server: &str,
        session: &str,
        path: &str,
    ) -> Result<Option<T>, AppError> {
        let request = ServerRequest {
            method: "GET".to_owned(),
            path: path.to_owned(),
            body: None,
        };
        let answer = self.send(server, Some(session), request).await?.answer;
        match answer.status {
            204 | 404 => Ok(None),
            _ => parse(answer).map(Some),
        }
    }

    /// Lädt genau `size` Bytes in den Speicher.
    pub async fn download(
        &self,
        server: &str,
        session: &str,
        path: &str,
        size: u64,
    ) -> Result<Vec<u8>, AppError> {
        let url = api_url(server, path).ok_or(AppError::InvalidRequest)?;
        let mut response = with_session(self.client(&url).get(url), Some(session))?
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(AppError::Http)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(AppError::NotSignedIn),
            // Der Server bietet inzwischen vielleicht einen neueren Stand an.
            _ => return Err(AppError::IncompletePackage),
        }
        // Dann lohnt es sich nicht, erst alles zu laden.
        if response.content_length().is_some_and(|real| real != size) {
            return Err(AppError::IncompletePackage);
        }
        let size = usize::try_from(size).map_err(|_| AppError::IncompletePackage)?;
        // Gleich genug Platz, sonst liegt das Paket beim Wachsen zeitweise mehrfach im
        // Speicher.
        let mut content = Vec::new();
        content
            .try_reserve_exact(size)
            .map_err(|_| AppError::IncompletePackage)?;
        while let Some(part) = response
            .chunk()
            .await
            .map_err(|_| AppError::IncompletePackage)?
        {
            if part.len() > size - content.len() {
                return Err(AppError::IncompletePackage);
            }
            content.extend_from_slice(&part);
        }
        if content.len() < size {
            return Err(AppError::IncompletePackage);
        }
        Ok(content)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        server: &str,
        session: Option<&str>,
        path: &str,
    ) -> Result<T, AppError> {
        let request = ServerRequest {
            method: "GET".to_owned(),
            path: path.to_owned(),
            body: None,
        };
        self.ask(server, session, request).await
    }

    /// Stellt eine Anfrage, auf die der Server mit `T` antwortet.
    pub async fn ask<T: DeserializeOwned>(
        &self,
        server: &str,
        session: Option<&str>,
        request: ServerRequest,
    ) -> Result<T, AppError> {
        parse(self.send(server, session, request).await?.answer)
    }
}

fn attachment_path(message: Id, number: usize, purpose: ContentPurpose) -> String {
    let show = purpose == ContentPurpose::Show;
    format!("api/chat/content?message={message}&attachment={number}&show={show}")
}

fn file_path(file: ObjectRef, version: Option<Id>, purpose: ContentPurpose) -> String {
    let ObjectRef { project, object } = file;
    if GdtfFile::is_in_library(file) {
        // Dort ist jede Datei genau eine Fassung.
        return format!("api/gdtf/content?file={object}");
    }
    let show = purpose == ContentPurpose::Show;
    let mut path = format!("api/files/content?project={project}&entry={object}&show={show}");
    if let Some(version) = version {
        path += &format!("&version={version}");
    }
    path
}

/// Warum der Server den Inhalt einer Datei nicht liefert.
fn refusal(status: StatusCode) -> AppError {
    match status {
        StatusCode::UNAUTHORIZED => AppError::NotSignedIn,
        status if status.is_server_error() => AppError::ServerFailed,
        _ => AppError::NoAttachment,
    }
}

fn client() -> ClientBuilder {
    Client::builder()
        .timeout(TIMEOUT)
        .read_timeout(SILENCE)
        // Sonst ginge das Cookie womöglich an einen fremden Server.
        .redirect(Policy::none())
        // Auch der Abgleich nimmt nie den Proxy des Systems.
        .no_proxy()
}

/// Liest, was der Server geantwortet hat.
fn parse<T: DeserializeOwned>(answer: ServerAnswer) -> Result<T, AppError> {
    match (StatusCode::from_u16(answer.status), answer.body) {
        (Ok(StatusCode::OK), Some(body)) => {
            serde_json::from_str(&body).map_err(|_| AppError::NoPlanner)
        }
        (Ok(StatusCode::UNAUTHORIZED), _) => Err(AppError::NotSignedIn),
        (Ok(status), _) if status.is_server_error() => Err(AppError::ServerFailed),
        _ => Err(AppError::NoPlanner),
    }
}

/// Darf dieselbe Anfrage noch an den anderen Hauptserver gehen?
///
/// Bei einer Änderung nur, wenn sie sicher nicht ausgeführt wurde.
fn was_not_handled(result: &Result<Reply, AppError>, is_question: bool) -> bool {
    match result {
        Ok(reply) => match reply.answer.status {
            503 => true,
            502 | 504 => is_question,
            _ => false,
        },
        Err(AppError::Http(error)) => is_question || error.is_connect(),
        Err(_) => false,
    }
}

fn with_session(
    request: RequestBuilder,
    session: Option<&str>,
) -> Result<RequestBuilder, AppError> {
    let Some(session) = session else {
        return Ok(request);
    };
    let mut cookie = HeaderValue::try_from(session).map_err(|_| AppError::InvalidRequest)?;
    cookie.set_sensitive(true);
    Ok(request.header(COOKIE, cookie))
}

/// Sendet und liest die ganze Antwort.
async fn read(request: RequestBuilder) -> Result<Reply, AppError> {
    let response = request.send().await.map_err(AppError::Http)?;
    let status = response.status().as_u16();
    let session = session_cookie(response.headers());
    let is_json = response
        .headers()
        .get(CONTENT_TYPE)
        .is_some_and(|kind| kind.as_bytes().starts_with(b"application/json"));
    let content = read_content(response, LARGEST_ANSWER).await?;
    let body = if is_json {
        Some(String::from_utf8(content).map_err(|_| AppError::NoPlanner)?)
    } else {
        None
    };
    Ok(Reply {
        answer: ServerAnswer { status, body },
        session,
    })
}

/// Der ganze Inhalt, höchstens `limit` Bytes.
pub async fn read_content(mut response: Response, limit: usize) -> Result<Vec<u8>, AppError> {
    let mut content = Vec::new();
    while let Some(part) = response.chunk().await.map_err(AppError::Http)? {
        if content.len() + part.len() > limit {
            return Err(AppError::NoPlanner);
        }
        content.extend_from_slice(&part);
    }
    Ok(content)
}

/// `None`, wenn der Pfad nicht zur Schnittstelle dieses Servers gehört.
fn api_url(server: &str, path: &str) -> Option<Url> {
    let server = Url::parse(server).ok()?;
    let url = server.join(path).ok()?;
    let is_api = url.origin() == server.origin()
        && url.path().starts_with("/api/")
        && url.username().is_empty()
        && url.password().is_none();
    is_api.then_some(url)
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|header| {
            let pair = header.to_str().ok()?.split(';').next()?.trim();
            let (name, value) = pair.split_once('=')?;
            (name == SESSION_COOKIE && !value.is_empty()).then(|| pair.to_owned())
        })
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_stay_at_the_interface_of_the_server() {
        let server = "https://planer.example.com";
        let url = |path| api_url(server, path).map(String::from);
        assert_eq!(
            url("api/accounts?a=b").as_deref(),
            Some("https://planer.example.com/api/accounts?a=b")
        );
        for foreign in [
            "health",
            "api/../health",
            "api/%2e%2e/health",
            "//example.com/api/x",
            "https://example.com/api/x",
            "https://kim@planer.example.com/api/x",
            "http://planer.example.com/api/x",
            "\\\\example.com/api/x",
        ] {
            assert_eq!(url(foreign), None, "{foreign}");
        }
    }

    #[test]
    fn only_a_new_session_counts() {
        let headers = |values: &[&'static str]| {
            let values = values.iter().map(|value| HeaderValue::from_static(value));
            values.map(|value| (SET_COOKIE, value)).collect()
        };
        let new = headers(&["other=1; Path=/", "__Host-ep_session=abc; Path=/; Secure"]);
        assert_eq!(
            session_cookie(&new).as_deref(),
            Some("__Host-ep_session=abc")
        );
        let ended = headers(&["__Host-ep_session=; Max-Age=0"]);
        assert_eq!(session_cookie(&ended), None);
    }
}
