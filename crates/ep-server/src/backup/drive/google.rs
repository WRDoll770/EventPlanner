//! Die Schnittstelle von Google: Anmeldung (OAuth 2.0) und Drive (Version 3).
//!
//! <https://developers.google.com/identity/protocols/oauth2/web-server>
//! <https://developers.google.com/workspace/drive/api/guides/manage-uploads>

use std::time::{Duration, Instant};

use reqwest::{
    Method, RequestBuilder, Response, StatusCode, Url,
    header::{CONTENT_RANGE, CONTENT_TYPE, LOCATION, RANGE},
    redirect::Policy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::DriveError;

/// Erlaubt nur Dateien, die der Event Planner selbst angelegt hat.
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const FOLDER_TYPE: &str = "application/vnd.google-apps.folder";
const FOLDER_NAME: &str = "Event Planner Backups";

const TIMEOUT: Duration = Duration::from_secs(30);
/// Für einen Teil einer Datei. Reicht auch bei langsamen Leitungen.
const PART_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// So lange muss ein Zugriffstoken noch gelten, damit es für einen Teil reicht.
const MIN_LEFT: Duration = Duration::from_secs(11 * 60);

/// Wo Google zu erreichen ist und wie der Server Dateien dorthin schickt.
#[derive(Clone, Debug)]
pub struct GoogleApi {
    consent: Url,
    token: Url,
    revoke: Url,
    /// Endet ohne Schrägstrich.
    origin: String,
    /// Größe eines Teils. Google verlangt Vielfache von 256 KiB. Klein genug für
    /// den Speicher und eine langsame Leitung.
    pub part_size: u64,
    /// Pause vor dem ersten neuen Versuch, danach immer doppelt so lang.
    pub retry_pause: Duration,
}

impl Default for GoogleApi {
    fn default() -> Self {
        let url = |text| Url::parse(text).expect("die Adresse ist gültig");
        Self {
            consent: url("https://accounts.google.com/o/oauth2/v2/auth"),
            token: url("https://oauth2.googleapis.com/token"),
            revoke: url("https://oauth2.googleapis.com/revoke"),
            origin: "https://www.googleapis.com".to_owned(),
            part_size: 8 << 20,
            retry_pause: Duration::from_secs(2),
        }
    }
}

impl GoogleApi {
    /// Ein nachgebautes Google für Tests, nur auf dem eigenen Rechner. `None` bei
    /// jeder anderen Adresse, denn dorthin gingen sonst alle Geheimnisse.
    pub fn for_tests(address: &str) -> Option<Self> {
        let base = Url::parse(address).ok()?;
        if base.scheme() != "http" || base.host_str() != Some("127.0.0.1") {
            return None;
        }
        Some(Self {
            consent: base.join("/auth").ok()?,
            token: base.join("/token").ok()?,
            revoke: base.join("/revoke").ok()?,
            origin: base.origin().ascii_serialization(),
            // Auch kleine Backups sollen aus mehreren Teilen bestehen.
            part_size: 4 << 10,
            retry_pause: Duration::from_millis(5),
        })
    }
}

/// Der Zugang aus der Google Cloud.
///
/// Hat bewusst kein `Debug`, damit das Secret in keinem Protokoll landet.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Client {
    pub id: String,
    pub secret: String,
    /// Dorthin schickt Google den Browser zurück.
    pub redirect_url: String,
}

/// Ein Zugriffstoken und wie lange es gilt. Auch das ist geheim.
pub struct Access {
    token: String,
    until: Instant,
}

impl Access {
    pub fn is_fresh(&self) -> bool {
        self.until.saturating_duration_since(Instant::now()) > MIN_LEFT
    }
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    #[serde(default)]
    scope: String,
}

impl TokenAnswer {
    fn access(&self) -> Access {
        Access {
            token: self.access_token.clone(),
            until: Instant::now() + Duration::from_secs(self.expires_in.min(24 * 60 * 60)),
        }
    }
}

/// Eine Datei in Drive.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Google schickt große Zahlen als Text.
    size: Option<String>,
    sha256_checksum: Option<String>,
}

impl RemoteFile {
    pub fn size(&self) -> Option<u64> {
        self.size.as_deref()?.parse().ok()
    }

    pub fn has_size(&self, size: u64) -> bool {
        self.size() == Some(size)
    }

