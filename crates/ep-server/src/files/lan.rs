//! Dateien für den temporären Server: Listen für jedes Gerät und die verschlüsselten
//! Inhalte für den festgelegten PC. Den Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    Json,
    body::Body as Content,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
};
use ep_core::{
    ByteRange, ContentPurpose, FileContent, FileName, FileNode, History, Id, LanAccess, Person,
    Preview, ProjectFiles, PublicKey, WallTime,
};
use ep_share_relay::attachment;
use ep_store::{
    ContentHash, FileAccess, FileStore, FileStoreError, LanFilesReport, LanSecret, StoredFile,
};
use ep_sync::{
    ContentKey, DeviceProof, FileListRequest, NewFileList, ProjectFileList, SecretKey, Stock,
    StockReport, StockRequest, StockedContent,
    lan_cipher::{FileCipher, sealed_size},
};
use futures_util::stream;
use serde::Deserialize;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
};

use super::{
    blocking,
    download::{find, starts_like, with_range},
};
use crate::{
    auth::{Body, SignedIn, now, random_bytes, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
    sync::server_key,
};

/// So viele Dateien merkt sich der Server höchstens in [`LanFiles::shown`].
const MAX_SHOWN: usize = 100_000;

pub fn endpoints() -> [Endpoint; 3] {
    [
        Endpoint::new(Method::POST, "/api/lan-files/access", list_files),
        Endpoint::new(Method::POST, "/api/lan-files/contents", list_contents),
        Endpoint::new(Method::GET, "/api/lan-files/content", download),
    ]
    .map(Endpoint::also_while_standing_in)
}

/// Was sich der Server merkt, weil jede App alle 30 Sekunden nachfragt.
#[derive(Default)]
pub struct LanFiles {
    /// Zeigt die App einen Inhalt mit dieser Endung selbst an? Ein Inhalt ändert sich nie.
    shown: Mutex<BTreeMap<(FileContent, String), bool>>,
    stocked: Mutex<Option<Stocked>>,
}

/// Alle Inhalte, die der PC bereithalten soll, und bei welchem Stand das galt.
#[derive(Clone)]
struct Stocked {
    newest: u64,
    projects: BTreeSet<Id>,
    contents: Arc<BTreeMap<Id, FileContent>>,
}

impl LanFiles {
    /// Zeigt die App diese Datei selbst? Fehlt der Inhalt, tut sie es nicht.
    fn can_be_shown(&self, files: &FileStore, node: &FileNode, content: FileContent) -> bool {
        let Ok(name) = FileName::new(&node.name) else {
            return false;
        };
        let Some(preview) = Preview::of(&name) else {
            return false;
        };
        let file = (content, name.extension());
        let lock = || self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = lock().get(&file) {
            return *known;
        }
        let stored = files.find(ContentHash::from_bytes(content.hash));
        let Ok(Some(is_shown)) = stored.and_then(|stored| {
            stored
                .map(|stored| starts_like(&stored, preview))
                .transpose()
        }) else {
            return false;
        };
        let mut shown = lock();
        if shown.len() >= MAX_SHOWN {
            shown.clear();
        }
        shown.insert(file, is_shown);
        is_shown
    }
}

/// Liefert zu jedem bereitgestellten Projekt, aus dem die Person Dateien lesen darf, ihre
/// Liste. `None`, solange der Server gerade keine ausstellen kann. Dann gelten die alten
/// weiter.
async fn list_files(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<FileListRequest>,
) -> Result<Json<Option<Vec<ProjectFileList>>>, ApiError> {
    let now = now();
    let device = check_device(&state, &signed_in, &request.proof, now).await?;
    let chosen = state.store.temp_server(now).await?;
    let Some(chosen) = chosen.filter(|chosen| chosen.is_signed_in) else {
        return Ok(Json(Some(Vec::new())));
    };
    let Some(secret) = secret(&state).await? else {
        return Ok(Json(None));
    };
    let lister = Lister {
        access: state.sync.file_access(&state.store).await?,
        server: server_key(&state).await?.clone(),
        files: state.copier.files.clone(),
        lan_files: Arc::clone(&state.lan_files),
        secret,
        person: signed_in.person,
        device,
        now,
    };
    // Bei vielen Dateien dauert es, dazu kommt der Blick in ihren Anfang.
    let lists = blocking(move || {
        let projects = chosen.pc.projects.iter();
        Ok(projects
            .filter_map(|project| lister.list(*project, &request))
            .collect())
    });
    Ok(Json(Some(lists.await?)))
}

struct Lister {
    access: FileAccess,
    server: SecretKey,
    files: FileStore,
    lan_files: Arc<LanFiles>,
    secret: LanSecret,
    person: Person,
    device: PublicKey,
    now: WallTime,
}

impl Lister {
    /// `None`, wenn die Person in diesem Projekt keine Dateien lesen darf.
    fn list(&self, project: Id, request: &FileListRequest) -> Option<ProjectFileList> {
        // Auch ohne Dateien, denn während des Ausfalls können welche dazukommen.
        let empty;
        let files = match self.access.project_files(project) {
            Some(files) => files,
            None => {
                empty = ProjectFiles::from_history(&History::default(), project);
                &empty
            }
        };
        let person = self.access.person_within(self.person, project);
        let visible = files.visible_to(person, |node, content| {
            self.lan_files.can_be_shown(&self.files, node, content)
        })?;
        let keys = visible
            .contents
            .into_iter()
            .map(|(content, purpose)| ContentKey {
                id: self.secret.id(content),
                content,
                key: self.secret.key(content),
                show_only: purpose == ContentPurpose::Show,
            });
        let access = LanAccess {
            device: self.device,
            project,
            issued_at: self.now,
            valid_until: LanAccess::end(self.now),
            sees_all: visible.sees_all,
            entries: visible.entries,
            contents: BTreeSet::new(),
        };
        let mut known = request.known.iter();
        let known = known.find(|known| known.project() == project);
        let list = NewFileList::issue(access, keys.collect(), &self.server, known);
        Some(ProjectFileList::new(project, list))
    }
}

/// Sagt dem festgelegten PC, was er bereithalten soll. `None`, wenn er das schon weiß
/// oder der Server es gerade nicht sagen kann.
async fn list_contents(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<StockRequest>,
) -> Result<Json<Option<Stock>>, ApiError> {
    let found = stocked(&state, &signed_in, &request.proof).await?;
    // Was Server 2 beim Einspringen speichert, ginge mit seiner Kopie verloren.
    if let Some(report) = request.report
        && state.provisional_after.is_none()
    {
        save_report(&state, &request.proof, report).await?;
    }
    let Some((contents, _)) = found else {
        return Ok(Json(None));
    };
    let contents = contents
        .iter()
        .filter_map(|(id, content)| Some(StockedContent::new(*id, sealed_size(content.size)?)));
    let stock = Stock::new(contents.collect());
    let is_new = request.known != Some(stock.revision);
    Ok(Json(is_new.then_some(stock)))
}

/// Merkt sich für den Admin, was der PC schon hat.
async fn save_report(
    state: &AppState,
    proof: &DeviceProof,
    report: StockReport,
) -> Result<(), ApiError> {
    let StockReport {
        files,
        size,
        missing_files,
        missing_size,
        is_disk_full,
    } = report;
    let report = LanFilesReport {
        device: proof.device().ok_or(ApiError::WrongDeviceKey)?.id(),
        files,
        size,
        missing_files,
        missing_size,
        is_disk_full,
        reported_at: now(),
    };
    Ok(state.store.save_lan_files_report(&report).await?)
}

// Unbekannte Angaben lassen sich hier nicht ablehnen, das kann `flatten` nicht.
#[derive(Deserialize)]
struct ContentQuery {
    #[serde(deserialize_with = "read_id")]
    id: Id,
    #[serde(flatten)]
    proof: DeviceProof,
}

/// Schickt dem festgelegten PC einen Inhalt verschlüsselt, auch in Teilen.
async fn download(
    State(state): State<AppState>,
    signed_in: SignedIn,
    query: Result<Query<ContentQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Query(ContentQuery { id, proof }) = query.map_err(|_| ApiError::BadQuery)?;
    let stocked = stocked(&state, &signed_in, &proof).await?;
    let (contents, secret) = stocked.ok_or(ApiError::UnknownFile)?;
    let content = *contents.get(&id).ok_or(ApiError::UnknownFile)?;
    let cipher = FileCipher::new(&secret.key(content), content.size);
    let cipher = cipher.ok_or(ApiError::UnknownFile)?;
    let stored = find(&state, content).await?;
    if stored.size() != content.size {
        return Err(ApiError::ContentLost);
    }
    let size = cipher.sealed(cipher.pieces() - 1).end;
    // Unter einer Kennung kommt immer dasselbe heraus.
    let name = id.to_string();
    let (status, answer, range) =
        match with_range(&headers, size, &name, attachment::headers(&name)) {
            Ok(found) => found,
            Err(refusal) => return Ok(*refusal),
        };
    let sending = Sending::start(cipher, stored, range).await?;
    let pieces = stream::try_unfold(sending, Sending::next);
    Ok((status, answer, Content::from_stream(pieces)).into_response())
}

/// Eine Antwort, die gerade verschlüsselt wird.
struct Sending {
    cipher: FileCipher,
    file: File,
    /// Was davon gewünscht ist, gezählt in der verschlüsselten Datei.
    range: ByteRange,
    number: u32,
    /// Bis zum letzten Stück darf das Aufräumen den Inhalt nicht entfernen.
    _stored: StoredFile,
}

impl Sending {
    async fn start(
        cipher: FileCipher,
        stored: StoredFile,
        range: ByteRange,
    ) -> Result<Self, ApiError> {
        let (stored, file) = blocking(move || {
            let file = stored.open()?;
            Ok((stored, file))
        })
        .await?;
        let mut file = File::from_std(file);
        let number = cipher.piece_at(range.start());
        file.seek(SeekFrom::Start(cipher.plain(number).start))
            .await
            .map_err(FileStoreError::from)?;
        Ok(Self {
            cipher,
            file,
            range,
            number,
            _stored: stored,
        })
    }

    /// Liest und verschlüsselt immer nur ein Stück auf einmal.
    async fn next(mut self) -> io::Result<Option<(Vec<u8>, Self)>> {
        let (cipher, number) = (&self.cipher, self.number);
        let sealed = cipher.sealed(number);
        if number == cipher.pieces() || sealed.start >= self.range.end() {
            return Ok(None);
        }
        let plain = cipher.plain(number);
        let mut piece = Vec::with_capacity((sealed.end - sealed.start) as usize);
        piece.resize((plain.end - plain.start) as usize, 0);
        self.file.read_exact(&mut piece).await?;
        cipher.seal(number, &mut piece).map_err(io::Error::other)?;
        piece.truncate((self.range.end() - sealed.start).min(sealed.end - sealed.start) as usize);
        piece.drain(..self.range.start().saturating_sub(sealed.start) as usize);
        self.number += 1;
        Ok(Some((piece, self)))
    }
}

/// Alles, was der PC bereithalten soll, nach Kennung. Das erfährt nur er selbst. `None`,
/// solange der Server noch keine Kennungen hat.
async fn stocked(
    state: &AppState,
    signed_in: &SignedIn,
    proof: &DeviceProof,
) -> Result<Option<(Arc<BTreeMap<Id, FileContent>>, LanSecret)>, ApiError> {
    let now = now();
    let device = check_device(state, signed_in, proof, now).await?;
    let chosen = state.store.temp_server(now).await?;
    let chosen = chosen.filter(|chosen| chosen.is_signed_in && chosen.pc.key == device);
    let projects = chosen.ok_or(ApiError::NotTempServer)?.pc.projects;
    let Some(secret) = secret(state).await? else {
        return Ok(None);
    };
    let access = state.sync.file_access(&state.store).await?;
    let lock = || {
        let known = &state.lan_files.stocked;
        known.lock().unwrap_or_else(PoisonError::into_inner)
    };
    let newest = access.newest();
    let known = lock().clone();
    if let Some(known) = known
        && known.newest == newest
        && known.projects == projects
    {
        return Ok(Some((known.contents, secret)));
    }
    let contents = projects
        .iter()
        .filter_map(|project| access.project_files(*project))
        .flat_map(ProjectFiles::contents)
        .map(|content| (secret.id(content), content));
    let contents = Arc::new(contents.collect::<BTreeMap<_, _>>());
    *lock() = Some(Stocked {
        newest,
        projects,
        contents: Arc::clone(&contents),
    });
    Ok(Some((contents, secret)))
}

/// Liefert den Schlüssel der App, wenn sie ihn bewiesen hat und er zu diesem Konto gehört.
async fn check_device(
    state: &AppState,
    signed_in: &SignedIn,
    proof: &DeviceProof,
    now: WallTime,
) -> Result<PublicKey, ApiError> {
    let account = signed_in.person.account().id();
    let device = proof
        .verify(server_key(state).await?.public(), account)
        .map_err(|_| ApiError::WrongDeviceKey)?;
    let store = &state.store;
    let is_own = store.remember_app(device.id(), device.into(), account, now);
    if is_own.await? {
        Ok(device.into())
    } else {
        Err(ApiError::WrongDeviceKey)
    }
}

/// Ein neuer entsteht nur auf Server 1. Was Server 2 beim Einspringen anlegt, ginge mit
/// seiner Kopie verloren, und danach passte kein Schlüssel mehr.
async fn secret(state: &AppState) -> Result<Option<LanSecret>, ApiError> {
    Ok(match state.provisional_after {
        None => Some(state.store.lan_secret(random_bytes()).await?),
        Some(_) => state.store.known_lan_secret().await?,
    })
}
