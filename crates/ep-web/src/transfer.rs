//! Lädt Dateien in Teilen hoch. Nach einem Abbruch geht es dort weiter, wo der
//! Server aufgehört hat.

use std::time::Duration;

use ep_core::FileContent;
use js_sys::Uint8Array;
use wasm_bindgen_futures::JsFuture;
use web_sys::Blob;

use crate::{
    api::{
        ApiError,
        files::{self, Progress},
    },
    browser::sleep,
};

/// So groß ist ein Teil höchstens. nginx nimmt ohne eigene Einstellung nicht mehr
/// an, und nach einem Abbruch geht wenig verloren.
const PART: u64 = 1024 * 1024;
/// So viel liest die Seite auf einmal, um die Prüfsumme zu berechnen.
const READ: u64 = 4 * 1024 * 1024;
const ASK_AGAIN: Duration = Duration::from_secs(1);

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