    /// Ist genau das angekommen? Fehlt die Prüfsumme, zählt nur die Größe.
    pub fn matches(&self, size: u64, sha256: &str) -> bool {
        self.has_size(size)
            && self
                .sha256_checksum
                .as_deref()
                .is_none_or(|sum| sum.eq_ignore_ascii_case(sha256))
    }
}

/// Wie weit eine Übertragung ist.
pub enum Sent {
    /// So viele Bytes sind angekommen.
    UpTo(u64),
    Complete(RemoteFile),
}

pub struct Google {
    pub api: GoogleApi,
    http: reqwest::Client,
}

impl Google {
    pub fn new(api: GoogleApi) -> Self {
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(TIMEOUT)
            .build()
            .expect("das Betriebssystem hat keine nutzbaren Zertifikate");
        Self { api, http }
    }

    /// Die Seite, auf der die Person den Zugriff erlaubt.
    pub fn consent_url(&self, client: &Client, state: &str) -> Url {
        let mut url = self.api.consent.clone();
        url.query_pairs_mut().extend_pairs([
            ("client_id", client.id.as_str()),
            ("redirect_uri", &client.redirect_url),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("access_type", "offline"),
            // Sonst gibt es beim zweiten Verbinden kein dauerhaftes Token.
            ("prompt", "consent"),
            ("state", state),
        ]);
        url
    }

