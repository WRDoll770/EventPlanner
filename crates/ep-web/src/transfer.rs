//! Lädt Dateien in Teilen hoch. Nach einem Abbruch geht es dort weiter, wo der
//! Server aufgehört hat.

use std::time::Duration;

use ep_core::FileContent;
use ep_web_store::{StoreError, app};
use js_sys::Uint8Array;
use leptos::prelude::untrack;
use wasm_bindgen_futures::JsFuture;
use web_sys::Blob;

use crate::{
    api::{
        ApiError,
        files::{self, Progress},
    },
    browser::sleep,
    session::Session,
};

/// So groß ist ein Teil höchstens. nginx nimmt ohne eigene Einstellung nicht mehr
/// an, und nach einem Abbruch geht wenig verloren.
const PART: u64 = 1024 * 1024;
/// So viel liest die Seite auf einmal, um die Prüfsumme zu berechnen.
const READ: u64 = 4 * 1024 * 1024;
/// So viel bekommt die Desktop-App auf einmal, wenn der Hauptserver fehlt.
const LOCAL_PART: u64 = 4 * 1024 * 1024;
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// So lange wartet [`send_patiently`] höchstens bis zum nächsten Versuch.
const LONGEST_PAUSE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferError {
    /// Die Datei ist weg, oder es ist ein Ordner.
    Unreadable,
    Api(ApiError),
}

impl From<ApiError> for TransferError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

/// Bringt den Inhalt zum Server. `report` erfährt, wie viele Bytes schon da sind.
pub async fn upload(data: &Blob, report: impl Fn(u64)) -> Result<FileContent, TransferError> {
    let content = content_of(data).await?;
    send(data, content, report).await?;
    Ok(content)
}

/// Wie [`upload`], wenn Prüfsumme und Größe schon bekannt sind.
pub async fn send(
    data: &Blob,
    content: FileContent,
    report: impl Fn(u64),
) -> Result<(), TransferError> {
    let mut progress = files::begin_upload(content).await?;
    loop {
        progress = match progress {
            Progress::Complete => {
                report(content.size);
                return Ok(());
            }
            Progress::Checking | Progress::AskAgain => {
                sleep(ASK_AGAIN).await;
                files::begin_upload(content).await?
            }
            Progress::Receiving { received, max_part } => {
                report(received);
                let end = content.size.min(received + max_part.min(PART));
                let part = read(data, received, end).await?;
                files::send_part(content, received, &part).await?
            }
        };
    }
}

/// Wie [`send`], macht aber nach einer Unterbrechung von selbst weiter. Aufhören lässt
/// es sich nur von außen.
pub async fn send_patiently(
    session: Session,
    data: &Blob,
    content: FileContent,
    report: impl Fn(u64),
) -> Result<(), TransferError> {
    let mut pause = ASK_AGAIN;
    loop {
        if untrack(|| session.can_upload()) {
            match send(data, content, &report).await {
                Err(TransferError::Api(error)) if !matches!(error, ApiError::Refused(_)) => {}
                result => return result,
            }
        }
        sleep(pause).await;
        pause = LONGEST_PAUSE.min(pause * 2);
    }
}

/// Legt den Inhalt ohne Hauptserver auf diesem Rechner ab. Das geht nur in der
/// Desktop-App.
pub async fn store_here<E: From<TransferError> + From<StoreError>>(
    data: &Blob,
    content: FileContent,
    report: impl Fn(u64),
) -> Result<(), E> {
    let mut stored = 0;
    loop {
        report(stored);
        let end = content.size.min(stored + LOCAL_PART);
        let part = read(data, stored, end).await?;
        let part = Uint8Array::from(part.as_slice());
        // Von einem früheren Versuch kann schon mehr da sein.
        stored = app::add_file_part(content, stored, &part).await?;
        if stored == content.size {
            return Ok(());
        }
    }
}

/// Prüfsumme und Größe. Bei großen Dateien dauert das.
pub async fn content_of(data: &Blob) -> Result<FileContent, TransferError> {
    let size = data.size() as u64;
    let mut hasher = blake3::Hasher::new();
    let mut start = 0;
    while start < size {
        let end = size.min(start + READ);
        hasher.update(&read(data, start, end).await?);
        start = end;
    }
    Ok(FileContent {
        hash: *hasher.finalize().as_bytes(),
        size,
    })
}

/// Ein Stück der Datei als Bytes.
pub async fn read(data: &Blob, start: u64, end: u64) -> Result<Vec<u8>, TransferError> {
    let unreadable = |_| TransferError::Unreadable;
    let part = data
        .slice_with_f64_and_f64(start as f64, end as f64)
        .map_err(unreadable)?;
    let part = JsFuture::from(part.array_buffer()).await;
    let part = Uint8Array::new(&part.map_err(unreadable)?).to_vec();
    // Hat sich die Datei inzwischen geändert, liefern manche Browser zu wenig.
    if part.len() as u64 == end - start {
        Ok(part)
    } else {
        Err(TransferError::Unreadable)
    }
}
