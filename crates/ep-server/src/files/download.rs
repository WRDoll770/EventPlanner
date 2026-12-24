//! Herunterladen einer Datei, der Anhänge im Chat und der 3D-Modelle, auch in Teilen.
//! Ohne weitere Angabe ist es bei einer Datei die geltende Fassung.

use std::io::Read;

use axum::{
    body::Body,
    extract::{Query, State, rejection::QueryRejection},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, RANGE},
    },
    response::{IntoResponse, Response},
};
use ep_core::{
    ByteRange, ContentPurpose, FileContent, FileName, Id, NodeKind, Object, ObjectRef, Permission,
    Person, Preview, SharingDenied,
};
use ep_share_relay::attachment;
use ep_store::{ContentHash, FileStoreError, StoredFile};
use futures_util::StreamExt;
use jiff::tz::TimeZone;
use serde::Deserialize;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
};
use tokio_util::io::ReaderStream;
use tracing::warn;

use super::{blocking, version_name};
use crate::{
    auth::{SignedIn, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

/// So viel liest der Server auf einmal in den Arbeitsspeicher.
const PIECE: usize = 64 * 1024;

pub fn endpoints() -> [Endpoint; 3] {
    [
        Endpoint::new(Method::GET, "/api/files/content", download),
        Endpoint::new(Method::GET, "/api/chat/content", download_attachment),
        Endpoint::new(Method::GET, "/api/models/content", download_model),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadQuery {
    #[serde(deserialize_with = "read_id")]
    project: Id,
    #[serde(deserialize_with = "read_id")]
    entry: Id,
    /// Kennung der Änderung, aus der die gewünschte Fassung stammt.
    version: Option<String>,
    /// Zeitzone für den Zeitpunkt im Dateinamen, zum Beispiel `Europe/Berlin`.
    zone: Option<String>,
    /// Will die App die Datei nur anzeigen?
    #[serde(default)]
    show: bool,
}

/// Prüft den Zugriff bei jeder Anfrage neu, also auch vor dem Fortsetzen.
async fn download(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<DownloadQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(DownloadQuery {
        project,
        entry,
        version,
        zone,
        show,
    }) = query.map_err(|_| ApiError::BadQuery)?;
    let person = state.store.person_within(person, project).await?;
    if let Some(version) = version {
        let version = version.parse().map_err(|_| ApiError::BadQuery)?;
        let zone = match zone {
            Some(name) => version_name::time_zone(&name).ok_or(ApiError::BadQuery)?,
            None => TimeZone::UTC,
        };
        let file = ObjectRef {
            project,
            object: entry,
        };
        let (content, answer) =
            find_version(&state, person, file, version, &zone, purpose(show)).await?;
        return send_content(&state, content, answer, &headers).await;
    }
    let mut files = state.store.project_files(project).await?;
    // Vor dem Blick in den Inhalt.
    let is_visible = files.tree.check_person(person, entry);
    is_visible.map_err(|_| ApiError::UnknownFile)?;
    let node = files.nodes.remove(&entry).ok_or(ApiError::UnknownFile)?;
    let can_be_shown = match node.kind {
        NodeKind::File(Some(content)) if show => can_be_shown(&state, &node.name, content).await?,
        _ => false,
    };
    files
        .tree
        .check_content(person, entry, purpose(show), can_be_shown)
        .map_err(explain)?;
    let answer = answer(&node.name, show && can_be_shown);
    send(&state, node.kind, answer, &headers).await
}

/// Mit `show` darf der Browser den Inhalt selbst zeigen, sonst speichert er ihn.
fn answer(name: &str, show: bool) -> HeaderMap {
    if show {
        attachment::headers_to_show(name)
    } else {
        attachment::headers(name)
    }
}

const fn purpose(show: bool) -> ContentPurpose {
    if show {
        ContentPurpose::Show
    } else {
        ContentPurpose::Save
    }
}

/// Zeigt die App diese Datei selbst? Dafür zählen Endung und Inhalt.
async fn can_be_shown(
    state: &AppState,
    name: &str,
    content: FileContent,
) -> Result<bool, ApiError> {
    let name = FileName::new(name).ok();
    let Some(preview) = name.and_then(|name| Preview::of(&name)) else {
        return Ok(false);
    };
    let stored = find(state, content).await?;
    blocking(move || starts_like(&stored, preview)).await
}

/// Passt der Anfang des Inhalts zur Art der Datei?
pub fn starts_like(stored: &StoredFile, preview: Preview) -> Result<bool, FileStoreError> {
    let mut start = Vec::with_capacity(Preview::START);
    let file = stored.open()?;
    Read::take(file, Preview::START as u64).read_to_end(&mut start)?;
    Ok(preview.fits(&start))
}

/// Sucht eine einzelne Fassung, auch von einer gelöschten Datei. Dazu kommt der
/// Name, unter dem der Browser sie speichert.
async fn find_version(
    state: &AppState,
    person: Person,
    file: ObjectRef,
    version: Id,
    zone: &TimeZone,
    purpose: ContentPurpose,
) -> Result<(FileContent, HeaderMap), ApiError> {
    let found = state
        .store
        .file_versions(file.project, file.object)
        .await?
        .ok_or(ApiError::UnknownFile)?;
    let check = |purpose, can_be_shown| {
        let checked = (found.files).check_versions(person, file.object, purpose, can_be_shown);
        checked.map_err(explain)
    };
    // Vor dem Blick in den Inhalt.
    check(ContentPurpose::Show, true)?;
    let version = found
        .versions
        .into_iter()
        .find(|known| known.change == version)
        .ok_or(ApiError::UnknownFile)?;
    let can_be_shown = purpose == ContentPurpose::Show
        && can_be_shown(state, &found.name, version.content).await?;
    check(purpose, can_be_shown)?;
    let accounts = state.store.account_names().await?;
    let author = accounts
        .iter()
        .find(|account| account.id == version.author)
        .map(|account| account.name.as_str());
    let name = version_name::version_name(&found.name, author, version.timestamp.time(), zone);
    Ok((version.content, answer(&name, can_be_shown)))
}

/// Schickt den Inhalt einer Datei mit den Kopfzeilen `answer`. Den Zugriff prüft der
/// Aufrufer.
pub async fn send(
    state: &AppState,
    kind: NodeKind,
    answer: HeaderMap,
    request: &HeaderMap,
) -> Result<Response, ApiError> {
    let content = match kind {
        NodeKind::File(content) => content.ok_or(ApiError::ContentLost)?,
        NodeKind::Folder => return Err(ApiError::IsFolder),
    };
    send_content(state, content, answer, request).await
}

/// Was jemand nicht sehen darf, gibt es für diese Person nicht.
fn explain(denied: SharingDenied) -> ApiError {
    match denied {
        SharingDenied::NotVisible(_) => ApiError::UnknownFile,
        SharingDenied::Denied(denied) => denied.into(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentQuery {
    #[serde(deserialize_with = "read_id")]
    message: Id,
    /// Der wievielte Anhang der Nachricht, ab 0.
    attachment: usize,
    /// Will die App den Anhang nur anzeigen?
    #[serde(default)]
    show: bool,
}

/// Einen Anhang bekommt, wer die Nachricht lesen darf, solange sie nicht gelöscht
/// ist, siehe [`ep_core::ChatMessage::check_attachment`].
async fn download_attachment(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<AttachmentQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::BadQuery)?;
    let message = state.store.chat_message(query.message).await?;
    let message = message.ok_or(ApiError::UnknownFile)?;
    let person = match message.project() {
        Some(project) => state.store.person_within(person, project).await?,
        None => person,
    };
    let found = message.attachments.get(query.attachment);
    let found = found.ok_or(ApiError::UnknownFile)?;
    let check = |purpose, can_be_shown| {
        let checked = message.check_attachment(person, purpose, can_be_shown);
        checked.map_err(explain)
    };
    // Vor dem Blick in den Inhalt.
    check(ContentPurpose::Show, true)?;
    let name = found.name.as_str();
    let can_be_shown = query.show && can_be_shown(&state, name, found.content).await?;
    check(purpose(query.show), can_be_shown)?;
    let answer = answer(name, can_be_shown);
    send_content(&state, found.content, answer, &headers).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelQuery {
    #[serde(deserialize_with = "read_id")]
    project: Id,
    /// Prüfsumme des Modells, wie sie im Verlauf steht. So bekommt jeder genau das
    /// Modell, das seine Seite gerade zeigt, auch wenn es schon ein neueres gibt.
    hash: String,
}

/// Das 3D-Modell bekommt, wer das Projekt lesen darf. Allen anderen verrät die Antwort
/// auch nicht, ob es das Modell gibt.
async fn download_model(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<ModelQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(ModelQuery { project, hash }) = query.map_err(|_| ApiError::BadQuery)?;
    let hash = hash.parse().map_err(|_| ApiError::BadQuery)?;
    let person = state.store.person_within(person, project).await?;
    person.check(Permission::ReadProjects, Object::Project(project))?;
    let model = state.store.project_model(project, hash).await?;
    let model = model.ok_or(ApiError::UnknownFile)?;
    let answer = attachment::headers(model.name.as_str());
    send_content(&state, model.content, answer, &headers).await
}

pub async fn send_content(
    state: &AppState,
    content: FileContent,
    answer: HeaderMap,
    request: &HeaderMap,
) -> Result<Response, ApiError> {
    let stored = find(state, content).await?;
    respond(stored, content, answer, request).await
}

pub async fn find(state: &AppState, content: FileContent) -> Result<StoredFile, ApiError> {
    let hash = ContentHash::from_bytes(content.hash);
    let store = state.copier.files.clone();
    let stored = blocking(move || store.find(hash)).await?;
    stored.ok_or_else(|| {
        warn!(%hash, "Der Inhalt einer Datei fehlt in der Ablage");
        ApiError::ContentLost
    })
}

async fn respond(
    stored: StoredFile,
    content: FileContent,
    headers: HeaderMap,
    request: &HeaderMap,
) -> Result<Response, ApiError> {
    let name = ContentHash::from_bytes(content.hash).to_string();
    let (status, headers, range) = match with_range(request, stored.size(), &name, headers) {
        Ok(found) => found,
        Err(refusal) => return Ok(*refusal),
    };
    let (stored, file) = blocking(move || {
        let file = stored.open()?;
        Ok((stored, file))
    })
    .await?;
    let mut file = File::from_std(file);
    file.seek(SeekFrom::Start(range.start()))
        .await
        .map_err(FileStoreError::from)?;
    let length = range.end() - range.start();
    let pieces = ReaderStream::with_capacity(file.take(length), PIECE).map(move |piece| {
        // Bis zum letzten Stück darf das Aufräumen den Inhalt nicht entfernen.
        let _ = &stored;
        piece
    });
    Ok((status, headers, Body::from_stream(pieces)).into_response())
}

/// Welchen Teil die Anfrage haben will, mit den Kopfzeilen dazu. Sonst die fertige
/// Ablehnung. `name` steht für genau diesen Inhalt.
pub fn with_range(
    request: &HeaderMap,
    size: u64,
    name: &str,
    mut headers: HeaderMap,
) -> Result<(StatusCode, HeaderMap, ByteRange), Box<Response>> {
    let etag = format!("\"{name}\"");
    // Gibt es inzwischen eine neue Fassung, beginnt der Download von vorn. Sonst
    // mischten sich zwei Fassungen.
    let is_same = request
        .get(IF_RANGE)
        .is_none_or(|tag| tag.as_bytes() == etag.as_bytes());
    let range = request
        .get(RANGE)
        .filter(|_| is_same)
        .and_then(|value| value.to_str().ok());
    let Ok(range) = ByteRange::from_header(range, size) else {
        let mut response = ApiError::RangeNotSatisfiable.into_response();
        let whole = ascii(&format!("bytes */{size}"));
        response.headers_mut().insert(CONTENT_RANGE, whole);
        return Err(response.into());
    };

    let length = range.end() - range.start();
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(ETAG, ascii(&etag));
    // Fehlt am Ende etwas, erkennt der Browser daran den Abbruch.
    headers.insert(CONTENT_LENGTH, length.into());
    let status = if range.is_partial() {
        let text = format!("bytes {}-{}/{size}", range.start(), range.end() - 1);
        headers.insert(CONTENT_RANGE, ascii(&text));
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    Ok((status, headers, range))
}

fn ascii(text: &str) -> HeaderValue {
    HeaderValue::try_from(text).expect("besteht nur aus ASCII-Zeichen")
}
