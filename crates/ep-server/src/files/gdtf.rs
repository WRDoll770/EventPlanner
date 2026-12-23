//! GDTF-Ablage: hochgeladene Dateien prüfen und herunterladen.

use std::{collections::HashSet, io::Read};

use axum::{
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, Method},
    response::Response,
};
use ep_core::{ContentOrigin, Entry, GdtfFile, Id};
use ep_share_relay::attachment;
use ep_store::{ContentHash, FileStore, Store};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tracing::info;

use super::{blocking, download::send_content, plugins};
use crate::{
    auth::{SignedIn, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

/// Zum Prüfen liegt die ganze Datei im Arbeitsspeicher und dazu, was gerade
/// entpackt wird. Deshalb geht das nur nacheinander.
static CHECKING: Semaphore = Semaphore::const_new(1);

pub fn endpoints() -> [Endpoint; 1] {
    [Endpoint::new(Method::GET, "/api/gdtf/content", download)]
}

/// Die Kennungen der Änderungen, deren Inhalt zu den Angaben passt: gültige Dateien
/// für die GDTF-Ablage und echte Bilder für Plugins. Sie kommen in [`ep_core::Known::is_genuine`].
///
/// Das kann bei großen Dateien Sekunden dauern. Rechte prüft danach
/// [`ep_core::judge`].
pub async fn genuine_files(
    store: &Store,
    files: &FileStore,
    entries: &[&Entry],
) -> Result<HashSet<Id>, ApiError> {
    let mut genuine = HashSet::new();
    for entry in entries {
        let Entry::Change(change) = entry else {
            continue;
        };
        let is_genuine = match GdtfFile::from_change(change) {
            Some(file) => check(store, files, file).await?,
            None => plugins::has_genuine_images(store, files, change).await?,
        };
        if is_genuine {
            genuine.insert(change.id);
        }
    }
    Ok(genuine)
}

/// Steht die Änderung in der Antwort von [`genuine_files`]?
pub fn is_genuine(genuine: &HashSet<Id>, entry: &Entry) -> bool {
    matches!(entry, Entry::Change(change) if genuine.contains(&change.id))
}

async fn check(store: &Store, files: &FileStore, file: GdtfFile) -> Result<bool, ApiError> {
    // Meist eine Wiederholung nach einem Abbruch. Dann ist die Datei schon geprüft.
    let known = store.gdtf_file(file.id).await?;
    if known.is_some_and(|known| (known.content, &known.details) == (file.content, &file.details)) {
        return Ok(true);
    }
    // Fremde Inhalte lehnt der Server ohnehin ab.
    if file.content.size > ep_gdtf::MAX_FILE as u64
        || store.content_origin(file.author, file.content).await? != ContentOrigin::Own
    {
        return Ok(false);
    }
    let _alone = CHECKING
        .acquire()
        .await
        .map_err(|error| ApiError::internal(&error))?;
    let files = files.clone();
    blocking(move || {
        let Some(stored) = files.find(ContentHash::from_bytes(file.content.hash))? else {
            return Ok(false);
        };
        let mut content = Vec::new();
        stored.open()?.read_to_end(&mut content)?;
        Ok(match ep_gdtf::read(&content) {
            Ok(details) => details == file.details,
            Err(error) => {
                info!(%error, "Eine GDTF-Datei ist ungültig");
                false
            }
        })
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileQuery {
    #[serde(deserialize_with = "read_id")]
    file: Id,
}

async fn download(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<FileQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(FileQuery { file }) = query.map_err(|_| ApiError::BadQuery)?;
    GdtfFile::check_download(person, file)?;
    let file = state.store.gdtf_file(file).await?;
    let file = file.ok_or(ApiError::UnknownFile)?;
    let name = file.download_name();
    send_content(
        &state,
        file.content,
        attachment::headers(name.as_str()),
        &headers,
    )
    .await
}
