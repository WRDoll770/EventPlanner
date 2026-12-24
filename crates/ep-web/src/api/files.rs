//! Inhalte von Dateien hoch- und herunterladen. Den Ablauf beschreibt
//! `docs/server.md`.

use ep_core::{FileContent, GdtfFile, Id, ObjectRef};
use ep_web_store::{StoreError, app, is_desktop_app};
use js_sys::{ArrayBuffer, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::browser::time_zone;

use super::{ApiError, accept, ask, fetch, fetch_range, field, read_answer, read_json};
use crate::servers;

const UPLOAD: &str = "api/files/upload";
/// So lange darf ein einzelner Teil oder ein Anhang brauchen, auch bei schlechtem
/// Netz.
const TRANSFER_TIMEOUT_MILLIS: u32 = 120_000;
const CONFLICT: u16 = 409;

/// Was beim Hochladen als Nächstes zu tun ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Den nächsten Teil ab diesem Byte senden.
    Receiving {
        received: u64,
        max_part: u64,
    },
    /// Alles ist da, der Server prüft noch.
    Checking,
    Complete,
    /// Der Server hat einen anderen Stand. Kurz warten und neu fragen.
    AskAgain,
}

/// Fragt, wo es mit diesem Inhalt weitergeht.
pub async fn begin_upload(content: FileContent) -> Result<Progress, ApiError> {
    let (hash, size) = parts(content);
    let body = [("hash", hash.into()), ("size", (size as f64).into())];
    let server = servers::current();
    next_step(ask(server.as_deref(), "POST", UPLOAD, &body).await?)
}

/// Schickt den Teil ab dem Byte `offset`.
pub async fn send_part(
    content: FileContent,
    offset: u64,
    part: &[u8],
) -> Result<Progress, ApiError> {
    let (hash, size) = parts(content);
    let checksum = blake3::hash(part).to_hex();
    let path = format!("{UPLOAD}?hash={hash}&size={size}&offset={offset}&checksum={checksum}");
    let part = Uint8Array::from(part);
    let unreachable = |_: JsValue| ApiError::Unreachable;
    let answer = if is_desktop_app() {
        read_answer(app::send_bytes(&path, &part).await)?
    } else {
        let server = servers::current();
        let body = Some(("application/octet-stream", part.into()));
        let response = fetch(
            server.as_deref(),
            "PUT",
            &path,
            body,
            TRANSFER_TIMEOUT_MILLIS,
        )
        .await;
        read_json(&response.map_err(unreachable)?)
            .await
            .map_err(unreachable)?
    };
    next_step(answer)
}

/// Was der Server als Nächstes will. Mit 409 sagt er, dass ein Teil nicht passt oder dass
/// er mit demselben Inhalt noch beschäftigt ist, etwa weil der Tab, der ihn schickte,
/// gerade erst zugegangen ist. Beides ist gleich danach vorbei.
fn next_step(answer: (u16, Option<JsValue>)) -> Result<Progress, ApiError> {
    if answer.0 == CONFLICT {
        return Ok(Progress::AskAgain);
    }
    read_progress(&accept(answer)?)
}

fn parts(content: FileContent) -> (String, u64) {
    (
        blake3::Hash::from_bytes(content.hash).to_string(),
        content.size,
    )
}

fn read_progress(answer: &JsValue) -> Result<Progress, ApiError> {
    let number = |name| field(answer, name)?.as_f64().map(|number| number as u64);
    let progress = match super::text(answer, "state").as_deref() {
        Some("receiving") => number("received")
            .zip(number("max_part"))
            .filter(|(_, max_part)| *max_part > 0)
            .map(|(received, max_part)| Progress::Receiving { received, max_part }),
        Some("checking") => Some(Progress::Checking),
        Some("complete") => Some(Progress::Complete),
        _ => None,
    };
    progress.ok_or(ApiError::Unreachable)
}

fn file_path(file: ObjectRef, version: Option<Id>) -> String {
    let ObjectRef { project, object } = file;
    if GdtfFile::is_in_library(file) {
        // Dort ist jede Datei genau eine Fassung.
        return format!("api/gdtf/content?file={object}");
    }
    let path = format!("api/files/content?project={project}&entry={object}");
    match version {
        // Mit der Zeitzone steht im Dateinamen dieselbe Uhrzeit wie auf der Seite.
        Some(version) => {
            let zone = js_sys::encode_uri_component(&time_zone());
            format!("{path}&version={version}&zone={zone}")
        }
        None => path,
    }
}

/// Hier lädt der Browser eine Datei aus einem Projekt oder der GDTF-Ablage herunter.
/// Ohne `version` ist es die Fassung, die gerade gilt. Die Adresse stimmt nur, solange
/// die Seite mit demselben Hauptserver arbeitet.
pub fn file_url(file: ObjectRef, version: Option<Id>) -> String {
    let path = file_path(file, version);
    servers::url(servers::current().as_deref(), &path)
}

/// Hier lädt er eine Version eines Plugins herunter, sonst wie [`file_url`]. `file` ist
/// die Nummer der Datei ab 0, ohne sie kommen alle als Archiv.
pub fn plugin_version_url(plugin: Id, version: Id, file: Option<usize>) -> String {
    let mut path = format!("api/plugins/content?plugin={plugin}&version={version}");
    if let Some(file) = file {
        path += &format!("&file={file}");
    }
    servers::url(servers::current().as_deref(), &path)
}

