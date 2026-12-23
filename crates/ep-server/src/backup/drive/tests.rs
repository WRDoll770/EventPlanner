//! Prüft alles gegen ein nachgebautes Google auf diesem Rechner.

use std::{collections::BTreeMap, fs, sync::Arc};

use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{Path as UrlPath, Query, Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{AUTHORIZATION, CONTENT_RANGE, COOKIE, LOCATION, RANGE, SET_COOKIE},
    },
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use ep_store::{FileLimits, FileStore, Store};
use reqwest::Url;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use super::*;
use crate::{
    Copier, DataDir, OidcSettings, SetupCode,
    backup::{BackupKey, Backups},
};

const PASSWORD: &str = "ein langes Passwort";
const SECRET: &str = "geheimes-client-secret";
const REFRESH: &str = "geheimes-dauertoken";
const ACCESS: &str = "geheimes-zugriffstoken";
const REDIRECT: &str = "https://planner.example.com/api/backups/drive/callback";
const DAY: Duration = Duration::from_secs(86_400);

type Query_ = Query<BTreeMap<String, String>>;

#[derive(Clone, Default)]
struct StoredFile {
    name: String,
    folder: String,
    content: Vec<u8>,
}

/// Was als Nächstes schiefgeht.
#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    /// Nimmt nur die Hälfte eines Teils an.
    HalfPart,
    /// Speichert den Teil, antwortet aber mit einem Fehler.
    LostAnswer,
    /// Das Zugriffstoken gilt plötzlich nicht mehr.
    Expired,
    /// Verändert ein Byte.
    Damage,
}

#[derive(Default)]
struct Cloud {
    origin: String,
    files: BTreeMap<String, StoredFile>,
    folders: Vec<String>,
    uploads: BTreeMap<String, (StoredFile, u64)>,
    number: usize,
    troubles: Vec<Trouble>,
    /// Antworten mit diesem Fehler auf jede Anfrage an Drive.
    refusal: Option<(u16, &'static str)>,
    is_revoked: bool,
    scope: Option<&'static str>,
    parts: usize,
    revoked: Vec<String>,
}

type Shared = State<Arc<Mutex<Cloud>>>;

impl Cloud {
    fn id(&mut self, kind: &str) -> String {
        self.number += 1;
        format!("{kind}{}", self.number)
    }

    /// Prüft das Token und ob gerade etwas gestört ist.
    fn check(&self, headers: &HeaderMap) -> Result<(), Response> {
        let expected = format!("Bearer {ACCESS}");
        assert_eq!(headers[AUTHORIZATION], expected.as_str());
        match self.refusal {
            None => Ok(()),
            Some((status, reason)) => Err(refuse(status, reason)),
        }
    }
}

fn refuse(status: u16, reason: &str) -> Response {
    let body = json!({ "error": { "code": status, "errors": [{ "reason": reason }] } });
    (StatusCode::from_u16(status).unwrap(), Json(body)).into_response()
}

fn describe(id: &str, file: &StoredFile) -> Value {
    json!({
        "id": id,
        "name": file.name,
        "size": file.content.len().to_string(),
        "sha256Checksum": hex(&Sha256::digest(&file.content)),
    })
}

fn lock(cloud: &Mutex<Cloud>) -> MutexGuard<'_, Cloud> {
    cloud.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn token(State(cloud): Shared, body: String) -> Response {
    let url = Url::parse(&format!("http://localhost/?{body}")).unwrap();
    let form: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    let cloud = lock(&cloud);
    let refuse = |error| (StatusCode::BAD_REQUEST, Json(json!({ "error": error })));
    if form["client_secret"] != SECRET {
        return refuse("invalid_client").into_response();
    }
    let mut answer = json!({
        "access_token": ACCESS,
        "expires_in": 3599,
        "scope": cloud.scope.unwrap_or("https://www.googleapis.com/auth/drive.file"),
    });
    if form["grant_type"] == "authorization_code" {
        assert_eq!(form["redirect_uri"], REDIRECT);
        if form["code"] != "ein-code" {
            return refuse("invalid_grant").into_response();
        }
        answer["refresh_token"] = json!(REFRESH);
    } else if cloud.is_revoked || form["refresh_token"] != REFRESH {
        return refuse("invalid_grant").into_response();
    }
    Json(answer).into_response()
}

async fn revoke(State(cloud): Shared, body: String) {
    lock(&cloud).revoked.push(body);
}

async fn about(State(cloud): Shared, headers: HeaderMap) -> Response {
    if let Err(refusal) = lock(&cloud).check(&headers) {
        return refusal;
    }
    Json(json!({ "user": { "emailAddress": "team@example.com" } })).into_response()
}

async fn list_files(State(cloud): Shared, headers: HeaderMap, query: Query_) -> Response {
    let cloud = lock(&cloud);
    if let Err(refusal) = cloud.check(&headers) {
        return refusal;
    }
    // Ohne Ordner sind alle gefragt.
    let folder = query["q"].split('\'').nth(1);
    assert_eq!(
        query["q"],
        match folder {
            Some(folder) => format!("'{folder}' in parents and trashed = false"),
            None => "trashed = false".to_owned(),
        }
    );
    // Immer nur zwei auf einmal, damit auch das Blättern geprüft ist.
    let start: usize = query
        .get("pageToken")
        .map_or(0, |token| token.parse().unwrap());
    let all: Vec<_> = cloud
        .files
        .iter()
        .filter(|(_, file)| folder.is_none_or(|folder| file.folder == folder))
        .map(|(id, file)| describe(id, file))
        .collect();
    let mut answer = json!({ "files": all.iter().skip(start).take(2).collect::<Vec<_>>() });
    if start + 2 < all.len() {
        answer["nextPageToken"] = json!((start + 2).to_string());
    }
    Json(answer).into_response()
}

async fn create_folder(State(cloud): Shared, headers: HeaderMap, body: Bytes) -> Response {
    let mut cloud = lock(&cloud);
    if let Err(refusal) = cloud.check(&headers) {
        return refusal;
    }
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["mimeType"], "application/vnd.google-apps.folder");
    let id = cloud.id("ordner");
    cloud.folders.push(id.clone());
    Json(json!({ "id": id })).into_response()
}