    /// Tauscht den Code gegen das dauerhafte Token.
    pub async fn redeem(
        &self,
        client: &Client,
        code: &str,
    ) -> Result<(String, Access), DriveError> {
        let answer = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", &client.id),
                ("client_secret", &client.secret),
                ("redirect_uri", &client.redirect_url),
            ])
            .await?;
        if !answer.scope.split(' ').any(|scope| scope == SCOPE) {
            return Err(DriveError::NotGranted);
        }
        let access = answer.access();
        let refresh = answer
            .refresh_token
            .ok_or_else(|| DriveError::Unexpected("Das dauerhafte Token fehlt".to_owned()))?;
        Ok((refresh, access))
    }

    pub async fn access(&self, client: &Client, refresh: &str) -> Result<Access, DriveError> {
        let answer = self
            .token(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("client_id", &client.id),
                ("client_secret", &client.secret),
            ])
            .await?;
        Ok(answer.access())
    }

    async fn token(&self, form: &[(&str, &str)]) -> Result<TokenAnswer, DriveError> {
        let request = self.http.post(self.api.token.clone()).form(form);
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return read(response).await;
        }
        let body: Value = read(response).await.unwrap_or_default();
        Err(match body["error"].as_str() {
            Some("invalid_grant") => DriveError::Revoked,
            Some("invalid_client" | "unauthorized_client") => DriveError::ClientRejected,
            _ if is_overloaded(status) => DriveError::Unavailable(status.as_u16()),
            error => DriveError::Unexpected(format!("{status} {}", error.unwrap_or_default())),
        })
    }

    /// Nimmt dem Server den Zugriff wieder.
    pub async fn revoke(&self, refresh: &str) -> Result<(), DriveError> {
        let request = self.http.post(self.api.revoke.clone());
        let response = request.form(&[("token", refresh)]).send().await?;
        check(response).await.map(drop)
    }

    /// Die E-Mail-Adresse des verbundenen Kontos.
    pub async fn account(&self, access: &Access) -> Result<String, DriveError> {
        let request = self
            .request(Method::GET, "/drive/v3/about", access)
            .query(&[("fields", "user(emailAddress)")]);
        let answer: Value = read(check(request.send().await?).await?).await?;
        let address = answer["user"]["emailAddress"].as_str();
        Ok(address.unwrap_or("Unbekanntes Konto").to_owned())
    }

    /// Gibt es den Ordner noch, und liegt er nicht im Papierkorb?
    pub async fn has_folder(&self, access: &Access, id: &str) -> Result<bool, DriveError> {
        let request = self
            .request(Method::GET, &format!("/drive/v3/files/{id}"), access)
            .query(&[("fields", "trashed")]);
        match check(request.send().await?).await {
            Ok(response) => Ok(read::<Value>(response).await?["trashed"] == json!(false)),
            Err(DriveError::NotFound) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub async fn create_folder(&self, access: &Access) -> Result<String, DriveError> {
        let body = json!({ "name": FOLDER_NAME, "mimeType": FOLDER_TYPE });
        let request = self
            .request(Method::POST, "/drive/v3/files", access)
            .query(&[("fields", "id")])
            .header(CONTENT_TYPE, "application/json; charset=UTF-8")
            .body(body.to_string());
        let folder: RemoteFile = read(check(request.send().await?).await?).await?;
        Ok(folder.id)
    }

    /// Alles, was der Event Planner in diesen Ordner gelegt hat.
    pub async fn files(
        &self,
        access: &Access,
        folder: &str,
    ) -> Result<Vec<RemoteFile>, DriveError> {
        let query = format!("'{folder}' in parents and trashed = false");
        self.search(access, &query).await
    }

    /// Alles, was der Event Planner irgendwo in dieses Drive gelegt hat, auch von
    /// einem anderen Server mit demselben Zugang aus der Google Cloud.
    pub async fn all_files(&self, access: &Access) -> Result<Vec<RemoteFile>, DriveError> {
        self.search(access, "trashed = false").await
    }

    /// Liest `length` Bytes ab `start`.
    pub async fn read_part(
        &self,
        access: &Access,
        id: &str,
        start: u64,
        length: u64,
    ) -> Result<Vec<u8>, DriveError> {
        let request = self
            .request(Method::GET, &format!("/drive/v3/files/{id}"), access)
            .query(&[("alt", "media")])
            .timeout(PART_TIMEOUT)
            .header(RANGE, format!("bytes={start}-{}", start + length - 1));
        let part = check(request.send().await?).await?.bytes().await?;
        if part.len() as u64 != length {
            let answer = "Der Teil hat die falsche Länge".to_owned();
            return Err(DriveError::Unexpected(answer));
        }
        Ok(part.into())
    }

    async fn search(&self, access: &Access, query: &str) -> Result<Vec<RemoteFile>, DriveError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            files: Vec<RemoteFile>,
            next_page_token: Option<String>,
        }
        let mut files = Vec::new();
        let mut next = None;
        loop {
            let mut request = self
                .request(Method::GET, "/drive/v3/files", access)
                .query(&[
                    ("q", query),
                    ("fields", "nextPageToken,files(id,name,size,sha256Checksum)"),
                    ("pageSize", "1000"),
                ]);
            if let Some(token) = &next {
                request = request.query(&[("pageToken", token)]);
            }
            let page: Page = read(check(request.send().await?).await?).await?;
            files.extend(page.files);
            next = page.next_page_token;
            if next.is_none() {
                return Ok(files);
            }
        }
    }

    /// Löscht endgültig, am Papierkorb vorbei. Sonst bliebe der Platz belegt.
    pub async fn delete(&self, access: &Access, id: &str) -> Result<(), DriveError> {
        let request = self.request(Method::DELETE, &format!("/drive/v3/files/{id}"), access);
        match check(request.send().await?).await {
            Ok(_) | Err(DriveError::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Beginnt eine Übertragung in Teilen. Das Ergebnis ist ihre Adresse.
    pub async fn begin_upload(
        &self,
        access: &Access,
        folder: &str,
        name: &str,
        size: u64,
    ) -> Result<Url, DriveError> {
        let body = json!({ "name": name, "parents": [folder] });
        let request = self
            .request(Method::POST, "/upload/drive/v3/files", access)
            .query(&[
                ("uploadType", "resumable"),
                ("fields", "id,name,size,sha256Checksum"),
            ])
            .header(CONTENT_TYPE, "application/json; charset=UTF-8")
            .header("x-upload-content-type", "application/octet-stream")
            .header("x-upload-content-length", size)
            .body(body.to_string());
        let response = check(request.send().await?).await?;
        let session = response
            .headers()
            .get(LOCATION)
            .and_then(|location| Url::parse(location.to_str().ok()?).ok())
            // Das Zugriffstoken geht nur an Google.
            .filter(|url| url.origin().ascii_serialization() == self.api.origin);
        session.ok_or_else(|| {
            DriveError::Unexpected("Die Adresse für die Übertragung fehlt".to_owned())
        })
    }

    /// Schickt einen Teil ab `start`. Ein leerer fragt nur, was schon da ist.
    pub async fn send_part(
        &self,
        access: &Access,
        session: &Url,
        start: u64,
        part: Vec<u8>,
        size: u64,
    ) -> Result<Sent, DriveError> {
        let range = match part.len() as u64 {
            0 => format!("bytes */{size}"),
            length => format!("bytes {start}-{}/{size}", start + length - 1),
        };
        let request = self
            .http
            .put(session.clone())
            .bearer_auth(&access.token)
            .timeout(PART_TIMEOUT)
            .header(CONTENT_RANGE, range)
            .body(part);
        let response = request.send().await?;
        if response.status() == StatusCode::PERMANENT_REDIRECT {
            let range = response.headers().get(RANGE);
            let arrived = range.map(|range| range.to_str().ok().and_then(parse_range));
            return match arrived {
                None => Ok(Sent::UpTo(0)),
                Some(Some(arrived)) => Ok(Sent::UpTo(arrived)),
                Some(None) => Err(DriveError::Unexpected("Range ist unlesbar".to_owned())),
            };
        }
        Ok(Sent::Complete(read(check(response).await?).await?))
    }

    fn request(&self, method: Method, path: &str, access: &Access) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.api.origin))
            .bearer_auth(&access.token)
    }
}