/// Hier zeigt er ein Bild von der Seite eines Plugins, sonst wie [`file_url`].
pub fn plugin_image_url(plugin: Id, image: FileContent) -> String {
    let (hash, _) = parts(image);
    let path = format!("api/plugins/image?plugin={plugin}&image={hash}");
    servers::url(servers::current().as_deref(), &path)
}

/// Dasselbe Bild in der Desktop-App, denn dort hat die Seite selbst keine Anmeldung.
pub async fn plugin_image(plugin: Id, image: FileContent) -> Result<ArrayBuffer, StoreError> {
    app::plugin_image(plugin, &parts(image).0).await
}

fn attachment_path(message: Id, number: usize) -> String {
    format!("api/chat/content?message={message}&attachment={number}")
}

/// Hier lädt er eine Datei aus dem Chat herunter, sonst wie [`file_url`].
pub fn attachment_url(message: Id, number: usize) -> String {
    let path = attachment_path(message, number);
    servers::url(servers::current().as_deref(), &path)
}

/// Hier spielt der Browser eine Datei aus dem Chat ab und lädt nur die Teile, die er
/// braucht. Sonst wie [`file_url`].
pub fn attachment_media_url(message: Id, number: usize) -> String {
    media_url(&attachment_path(message, number))
}

/// Der ganze Inhalt einer Datei aus dem Chat, um sie hier zu zeigen.
pub async fn attachment(message: Id, number: usize) -> Result<ArrayBuffer, ApiError> {
    if is_desktop_app() {
        return from_app(app::attachment(message, number).await);
    }
    to_show(&attachment_path(message, number)).await
}

/// Hier spielt der Browser eine Datei aus einem Projekt ab und lädt nur die Teile, die
/// er braucht. Sonst wie [`file_url`].
pub fn file_media_url(file: ObjectRef, version: Option<Id>) -> String {
    media_url(&file_path(file, version))
}

/// Für ein kleines Bild aus einem Video. Die Desktop-App liefert dann langsamer, damit der
/// Player nicht unnötig viel lädt.
pub fn thumbnail_media_url(file: ObjectRef) -> String {
    let url = file_media_url(file, None);
    if is_desktop_app() && !url.is_empty() {
        return url + "&thumbnail=true";
    }
    url
}

/// In der Desktop-App hat die Oberfläche keine Anmeldung, dort holt die App die Teile.
fn media_url(path: &str) -> String {
    let path = format!("{path}&show=true");
    if is_desktop_app() {
        // Ohne Adresse meldet der Player einen Fehler.
        return app::media_address().map_or_else(String::new, |start| start + &path);
    }
    servers::url(servers::current().as_deref(), &path)
}

/// Der ganze Inhalt einer Datei aus einem Projekt, um sie hier zu zeigen. `version`
/// ist die Änderung, aus der die Fassung stammt, sonst gilt die jetzige.
pub async fn file_content(file: ObjectRef, version: Option<Id>) -> Result<ArrayBuffer, ApiError> {
    if is_desktop_app() {
        return from_app(app::file_content(file, version).await);
    }
    to_show(&file_path(file, version)).await
}

fn from_app(content: Result<ArrayBuffer, StoreError>) -> Result<ArrayBuffer, ApiError> {
    content.map_err(|error| match error {
        StoreError::App(reason) => ApiError::Refused(reason),
        _ => ApiError::Unreachable,
    })
}

async fn to_show(path: &str) -> Result<ArrayBuffer, ApiError> {
    let unreachable = |_: JsValue| ApiError::Unreachable;
    let path = format!("{path}&show=true");
    let server = servers::current();
    let response = fetch(
        server.as_deref(),
        "GET",
        &path,
        None,
        TRANSFER_TIMEOUT_MILLIS,
    )
    .await;
    read_content(response.map_err(unreachable)?).await
}

/// Ein Teil eines 3D-Modells, von `start` bis vor `end`.
pub async fn model_part(
    project: Id,
    model: FileContent,
    start: u64,
    end: u64,
) -> Result<Uint8Array, ApiError> {
    let (hash, _) = parts(model);
    if is_desktop_app() {
        let part = app::model_part(project, &hash, start, end).await;
        return from_app(part).map(|part| Uint8Array::new(&part));
    }
    let path = format!("api/models/content?project={project}&hash={hash}");
    let server = servers::current();
    let response = fetch_range(
        server.as_deref(),
        &path,
        start,
        end,
        TRANSFER_TIMEOUT_MILLIS,
    )
    .await;
    let content = read_content(response.map_err(|_| ApiError::Unreachable)?).await?;
    // Auch wenn ein Dienst dazwischen die Angabe überging und alles schickt.
    if u64::from(content.byte_length()) == end - start {
        Ok(Uint8Array::new(&content))
    } else {
        Err(ApiError::Unreachable)
    }
}

async fn read_content(response: web_sys::Response) -> Result<ArrayBuffer, ApiError> {
    let unreachable = |_: JsValue| ApiError::Unreachable;
    if !response.ok() {
        let answer = read_json(&response).await.map_err(unreachable)?;
        return Err(accept(answer).err().unwrap_or(ApiError::Unreachable));
    }
    let content = JsFuture::from(response.array_buffer().map_err(unreachable)?).await;
    content
        .map_err(unreachable)?
        .dyn_into()
        .map_err(unreachable)
}