/// Zeigt einen Ordner oder mit `alt=media` einen Teil einer Datei.
async fn show_file(
    State(cloud): Shared,
    headers: HeaderMap,
    query: Query_,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let mut cloud = lock(&cloud);
    if let Err(refusal) = cloud.check(&headers) {
        return refusal;
    }
    if query.get("alt").is_some_and(|alt| alt == "media") {
        let range = headers[RANGE].to_str().unwrap();
        let (first, last) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
        let mut part = cloud.files[&id].content[first..=last].to_vec();
        match cloud.troubles.pop() {
            Some(Trouble::Expired) => return refuse(401, "authError"),
            Some(Trouble::LostAnswer) => return refuse(503, "backendError"),
            Some(Trouble::Damage) => part[0] ^= 1,
            Some(Trouble::HalfPart) | None => {}
        }
        return (StatusCode::PARTIAL_CONTENT, part).into_response();
    }
    if cloud.folders.contains(&id) {
        Json(json!({ "trashed": false })).into_response()
    } else {
        refuse(404, "notFound")
    }
}

async fn delete_file(
    State(cloud): Shared,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let mut cloud = lock(&cloud);
    if let Err(refusal) = cloud.check(&headers) {
        return refusal;
    }
    match cloud.files.remove(&id) {
        Some(_) => StatusCode::NO_CONTENT.into_response(),
        None => refuse(404, "notFound"),
    }
}

async fn begin_upload(
    State(cloud): Shared,
    headers: HeaderMap,
    query: Query_,
    body: Bytes,
) -> Response {
    let mut cloud = lock(&cloud);
    if let Err(refusal) = cloud.check(&headers) {
        return refusal;
    }
    assert_eq!(query["uploadType"], "resumable");
    let size = headers["x-upload-content-length"].to_str().unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let file = StoredFile {
        name: body["name"].as_str().unwrap().to_owned(),
        folder: body["parents"][0].as_str().unwrap().to_owned(),
        content: Vec::new(),
    };
    let id = cloud.id("upload");
    cloud
        .uploads
        .insert(id.clone(), (file, size.parse().unwrap()));
    [(LOCATION, format!("{}/session/{id}", cloud.origin))].into_response()
}

async fn receive_part(
    State(cloud): Shared,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    part: Bytes,
) -> Response {
    let mut cloud = lock(&cloud);
    if let Err(refusal) = cloud.check(&headers) {
        return refusal;
    }
    let range = headers[CONTENT_RANGE].to_str().unwrap().to_owned();
    let (range, total) = range
        .strip_prefix("bytes ")
        .unwrap()
        .split_once('/')
        .unwrap();
    let trouble = if part.is_empty() {
        None
    } else {
        cloud.parts += 1;
        cloud.troubles.pop()
    };
    let (mut file, size) = cloud.uploads[&id].clone();
    assert_eq!(total.parse(), Ok(size));
    if part.is_empty() {
        assert_eq!(range, "*");
    } else {
        let start = file.content.len();
        assert_eq!(range, format!("{start}-{}", start + part.len() - 1));
        let is_last = (start + part.len()) as u64 == size;
        assert!(is_last || part.len() == 4096);
        match trouble {
            Some(Trouble::Expired) => return refuse(401, "authError"),
            Some(Trouble::HalfPart) => file.content.extend(&part[..part.len() / 2]),
            _ => file.content.extend(&part),
        }
        if trouble == Some(Trouble::Damage) {
            *file.content.last_mut().unwrap() ^= 1;
        }
    }
    cloud.uploads.insert(id.clone(), (file.clone(), size));
    let arrived = file.content.len();
    let is_complete = arrived as u64 == size;
    if is_complete {
        cloud.files.insert(format!("datei-{id}"), file.clone());
    }
    if trouble == Some(Trouble::LostAnswer) {
        return refuse(503, "backendError");
    }
    if is_complete {
        return Json(describe(&format!("datei-{id}"), &file)).into_response();
    }
    let status = StatusCode::PERMANENT_REDIRECT;
    match arrived {
        0 => status.into_response(),
        _ => (status, [(RANGE, format!("bytes=0-{}", arrived - 1))]).into_response(),
    }
}

/// Ein Server mit eingerichteten Backups und das nachgebaute Google.
struct Setup {
    cloud: Arc<Mutex<Cloud>>,
    backups: Backups,
    router: Router,
    data: TempDir,
    target: TempDir,
    cookie: String,
    google: JoinHandle<()>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.google.abort();
    }
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    text: String,
    body: Value,
}

impl Setup {
    async fn new() -> Self {
        Self::with(true).await
    }

