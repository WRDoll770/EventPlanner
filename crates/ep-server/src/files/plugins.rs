//! Plugin-Share: Bilder prüfen, Dateien und Bilder herunterladen.
//!
//! Der Server führt Plugins nie aus und schaut auch nicht hinein.

use std::{
    io::{self, Read, Write},
    mem,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    body::{Body, Bytes},
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
};
use ep_core::{ChangeContent, Id, ImageFormat, Plugin, PluginFile, PluginImage};
use ep_share_relay::attachment;
use ep_store::{ContentHash, FileStore, Store, StoredFile};
use futures_util::stream;
use serde::Deserialize;
use tokio::{fs::File, io::AsyncReadExt, sync::mpsc};
use tracing::{info, warn};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{blocking, download::send_content, upload::read_hash};
use crate::{
    auth::{SignedIn, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

/// So viel liest der Server auf einmal in den Arbeitsspeicher.
const PIECE: usize = 64 * 1024;

pub fn endpoints() -> [Endpoint; 2] {
    [
        Endpoint::new(Method::GET, "/api/plugins/content", download),
        Endpoint::new(Method::GET, "/api/plugins/image", download_image),
    ]
}

/// Nennt die Änderung Bilder eines Plugins, und hat jedes wirklich das Format, das
/// dabei steht? Rechte prüft danach [`ep_core::judge`].
pub async fn has_genuine_images(
    store: &Store,
    files: &FileStore,
    change: &ChangeContent,
) -> Result<bool, ApiError> {
    let mut images = PluginImage::of_change(change);
    if images.is_empty() {
        return Ok(false);
    }
    // Was schon auf der Seite stand, ist geprüft.
    let known = store.plugin_images(change.object.object).await?;
    images.retain(|image| !known.contains(image));
    let files = files.clone();
    blocking(move || {
        for image in images {
            let Some(stored) = files.find(ContentHash::from_bytes(image.content.hash))? else {
                return Ok(false);
            };
            let mut start = Vec::new();
            stored
                .open()?
                .take(ImageFormat::START as u64)
                .read_to_end(&mut start)?;
            if ImageFormat::of(&start) != Some(image.format) {
                info!("Ein Bild für ein Plugin hat ein anderes Format als angegeben");
                return Ok(false);
            }
        }
        Ok(true)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageQuery {
    #[serde(deserialize_with = "read_id")]
    plugin: Id,
    /// Prüfsumme des Bildes.
    #[serde(deserialize_with = "read_hash")]
    image: ContentHash,
}

/// Nur hier darf der Browser etwas anzeigen. Dass es wirklich ein Bild ist, hat
/// [`has_genuine_images`] vor dem Eintragen geprüft.
async fn download_image(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<ImageQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(ImageQuery { plugin, image }) = query.map_err(|_| ApiError::BadQuery)?;
    Plugin::check_images(person, plugin)?;
    let (plugin, _) = find(&state, plugin).await?;
    let is_wanted = |known: &&PluginImage| &known.content.hash == image.as_bytes();
    let image = plugin.images.iter().find(is_wanted);
    let image = image.ok_or(ApiError::UnknownFile)?;
    let answer = attachment::headers_to_show(image.download_name().as_str());
    send_content(&state, image.content, answer, &headers).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionQuery {
    #[serde(deserialize_with = "read_id")]
    plugin: Id,
    /// Kennung der Änderung, aus der die Version stammt.
    #[serde(deserialize_with = "read_id")]
    version: Id,
    /// Die wievielte Datei, ab 0. Ohne diese Angabe kommen alle als ZIP-Archiv.
    file: Option<usize>,
}

async fn download(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<VersionQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::BadQuery)?;
    Plugin::check_download(person, query.plugin)?;
    let (plugin, versions) = find(&state, query.plugin).await?;
    let version = versions
        .into_iter()
        .find(|version| version.change == query.version && !version.is_deleted)
        .ok_or(ApiError::UnknownFile)?;
    let files = version.details.files();
    let Some(number) = query.file else {
        let name = plugin.archive_name(&version.details);
        return send_archive(&state, files.to_vec(), name.as_str()).await;
    };
    let file = files.get(number).ok_or(ApiError::UnknownFile)?;
    let answer = attachment::headers(file.name.as_str());
    send_content(&state, file.content, answer, &headers).await
}

async fn find(
    state: &AppState,
    plugin: Id,
) -> Result<(Plugin, Vec<ep_core::PluginVersion>), ApiError> {
    let found = state.store.plugin(plugin).await?;
    found.ok_or(ApiError::UnknownFile)
}

/// Packt die Dateien erst beim Senden, damit nie ein ganzes Archiv im
/// Arbeitsspeicher liegt. Fortsetzen lässt sich der Download deshalb nicht.
async fn send_archive(
    state: &AppState,
    files: Vec<PluginFile>,
    name: &str,
) -> Result<Response, ApiError> {
    let store = state.copier.files.clone();
    // Alle vorher, denn nach dem ersten Byte lässt sich kein Fehler mehr melden.
    let stored = blocking(move || {
        let find = |file: PluginFile| {
            let hash = ContentHash::from_bytes(file.content.hash);
            let stored = store.find(hash)?;
            if stored.is_none() {
                warn!(%hash, "Der Inhalt einer Datei fehlt in der Ablage");
            }
            Ok(stored.map(|stored| (file.name.as_str().to_owned(), stored)))
        };
        files
            .into_iter()
            .map(find)
            .collect::<Result<Option<_>, _>>()
    })
    .await?
    .ok_or(ApiError::ContentLost)?;

    let (sender, receiver) = mpsc::channel(1);
    tokio::spawn(async move {
        if let Err(error) = pack(stored, &sender).await {
            // Damit bricht die Übertragung ab. Sonst hielte der Browser ein halbes
            // Archiv für fertig.
            let _ = sender.send(Err(error)).await;
        }
    });
    let pieces = stream::unfold(receiver, async |mut receiver| {
        receiver.recv().await.map(|piece| (piece, receiver))
    });
    Ok((attachment::headers(name), Body::from_stream(pieces)).into_response())
}

type Pieces = mpsc::Sender<io::Result<Bytes>>;

async fn pack(files: Vec<(String, StoredFile)>, pieces: &Pieces) -> io::Result<()> {
    let packed = Packed::default();
    let mut archive = ZipWriter::new_stream(packed.clone());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut buffer = vec![0; PIECE];
    for (name, stored) in &files {
        archive.start_file(name.as_str(), options)?;
        let file = stored.open().map_err(io::Error::other)?;
        let mut file = File::from_std(file);
        loop {
            let length = file.read(&mut buffer).await?;
            if length == 0 {
                break;
            }
            archive.write_all(&buffer[..length])?;
            send(&packed, pieces).await?;
        }
    }
    archive.finish()?;
    send(&packed, pieces).await
}

async fn send(packed: &Packed, pieces: &Pieces) -> io::Result<()> {
    let piece = packed.take();
    if piece.is_empty() {
        return Ok(());
    }
    // Schlägt fehl, wenn niemand mehr herunterlädt.
    let sent = pieces.send(Ok(piece.into())).await;
    sent.map_err(|_| io::ErrorKind::BrokenPipe.into())
}

/// Was schon gepackt, aber noch nicht gesendet ist.
#[derive(Clone, Default)]
struct Packed(Arc<Mutex<Vec<u8>>>);

impl Packed {
    fn take(&self) -> Vec<u8> {
        mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Write for Packed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut packed = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        packed.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
