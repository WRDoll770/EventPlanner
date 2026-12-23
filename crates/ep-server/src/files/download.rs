//! Herunterladen der geltenden Fassung einer Datei und der Anhänge im Chat, auch
//! in Teilen.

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
    ByteRange, ContentPurpose, FileContent, FileName, FileNode, Id, NodeKind, Preview,
    SharingDenied,
};
use ep_store::{ContentHash, FileStoreError, StoredFile};
use futures_util::StreamExt;
use serde::Deserialize;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
};
use tokio_util::io::ReaderStream;
use tracing::warn;

use super::blocking;
use crate::{
    attachment,
    auth::{SignedIn, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

/// So viel liest der Server auf einmal in den Arbeitsspeicher.
const PIECE: usize = 64 * 1024;

pub fn endpoints() -> [Endpoint; 2] {
    [
        Endpoint::new(Method::GET, "/api/files/content", download),
        Endpoint::new(Method::GET, "/api/chat/content", download_attachment),
    ]
}

/// Prüft den Zugriff bei jeder Anfrage neu, also auch vor dem Fortsetzen.
async fn download(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<ContentQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::BadQuery)?;
    let ContentQuery {
        project,
        entry,
        show,
    } = query;
    let mut files = state.store.project_files(project).await?;
    // Vor dem Blick in den Inhalt.
    let is_visible = files.tree.check_person(person, entry);
    is_visible.map_err(|_| ApiError::UnknownFile)?;
    let node = files.nodes.remove(&entry).ok_or(ApiError::UnknownFile)?;
    let can_be_shown = show && can_be_shown(&state, &node).await?;
    files
        .tree
        .check_content(person, entry, purpose(show), can_be_shown)
        .map_err(explain)?;
    send(&state, node, &headers).await
}

const fn purpose(show: bool) -> ContentPurpose {
    if show {
        ContentPurpose::Show
    } else {
        ContentPurpose::Save
    }
}

/// Zeigt die App diese Datei selbst? Dafür zählen Endung und Inhalt.
async fn can_be_shown(state: &AppState, node: &FileNode) -> Result<bool, ApiError> {
    let NodeKind::File(Some(content)) = node.kind else {
        return Ok(false);
    };
    let name = FileName::new(&node.name).ok();
    let Some(preview) = name.and_then(|name| Preview::of(&name)) else {
        return Ok(false);
    };
    let stored = find(state, content).await?;
    let start = blocking(move || {
        let mut start = Vec::with_capacity(Preview::START);
        let file = stored.open()?;
        Read::take(file, Preview::START as u64).read_to_end(&mut start)?;
        Ok(start)
    })
    .await?;
    Ok(preview.fits(&start))
}

/// Schickt den Inhalt einer Datei. Den Zugriff prüft der Aufrufer.
pub async fn send(
    state: &AppState,
    node: FileNode,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let content = match node.kind {
        NodeKind::File(content) => content.ok_or(ApiError::ContentLost)?,
        NodeKind::Folder => return Err(ApiError::IsFolder),
    };
    send_content(state, content, &node.name, headers).await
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
struct ContentQuery {
    #[serde(deserialize_with = "read_id")]
    project: Id,
    #[serde(deserialize_with = "read_id")]
    entry: Id,
    /// Will die App die Datei nur anzeigen?
    #[serde(default)]
    show: bool,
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
    let attachment = message.attachments.get(query.attachment);
    let attachment = attachment.ok_or(ApiError::UnknownFile)?;
    message
        .check_attachment(person, attachment, purpose(query.show))
        .map_err(explain)?;
    send_content(
        &state,
        attachment.content,
        attachment.name.as_str(),
        &headers,
    )
    .await
}

async fn send_content(
    state: &AppState,
    content: FileContent,
    name: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let stored = find(state, content).await?;
    respond(stored, content, name, headers).await
}

async fn find(state: &AppState, content: FileContent) -> Result<StoredFile, ApiError> {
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
    name: &str,
    request: &HeaderMap,
) -> Result<Response, ApiError> {
    let size = stored.size();
    let etag = format!("\"{}\"", ContentHash::from_bytes(content.hash));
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
        return Ok(response);
    };

    let length = range.end() - range.start();
    let mut headers = attachment::headers(name);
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

    let (stored, file) = blocking(move || {
        let file = stored.open()?;
        Ok((stored, file))
    })
    .await?;
    let mut file = File::from_std(file);
    file.seek(SeekFrom::Start(range.start()))
        .await
        .map_err(FileStoreError::from)?;
    let pieces = ReaderStream::with_capacity(file.take(length), PIECE).map(move |piece| {
        // Bis zum letzten Stück darf das Aufräumen den Inhalt nicht entfernen.
        let _ = &stored;
        piece
    });
    Ok((status, headers, Body::from_stream(pieces)).into_response())
}

fn ascii(text: &str) -> HeaderValue {
    HeaderValue::try_from(text).expect("besteht nur aus ASCII-Zeichen")
}