    /// Ohne eigenen Ordner bleiben Backups nur in Google Drive.
    async fn with(has_folder: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let cloud = Arc::new(Mutex::new(Cloud {
            origin: origin.clone(),
            ..Cloud::default()
        }));
        let router = Router::new()
            .route("/token", post(token))
            .route("/revoke", post(revoke))
            .route("/drive/v3/about", get(about))
            .route("/drive/v3/files", get(list_files).post(create_folder))
            .route("/drive/v3/files/{id}", get(show_file).delete(delete_file))
            .route("/upload/drive/v3/files", post(begin_upload))
            .route("/session/{id}", put(receive_part))
            .with_state(Arc::clone(&cloud));
        let google = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });

        let (data, target) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let folder = Arc::new(DataDir::lock(data.path()).unwrap());
        let limits = FileLimits {
            max_file: 1 << 20,
            max_total: 1 << 20,
        };
        let files = FileStore::open(folder.files(), limits).unwrap();
        let store = Store::open(folder.database()).await.unwrap();
        let config = BackupConfig {
            dir: has_folder.then(|| target.path().to_owned()),
            key: BackupKey::generate(),
            time: "02:00".parse().unwrap(),
            keep_days: 14,
        };
        let backups = Backups::with_google(
            config,
            folder,
            files.clone(),
            CancellationToken::new(),
            GoogleApi::for_tests(&origin).unwrap(),
        );
        let oidc = OidcSettings::open(store.clone(), data.path(), None)
            .await
            .unwrap();
        let code = SetupCode::generate();
        let readable = code.to_readable();
        let copier = Copier::new(store.clone(), files, Arc::clone(&oidc));
        let router = crate::router(
            store,
            code,
            oidc,
            copier,
            backups.status(),
            crate::PushServices::default(),
        );
        let mut setup = Self {
            cloud,
            backups,
            router,
            data,
            target,
            cookie: String::new(),
            google,
        };
        let admin = json!({ "code": readable, "name": "Kim", "password": PASSWORD });
        assert_eq!(setup.call("POST", "/api/setup", admin).await.status, 201);
        setup.cookie = setup.sign_in("Kim").await;
        setup
    }

    /// Wie [`new`](Self::new), schon mit Google verbunden.
    async fn connected() -> Self {
        Self::connected_with(true).await
    }

    /// Verbunden, aber ohne eigenen Ordner für Backups.
    async fn drive_only() -> Self {
        Self::connected_with(false).await
    }

    async fn connected_with(has_folder: bool) -> Self {
        let setup = Self::with(has_folder).await;
        assert_eq!(setup.save_client(SECRET).await.status, 200);
        assert_eq!(setup.connect("ein-code").await.status, 303);
        setup
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Answer {
        self.call_as(&self.cookie, method, path, body).await
    }

    async fn call_as(&self, cookie: &str, method: &str, path: &str, body: Value) -> Answer {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(COOKIE, cookie)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let (parts, body) = self
            .router
            .clone()
            .oneshot(request)
            .await
            .unwrap()
            .into_parts();
        let text = to_bytes(body, usize::MAX).await.unwrap();
        let text = String::from_utf8(text.into()).unwrap();
        // Geheimes darf in keiner Antwort stehen.
        for secret in [SECRET, REFRESH, ACCESS] {
            assert!(!text.contains(secret), "{path}: {text}");
        }
        Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: serde_json::from_str(&text).unwrap_or_default(),
            text,
        }
    }

    async fn sign_in(&self, name: &str) -> String {
        let login = json!({ "name": name, "password": PASSWORD });
        cookie(&self.call("POST", "/api/session", login).await)
    }

    async fn save_client(&self, secret: &str) -> Answer {
        let body = json!({ "id": "ein-client", "secret": secret, "redirect_url": REDIRECT });
        self.call("PUT", "/api/backups/drive/client", body).await
    }

    /// Geht zu Google und kommt mit diesem Code zurück.
    async fn connect(&self, code: &str) -> Answer {
        let (state, attempt) = self.begin().await;
        let path = format!("{CALLBACK_PATH}?state={state}&code={code}");
        self.call_as(&attempt, "GET", &path, Value::Null).await
    }

    async fn begin(&self) -> (String, String) {
        let answer = self
            .call("GET", "/api/backups/drive/connect", Value::Null)
            .await;
        assert_eq!(answer.status, 303, "{}", answer.text);
        let url = Url::parse(answer.headers[LOCATION].to_str().unwrap()).unwrap();
        let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.path(), "/auth");
        assert_eq!(query["redirect_uri"], REDIRECT);
        assert_eq!(query["access_type"], "offline");
        assert!(!url.as_str().contains(SECRET));
        (query["state"].clone(), cookie(&answer))
    }

    async fn view(&self) -> Value {
        let answer = self.call("GET", "/api/backups/drive", Value::Null).await;
        assert_eq!(answer.status, 200);
        answer.body["drive"].clone()
    }

    async fn plan(&self, plan: Plan) -> Answer {
        let plan = serde_json::to_value(plan).unwrap();
        self.call("PUT", "/api/backups/drive/plan", plan).await
    }

    fn drive(&self) -> Arc<Drive> {
        Arc::clone(self.backups.status().drive().unwrap())
    }

    /// Legt auf dem Server ein Backup mit diesem Alter an. Der Inhalt ist hier egal.
    fn add_backup(&self, age: Duration, size: usize) -> (String, Vec<u8>) {
        let name = schedule::file_name(SystemTime::now() - age);
        let content: Vec<u8> = (0..size).map(|index| (index * 7 % 251) as u8).collect();
        fs::write(self.target.path().join(&name), &content).unwrap();
        (name, content)
    }

    async fn upload(&self) {
        self.drive().upload(SystemTime::now(), true).await;
    }

    /// Backups, die noch auf dem Server liegen.
    fn waiting(&self) -> Vec<String> {
        let found = list(&self.data.path().join("backup-outbox")).unwrap_or_default();
        let names = found.into_iter().map(|(time, _)| schedule::file_name(time));
        names.collect()
    }

    /// Als wäre die Pause nach einem Fehler vorbei.
    fn end_pause(&self) {
        self.drive().state().wait_until = None;
    }

    fn google(&self) -> GoogleApi {
        self.drive().google.api.clone()
    }

    fn cloud(&self) -> MutexGuard<'_, Cloud> {
        lock(&self.cloud)
    }

    /// Namen aller Dateien in Drive, die ältesten zuerst.
    fn names(&self) -> Vec<String> {
        let cloud = self.cloud();
        let mut names: Vec<_> = cloud.files.values().map(|file| file.name.clone()).collect();
        names.sort();
        names
    }

    fn content(&self, name: &str) -> Vec<u8> {
        let cloud = self.cloud();
        let file = cloud.files.values().find(|file| file.name == name);
        file.unwrap().content.clone()
    }
}