/// Aus `bytes=0-42` werden 43 angekommene Bytes.
fn parse_range(text: &str) -> Option<u64> {
    let last: u64 = text.strip_prefix("bytes=0-")?.parse().ok()?;
    last.checked_add(1)
}

fn is_overloaded(status: StatusCode) -> bool {
    status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
}

async fn read<T: DeserializeOwned>(response: Response) -> Result<T, DriveError> {
    let body = response.bytes().await?;
    serde_json::from_slice(&body)
        // Ohne den Inhalt, denn darin kann ein Token stehen.
        .map_err(|_| DriveError::Unexpected("Die Antwort ist nicht lesbar".to_owned()))
}

async fn check(response: Response) -> Result<Response, DriveError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = read(response).await.unwrap_or_default();
    Err(refusal(status, &body))
}

fn refusal(status: StatusCode, body: &Value) -> DriveError {
    let error = &body["error"];
    match (status, error["errors"][0]["reason"].as_str()) {
        (StatusCode::UNAUTHORIZED, _) => DriveError::TokenExpired,
        (StatusCode::NOT_FOUND | StatusCode::GONE, _) => DriveError::NotFound,
        (_, Some("storageQuotaExceeded")) => DriveError::Full,
        (_, Some("rateLimitExceeded" | "userRateLimitExceeded")) => {
            DriveError::Unavailable(status.as_u16())
        }
        (_, Some("accessNotConfigured")) => DriveError::ApiDisabled,
        (_, Some("insufficientPermissions")) => DriveError::NotGranted,
        _ if is_overloaded(status) => DriveError::Unavailable(status.as_u16()),
        (_, reason) => DriveError::Unexpected(format!("{status} {}", reason.unwrap_or_default())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_addresses_stay_on_this_computer() {
        assert!(GoogleApi::for_tests("http://127.0.0.1:8099").is_some());
        for address in [
            "",
            "https://127.0.0.1",
            "http://example.com",
            "http://127.0.0.1.example.com",
            "http://127.0.0.1@example.com",
        ] {
            assert!(GoogleApi::for_tests(address).is_none(), "{address}");
        }
    }

    #[test]
    fn arrived_bytes_are_counted_from_the_start() {
        assert_eq!(parse_range("bytes=0-42"), Some(43));
        for wrong in [
            "",
            "bytes=0-",
            "bytes=5-42",
            "0-42",
            "bytes=0-18446744073709551615",
        ] {
            assert_eq!(parse_range(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn refusals_name_what_helps() {
        let reason = |status, reason: &str| {
            let body = json!({ "error": { "errors": [{ "reason": reason }] } });
            refusal(StatusCode::from_u16(status).unwrap(), &body)
        };
        assert!(matches!(
            reason(403, "storageQuotaExceeded"),
            DriveError::Full
        ));
        assert!(matches!(
            reason(403, "accessNotConfigured"),
            DriveError::ApiDisabled
        ));
        assert!(reason(403, "userRateLimitExceeded").is_temporary());
        assert!(reason(503, "backendError").is_temporary());
        assert!(reason(401, "authError").is_temporary());
        assert!(!reason(403, "forbidden").is_temporary());
        // Ein Proxy antwortet oft ohne JSON.
        assert!(refusal(StatusCode::BAD_GATEWAY, &Value::Null).is_temporary());
        assert!(!refusal(StatusCode::BAD_REQUEST, &Value::Null).is_temporary());
    }
}