fn cookie(answer: &Answer) -> String {
    let cookie = answer.headers[SET_COOKIE].to_str().unwrap();
    cookie.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn newest_backup_arrives_unchanged_in_parts() {
    let setup = Setup::connected().await;
    let view = setup.view().await;
    assert_eq!(view["account"], "team@example.com");
    assert_eq!(view["last_upload"], Value::Null);

    setup.add_backup(2 * DAY, 100);
    let (name, content) = setup.add_backup(DAY, 10_000);
    setup.upload().await;
    assert_eq!(setup.names(), [name.as_str()]);
    assert_eq!(setup.content(&name), content);
    assert_eq!(setup.cloud().parts, 3);
    let view = setup.view().await;
    assert_eq!(view["last_upload"]["size"], 10_000);
    assert_eq!(view["newest_backup"]["size"], 10_000);
    assert_eq!(view["failure"], Value::Null);
    assert_eq!(view["progress"], Value::Null);

    // Schon da, also geht nichts noch einmal hoch.
    setup.upload().await;
    assert_eq!(setup.names(), [name]);
    assert_eq!(setup.cloud().parts, 3);
    assert_eq!(setup.cloud().folders.len(), 1);
}

#[tokio::test]
async fn interrupted_uploads_continue_where_they_stopped() {
    let setup = Setup::connected().await;
    let (name, content) = setup.add_backup(DAY, 20_000);
    // Von hinten gelesen.
    setup.cloud().troubles = vec![
        Trouble::LostAnswer,
        Trouble::LostAnswer,
        Trouble::Expired,
        Trouble::HalfPart,
    ];
    setup.upload().await;
    assert_eq!(setup.view().await["failure"], Value::Null);
    assert_eq!(setup.names(), [name.as_str()]);
    assert_eq!(setup.content(&name), content);

    // Die Antwort auf den letzten Teil fehlt, die Datei ist aber fertig.
    let (last, _) = setup.add_backup(Duration::from_secs(60), 10);
    setup.cloud().troubles = vec![Trouble::LostAnswer];
    setup.upload().await;
    assert_eq!(setup.view().await["failure"], Value::Null);
    assert_eq!(setup.names(), [name, last]);
}

#[tokio::test]
async fn upload_that_never_moves_ends_with_a_failure() {
    let setup = Setup::connected().await;
    setup.add_backup(DAY, 10);
    setup.cloud().troubles = vec![Trouble::Expired; 100];
    setup.upload().await;
    assert_ne!(setup.view().await["failure"], Value::Null);
    assert!(setup.names().is_empty());
}

#[tokio::test]
async fn empty_backup_folder_is_a_failure_that_names_the_reason() {
    let setup = Setup::connected().await;
    setup.upload().await;
    let failure = setup.view().await["failure"].clone();
    assert_eq!(failure["reason"], "Auf dem Server gibt es noch kein Backup");
}

#[tokio::test]
async fn damaged_uploads_do_not_stay_and_old_backups_do() {
    let setup = Setup::connected().await;
    let (old, _) = setup.add_backup(2 * DAY, 5_000);
    setup.upload().await;
    let keep_one = Plan {
        keep: 1,
        ..Plan::default()
    };
    assert_eq!(setup.plan(keep_one).await.status, 200);

    let (new, _) = setup.add_backup(DAY, 5_000);
    setup.cloud().troubles = vec![Trouble::Damage];
    setup.upload().await;
    assert_eq!(setup.names(), [old]);
    let reason = setup.view().await["failure"]["reason"].clone();
    assert!(reason.as_str().unwrap().contains("beschädigt"), "{reason}");

    setup.upload().await;
    assert_eq!(setup.names(), [new]);
    assert_eq!(setup.view().await["failure"], Value::Null);
}

#[tokio::test]
async fn only_surplus_backups_disappear_from_drive() {
    let setup = Setup::connected().await;
    let mut names = Vec::new();
    for age in (1..=5).rev() {
        names.push(setup.add_backup(age * DAY, 10).0);
        setup.upload().await;
    }
    assert_eq!(setup.names(), names);
    // Eigene Dateien der Person bleiben immer.
    let folder = setup.cloud().folders[0].clone();
    let photo = StoredFile {
        name: "urlaub.jpg".to_owned(),
        folder,
        content: Vec::new(),
    };
    setup.cloud().files.insert("foto".to_owned(), photo);

    let keep_two = Plan {
        keep: 2,
        ..Plan::default()
    };
    assert_eq!(setup.plan(keep_two).await.status, 200);
    // Auf dem Server ist etwas beschädigt, dann bleibt alles.
    setup.drive().upload(SystemTime::now(), false).await;
    assert_eq!(setup.names().len(), 6);
    setup.upload().await;
    assert_eq!(setup.names(), [&names[3], &names[4], "urlaub.jpg"]);
}

#[tokio::test]
async fn fewer_backups_make_room_in_a_full_drive() {
    let setup = Setup::connected().await;
    for age in (2..=4).rev() {
        setup.add_backup(age * DAY, 10);
        setup.upload().await;
    }
    let keep_one = Plan {
        keep: 1,
        ..Plan::default()
    };
    setup.plan(keep_one).await;
    setup.add_backup(DAY, 10);
    // Schon vor dem Hochladen sind die überzähligen weg.
    setup.cloud().troubles = vec![Trouble::Damage];
    setup.upload().await;
    assert_eq!(setup.names().len(), 1);
}

#[tokio::test]
async fn refusals_by_google_tell_admins_what_to_do() {
    let setup = Setup::connected().await;
    setup.add_backup(DAY, 10);
    for (refusal, expected) in [
        ((403, "storageQuotaExceeded"), "Speicherplatz"),
        ((403, "accessNotConfigured"), "Google Drive API"),
        ((500, "backendError"), "Störung"),
    ] {
        setup.cloud().refusal = Some(refusal);
        setup.upload().await;
        let report = setup.call("GET", "/api/backups", Value::Null).await.body;
        let reason = report["drive_failure"]["reason"].as_str().unwrap();
        assert!(reason.contains(expected), "{reason}");
    }
    setup.cloud().refusal = None;
    setup.cloud().is_revoked = true;
    setup.upload().await;
    let reason = setup.view().await["failure"]["reason"].clone();
    assert!(reason.as_str().unwrap().contains("verbinde neu"));
    assert!(setup.names().is_empty());

    // Nach einem Fehler nicht gleich wieder, außer jemand will es.
    let drive = setup.drive();
    assert!(!drive.wants_upload(SystemTime::now()));
    setup.cloud().is_revoked = false;
    let answer = setup
        .call("POST", "/api/backups/drive/upload", Value::Null)
        .await;
    assert_eq!(answer.status, 200);
    assert!(drive.wants_upload(SystemTime::now()));
    setup.upload().await;
    let report = setup.call("GET", "/api/backups", Value::Null).await.body;
    assert_eq!(report["drive_failure"], Value::Null);
    assert!(!drive.wants_upload(SystemTime::now()));
    assert!(drive.wants_upload(SystemTime::now() + 2 * DAY));
}

#[tokio::test]
async fn deleted_folder_is_created_again() {
    let setup = Setup::connected().await;
    setup.add_backup(DAY, 10);
    setup.upload().await;
    {
        let mut cloud = setup.cloud();
        cloud.folders.clear();
        cloud.files.clear();
    }
    setup.upload().await;
    assert_eq!(setup.names().len(), 1);
    let cloud = setup.cloud();
    assert_eq!(
        cloud.files.values().next().unwrap().folder,
        cloud.folders[0]
    );
}

#[tokio::test]
async fn paused_or_disconnected_servers_upload_nothing() {
    let setup = Setup::connected().await;
    setup.add_backup(DAY, 10);
    let drive = setup.drive();
    let now = SystemTime::now();
    assert!(drive.wants_upload(now));
    let pause = async |paused: bool| {
        let body = json!({ "paused": paused });
        let answer = setup.call("PUT", "/api/backups/drive/paused", body).await;
        assert_eq!(answer.status, 200);
    };
    pause(true).await;
    assert!(!drive.wants_upload(now));
    assert_eq!(setup.view().await["next_upload_at"], Value::Null);
    let ask = setup.call("POST", "/api/backups/drive/upload", Value::Null);
    assert_eq!(ask.await.status, 409);
    // Auch ein schon begonnener Upload hört auf, ohne einen Fehler zu melden.
    setup.upload().await;
    assert!(setup.names().is_empty());
    assert_eq!(setup.view().await["failure"], Value::Null);
    pause(false).await;
    assert!(drive.wants_upload(now));

    let answer = setup
        .call("POST", "/api/backups/drive/disconnect", Value::Null)
        .await;
    assert_eq!(answer.body["drive"]["account"], Value::Null);
    assert_eq!(answer.body["drive"]["client"]["id"], "ein-client");
    assert!(!drive.wants_upload(now));
    setup.upload().await;
    assert!(setup.names().is_empty());
    while setup.cloud().revoked.is_empty() {
        tokio::task::yield_now().await;
    }
    assert_eq!(setup.cloud().revoked, [format!("token={REFRESH}")]);
}

#[tokio::test]
async fn a_restored_server_leaves_the_access_of_the_others_alone() {
    let other = json!({ "id": "anderer", "secret": "x", "redirect_url": REDIRECT });
    for (method, path, body) in [
        ("POST", "/api/backups/drive/disconnect", Value::Null),
        ("PUT", "/api/backups/drive/client", other),
    ] {
        let setup = Setup::connected().await;
        let restore = || {
            let drive = setup.drive();
            let mut state = drive.state();
            state.saved.is_paused = true;
            state.saved.is_restored = true;
        };
        restore();
        assert_eq!(setup.view().await["is_restored"], true);
        let answer = setup.call(method, path, body.clone()).await;
        assert_eq!(answer.body["drive"]["account"], Value::Null);
        assert_eq!(answer.body["drive"]["is_restored"], false);

        // Neu verbunden oder fortgesetzt gehört der Zugang wieder diesem Server.
        setup.save_client(SECRET).await;
        setup.connect("ein-code").await;
        assert_eq!(setup.view().await["is_restored"], false);
        restore();
        let resume = json!({ "paused": false });
        setup.call("PUT", "/api/backups/drive/paused", resume).await;
        assert_eq!(setup.view().await["is_restored"], false);
        setup.call(method, path, body).await;
        while setup.cloud().revoked.is_empty() {
            tokio::task::yield_now().await;
        }
        // Der erste Widerruf wäre längst vor dem zweiten angekommen.
        assert_eq!(setup.cloud().revoked.len(), 1);
    }
}

#[tokio::test]
async fn settings_survive_a_restart_but_a_restored_backup_pauses() {
    let setup = Setup::connected().await;
    let plan = Plan {
        time: "23:15".to_owned(),
        weekdays: [1, 5].into(),
        keep: 3,
        ..Plan::default()
    };
    assert_eq!(setup.plan(plan.clone()).await.status, 200);
    let file = saved::path(setup.data.path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let open = |folder: &Path| {
        let (backup, target) = (setup.drive().backup.clone(), setup.target.path().to_owned());
        Drive::open(folder, backup, target, GoogleApi::default())
    };
    let restarted = open(setup.data.path());
    assert_eq!(restarted.state().saved.plan, plan);
    assert!(restarted.wants_upload(SystemTime::now()));

    let backup = setup.backups.run(SystemTime::now()).await.unwrap();
    let other = TempDir::new().unwrap();
    let data = DataDir::lock(other.path()).unwrap();
    let key = setup.drive().backup.key.clone();
    crate::backup::restore(&data, &backup.path, &key, SystemTime::now())
        .await
        .unwrap();
    assert!(is_paused(other.path()));
    let restored = open(other.path());
    assert!(restored.state().saved.is_restored);
    assert!(!setup.drive().state().saved.is_restored);
    assert!(restored.state().saved.connection.is_some());
    assert!(!restored.wants_upload(SystemTime::now()));
    assert!(!is_paused(setup.data.path()));

    // Eine kaputte Datei hält den Server nicht auf.
    fs::write(&file, "{").unwrap();
    assert!(!open(setup.data.path()).wants_upload(SystemTime::now()));
}

#[tokio::test]
async fn upload_waits_for_the_backup_of_the_night() {
    let setup = Setup::connected().await;
    let now = SystemTime::now();
    // Noch gar keins oder nur ein altes: Gleich entsteht ein neues.
    assert!(!setup.backups.newest_is_settled(now).await);
    setup.add_backup(3 * DAY, 10);
    assert!(!setup.backups.newest_is_settled(now).await);
    setup.backups.run(now).await.unwrap();
    assert!(setup.backups.newest_is_settled(now).await);
}

#[tokio::test]
async fn connecting_needs_the_browser_of_the_admin_who_began() {
    let setup = Setup::new().await;
    let connect = "/api/backups/drive/connect";
    assert_eq!(setup.call("GET", connect, Value::Null).await.status, 409);
    setup.save_client(SECRET).await;

    let (state, attempt) = setup.begin().await;
    let path = format!("{CALLBACK_PATH}?state={state}&code=ein-code");
    let is_connected = async || setup.view().await["account"] != Value::Null;
    // Ein anderer Browser, ein fremder `state` und ein zweites Mal.
    let foreign = "__Host-ep_login=0123";
    assert_eq!(
        setup.call_as("", "GET", &path, Value::Null).await.status,
        409
    );
    assert_eq!(
        setup
            .call_as(foreign, "GET", &path, Value::Null)
            .await
            .status,
        409
    );
    let wrong = format!("{CALLBACK_PATH}?state=falsch&code=ein-code");
    assert_eq!(
        setup
            .call_as(&attempt, "GET", &wrong, Value::Null)
            .await
            .status,
        409
    );
    assert!(!is_connected().await);
    let answer = setup.call_as(&attempt, "GET", &path, Value::Null).await;
    assert_eq!(answer.status, 303);
    assert_eq!(answer.headers[LOCATION], "/#/backups");
    assert!(is_connected().await);
    assert_eq!(
        setup
            .call_as(&attempt, "GET", &path, Value::Null)
            .await
            .status,
        409
    );
}

#[tokio::test]
async fn failed_connections_explain_themselves_and_change_nothing() {
    let setup = Setup::new().await;
    setup.save_client("falsch").await;
    let answer = setup.connect("ein-code").await;
    assert_eq!(answer.status, 422);
    assert!(answer.text.contains("Client-Secret"), "{}", answer.text);

    setup.save_client(SECRET).await;
    let answer = setup.connect("falscher-code").await;
    assert!(answer.text.contains("noch einmal"), "{}", answer.text);
    // Ohne das Häkchen bei Google fehlt der Zugriff auf Drive.
    setup.cloud().scope = Some("openid");
    let answer = setup.connect("ein-code").await;
    assert!(answer.text.contains("Häkchen"), "{}", answer.text);
    setup.cloud().scope = None;
    setup.cloud().refusal = Some((403, "accessNotConfigured"));
    let answer = setup.connect("ein-code").await;
    assert!(answer.text.contains("Google Drive API"), "{}", answer.text);

    let (state, attempt) = setup.begin().await;
    let path = format!("{CALLBACK_PATH}?state={state}&error=access_denied");
    let answer = setup.call_as(&attempt, "GET", &path, Value::Null).await;
    assert!(answer.text.contains("nicht erlaubt"), "{}", answer.text);
    assert_eq!(setup.view().await["account"], Value::Null);
}

#[tokio::test]
async fn token_is_only_used_with_the_client_it_belongs_to() {
    let setup = Setup::connected().await;
    // Ein neues Secret für denselben Client, danach ohne Angabe.
    for body in [
        json!({ "id": "ein-client", "secret": SECRET, "redirect_url": REDIRECT }),
        json!({ "id": "ein-client", "redirect_url": REDIRECT }),
    ] {
        let answer = setup.call("PUT", "/api/backups/drive/client", body).await;
        assert_eq!(answer.body["drive"]["account"], "team@example.com");
    }
    for (body, status) in [
        (json!({ "id": "anderer", "redirect_url": REDIRECT }), 422),
        (
            json!({ "id": " ", "secret": "x", "redirect_url": REDIRECT }),
            422,
        ),
        (
            json!({ "id": "x", "secret": "x", "redirect_url": "http://planner.example.com/api/backups/drive/callback" }),
            422,
        ),
        (
            json!({ "id": "x", "secret": "x", "redirect_url": "https://planner.example.com/" }),
            422,
        ),
    ] {
        let answer = setup.call("PUT", "/api/backups/drive/client", body).await;
        assert_eq!(answer.status, status);
    }
    assert_eq!(setup.view().await["account"], "team@example.com");
    let other = json!({ "id": "anderer", "secret": "x", "redirect_url": REDIRECT });
    let answer = setup.call("PUT", "/api/backups/drive/client", other).await;
    assert_eq!(answer.body["drive"]["account"], Value::Null);
}

#[tokio::test]
async fn unusable_plans_are_refused_with_a_reason() {
    let setup = Setup::connected().await;
    let before = setup.view().await["plan"].clone();
    let bad = Plan {
        keep: 0,
        ..Plan::default()
    };
    let answer = setup.plan(bad).await;
    assert_eq!(answer.status, 422);
    assert!(answer.text.contains("365"));
    assert_eq!(setup.view().await["plan"], before);
}

#[tokio::test]
async fn only_admins_see_and_change_the_connection() {
    let setup = Setup::connected().await;
    let alex = json!({ "name": "Alex", "password": PASSWORD });
    assert_eq!(setup.call("POST", "/api/accounts", alex).await.status, 201);
    let alex = setup.sign_in("Alex").await;
    for (method, path, body) in [
        ("GET", "", Value::Null),
        (
            "PUT",
            "/client",
            json!({ "id": "x", "secret": "x", "redirect_url": REDIRECT }),
        ),
        ("GET", "/connect", Value::Null),
        ("PUT", "/plan", json!(Plan::default())),
        ("PUT", "/paused", json!({ "paused": true })),
        ("POST", "/upload", Value::Null),
        ("POST", "/disconnect", Value::Null),
    ] {
        let path = format!("/api/backups/drive{path}");
        for (cookie, status) in [("", 401), (alex.as_str(), 403)] {
            let answer = setup.call_as(cookie, method, &path, body.clone()).await;
            assert_eq!(answer.status, status, "{path}");
        }
    }
    let view = setup.view().await;
    assert_eq!(view["account"], "team@example.com");
    assert_eq!(view["is_paused"], false);
}

#[tokio::test]
async fn without_a_folder_backups_only_stay_in_drive() {
    let setup = Setup::drive_only().await;
    let now = SystemTime::now();
    setup.backups.back_up_to_drive(now).await;
    assert_eq!(setup.names(), [schedule::file_name(now)]);
    assert!(setup.waiting().is_empty());
    assert_eq!(fs::read_dir(setup.target.path()).unwrap().count(), 0);
    let view = setup.view().await;
    assert_eq!(view["is_only_copy"], true);
    assert_eq!(view["is_creating"], false);
    assert_eq!(view["next_backup_at"], Value::Null);
    assert_eq!(view["failure"], Value::Null);

    // Erst zur nächsten geplanten Zeit entsteht wieder eines.
    setup.backups.back_up_to_drive(now).await;
    assert_eq!(setup.names().len(), 1);
    setup.backups.back_up_to_drive(now + DAY).await;
    assert_eq!(setup.names().len(), 2);
    assert!(setup.waiting().is_empty());
}

#[tokio::test]
async fn a_backup_waits_on_the_server_until_drive_has_it() {
    let setup = Setup::drive_only().await;
    let now = SystemTime::now();
    let name = schedule::file_name(now);
    setup.cloud().refusal = Some((403, "storageQuotaExceeded"));
    setup.backups.back_up_to_drive(now).await;
    assert_eq!(setup.waiting(), [name.as_str()]);
    let reason = setup.view().await["failure"]["reason"].to_string();
    assert!(reason.contains("Speicherplatz"), "{reason}");

    setup.cloud().refusal = None;
    // Die Pause läuft noch.
    setup.backups.back_up_to_drive(now).await;
    assert!(setup.names().is_empty());
    let path = setup.data.path().join("backup-outbox").join(&name);
    let content = fs::read(&path).unwrap();
    setup.end_pause();
    setup.backups.back_up_to_drive(now).await;
    // Genau das von vorhin, kein neues.
    assert_eq!(setup.names(), [name.as_str()]);
    assert_eq!(setup.content(&name), content);
    assert!(setup.waiting().is_empty());

    // Ist schon das nächste fällig, zählt das alte nicht mehr.
    setup.cloud().refusal = Some((403, "storageQuotaExceeded"));
    setup.backups.back_up_to_drive(now + DAY).await;
    setup.cloud().refusal = None;
    setup.end_pause();
    setup.backups.back_up_to_drive(now + 2 * DAY).await;
    let newest = schedule::file_name(now + 2 * DAY);
    assert_eq!(setup.names(), [name, newest]);
    assert!(setup.waiting().is_empty());
}

#[tokio::test]
async fn backup_from_before_an_update_goes_up_without_waiting() {
    let setup = Setup::drive_only().await;
    let now = SystemTime::now();
    setup.backups.back_up_to_drive(now).await;
    // So entsteht es vor einem Update, bevor der Server läuft.
    let later = now + Duration::from_secs(1);
    setup.backups.run(later).await.unwrap();
    assert_eq!(setup.waiting().len(), 1);
    setup.backups.back_up_to_drive(later).await;
    assert_eq!(setup.names().len(), 2);
    assert!(setup.waiting().is_empty());
}

#[tokio::test]
async fn without_a_connection_no_backup_is_made_and_admins_are_told() {
    let setup = Setup::with(false).await;
    setup.backups.back_up_to_drive(SystemTime::now()).await;
    assert!(setup.waiting().is_empty());
    let report = setup.call("GET", "/api/backups", Value::Null).await.body;
    assert_eq!(report["is_configured"], false);

    let setup = Setup::drive_only().await;
    let paused = json!({ "paused": true });
    setup.call("PUT", "/api/backups/drive/paused", paused).await;
    setup.backups.back_up_to_drive(SystemTime::now()).await;
    assert!(setup.names().is_empty() && setup.waiting().is_empty());
}

#[tokio::test]
async fn failed_backups_are_shown_and_tried_again_later() {
    let setup = Setup::drive_only().await;
    let now = SystemTime::now();
    // An dieser Stelle braucht das Backup einen Ordner.
    let outbox = setup.data.path().join("backup-outbox");
    fs::write(&outbox, "").unwrap();
    setup.backups.back_up_to_drive(now).await;
    let view = setup.view().await;
    assert!(view["failure"].is_object());
    assert_eq!(view["is_creating"], false);
    assert_eq!(setup.drive().next_step(None, now), None);

    fs::remove_file(&outbox).unwrap();
    setup.end_pause();
    setup.backups.back_up_to_drive(now).await;
    assert_eq!(setup.names().len(), 1);
    assert_eq!(setup.view().await["failure"], Value::Null);
}

#[tokio::test]
async fn overdue_depends_on_the_plan_when_drive_has_the_only_copy() {
    let setup = Setup::drive_only().await;
    let drive = setup.drive();
    // Der 21.12.2026 ist ein Montag. In Berlin ist es eine Stunde später als in UTC.
    let at = |text| humantime::parse_rfc3339(text).unwrap();
    let start = at("2026-12-01T00:00:00Z");
    let is_overdue = |now| drive.only_copy(at(now), start).unwrap().is_overdue;
    assert!(!is_overdue("2026-12-21T12:00:00Z"));

    let monday = at("2026-12-21T03:00:00Z");
    {
        let mut state = drive.state();
        state.saved.plan.weekdays = [1].into();
        state.saved.last_upload = Some(LastUpload {
            at: monday.duration_since(UNIX_EPOCH).unwrap().as_secs(),
            name: String::new(),
            size: 1,
        });
    }
    assert!(!is_overdue("2026-12-21T03:00:00Z"));
    assert!(!is_overdue("2026-12-27T12:00:00Z"));
    assert!(!is_overdue("2026-12-30T02:59:59Z"));
    assert!(is_overdue("2026-12-30T03:00:01Z"));

    // Nach dem Einspielen angehalten und vergessen.
    {
        let mut state = drive.state();
        state.saved.last_upload = None;
        state.saved.is_paused = true;
    }
    assert!(is_overdue("2026-12-21T12:00:00Z"));
}

#[tokio::test]
async fn an_empty_server_restores_directly_from_drive() {
    let old = Setup::drive_only().await;
    let now = SystemTime::now();
    old.backups.back_up_to_drive(now).await;
    let name = schedule::file_name(now);
    let key = old.drive().backup.key.clone();

    // Der neue Server kennt nur den Zugang, nicht den Ordner in Drive.
    let new = TempDir::new().unwrap();
    let data = DataDir::lock(new.path()).unwrap();
    assert_eq!(list_remote(new.path(), old.google()).await.unwrap(), None);
    let result = download(&data, &name, old.google()).await;
    assert!(matches!(result, Err(DriveError::NotConnected)));
    let mut saved = old.drive().state().saved.clone();
    saved.folder = None;
    saved.last_upload = None;
    saved.connection.as_mut().unwrap().account = "neu@example.com".to_owned();
    saved::save(&saved::path(new.path()), &saved).unwrap();
    // Eine fremde Datei zählt nicht.
    let foreign = StoredFile {
        name: "urlaub.jpg".to_owned(),
        ..StoredFile::default()
    };
    old.cloud().files.insert("fremd".to_owned(), foreign);

    let found = list_remote(new.path(), old.google())
        .await
        .unwrap()
        .unwrap();
    let names: Vec<_> = found.iter().map(|backup| backup.name.as_str()).collect();
    assert_eq!(names, [name.as_str()]);
    let result = download(
        &data,
        "event-planner-2020-01-01T00-00-00Z.tar.age",
        old.google(),
    )
    .await;
    assert!(matches!(result, Err(DriveError::UnknownBackup)));

    old.cloud().troubles = vec![Trouble::Damage];
    let result = download(&data, &name, old.google()).await;
    assert!(matches!(result, Err(DriveError::Damaged)));

    old.cloud().troubles = vec![Trouble::LostAnswer, Trouble::Expired];
    let download = download(&data, &name, old.google()).await.unwrap();
    assert_eq!(fs::read(&download.path).unwrap(), old.content(&name));
    crate::backup::restore(&data, &download.path, &key, now)
        .await
        .unwrap();
    download.keep_connection(new.path()).unwrap();
    let restored = saved::load(&saved::path(new.path())).unwrap().unwrap();
    assert!(restored.is_paused && restored.is_restored);
    assert_eq!(restored.connection.unwrap().account, "neu@example.com");
    assert!(data.database().exists());
}
