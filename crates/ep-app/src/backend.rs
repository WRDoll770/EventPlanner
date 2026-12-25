mod new_plugins;
mod sign_in;
mod watching;

use std::{
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use ep_core::{
    Area, ContentPurpose, FileContent, FileNode, GdtfFile, Id, NodeKind, ObjectRef, PluginImage,
    Preview, StockItem, SwitchTimes, WallTime, separate_files,
};
use ep_json::{
    Answer, DecideRequest, DeviceDecision, Link, Overview, Place, ReceiveAnswer, ReceiveRequest,
    Received, ReceivedAction, ServerAnswer, ServerRequest, WriteRequest, decode_decision,
};
use ep_store::ContentHash;
use ep_sync::{
    Fault,
    client::{
        self, Problem, Settings, ShareClient, Status, SyncClient, Ways, device_key,
        normalize_address,
    },
    temp_share::{self, ChosenFiles, ShareOverview},
};
use tokio::{
    sync::{RwLock, oneshot, watch},
    task::JoinHandle,
};

use self::watching::watch_sync;
use crate::{
    AppError, LocalNetwork, Mdns, WebFiles,
    detour::CurrentWay,
    direct_share::DirectShare,
    download,
    handed_files::{HandedFiles, Target, upload::MainServer},
    identity::Identity,
    lan_files::{LanFile, LanFiles, delete_lists_except},
    lan_stock::{self, DISK_RESERVE, LanStock, StockFolder},
    local_files::LocalFiles,
    media::MediaFile,
    new_files::{self, NewFiles},
    offline_files::{self, Copy, OfflineFiles},
    receive::Receiver,
    saved::{Login, Saved, SavedAccount},
    server::{Http, read_content},
    temp_server::{Setup, TempServer, TempServerOverview},
    workspace::{Person, Workspace, account_database, local_time, open_store},
};

const DATABASE: &str = "event-planner.db";
/// So große Dateien zeigt die Oberfläche höchstens.
const LARGEST_SHOWN: usize = Preview::Pdf.largest() as usize;
/// So große Fassungen vergleicht die Oberfläche höchstens, das gilt für Archive. Größere
/// fragt sie nicht an.
const LARGEST_COMPARED: usize = 100 * 1024 * 1024;
/// Alles, was die Oberfläche von der App braucht.
///
/// Nur die App spricht mit dem Server. Die Oberfläche hat keinen Zugriff aufs
/// Netz und bekommt das Cookie der Anmeldung nie zu sehen.
#[derive(Clone)]
pub struct Backend(pub(crate) Arc<Shared>);

pub(crate) struct Shared {
    folder: PathBuf,
    /// Projekte ohne Server.
    local: Workspace,
    /// Die Inhalte ihrer Dateien.
    local_files: LocalFiles,
    /// Was davon gerade in ein Konto geht.
    handed_files: HandedFiles,
    pub(crate) http: Http,
    /// Wie alles außer dem Abgleich zum Hauptserver kommt.
    way: CurrentWay,
    times: SwitchTimes,
    /// So viel Platz bleibt auf der Festplatte frei.
    disk_reserve: u64,
    pub(crate) current: RwLock<Current>,
    changes: watch::Sender<Counters>,
    /// Bricht das Warten auf den Browser ab, sobald der Sender verschwindet.
    browser_login: Mutex<Option<oneshot::Sender<()>>>,
    /// Was gerade geteilt wird, auch ohne [`Shared::current`] zu sperren. Das Fenster
    /// fragt danach, während es zugeht, und darf dabei auf nichts warten.
    sharing: Mutex<Weak<Sharing>>,
    website: WebFiles,
    network: Arc<dyn LocalNetwork>,
    receiver: Receiver,
}

pub(crate) struct Current {
    pub(crate) saved: Saved,
    /// Vorhanden, solange in [`Current::saved`] jemand angemeldet ist.
    online: Option<Online>,
    /// Cookie einer Anmeldung mit temporärem Passwort. Bis die Person ein eigenes
    /// gesetzt hat, gilt sie als abgemeldet. Nach einem Neustart meldet sie sich
    /// noch einmal an.
    unfinished: Option<String>,
}

/// Siehe [`Overview::version`] und [`Overview::data`].
#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    version: u64,
    data: u64,
}

/// Der Speicher eines Kontos und sein laufender Abgleich.
struct Online {
    workspace: Workspace,
    sync: SyncClient,
    sharing: Arc<Sharing>,
    temp_server: TempServer,
    offline_files: OfflineFiles,
    lan_stock: LanStock,
    lan_files: Arc<LanFiles>,
    new_files: Arc<NewFiles>,
    sending: JoinHandle<()>,
    handing: JoinHandle<()>,
    watching: JoinHandle<()>,
}

/// Endet beim Abmelden, so wie die Tempshares auf dem Server.
struct Sharing {
    shares: ShareClient,
    /// Bietet dieselben Dateien im lokalen Netz selbst an, wenn dort kein Server steht.
    direct: DirectShare,
}

impl Drop for Online {
    fn drop(&mut self) {
        self.watching.abort();
        self.handing.abort();
        self.sending.abort();
    }
}

impl Online {
    async fn stop_loading(&mut self) {
        self.offline_files.stop().await;
        self.lan_stock.stop().await;
        self.sending.abort();
        // Ein Fehler sagt nur, dass die Aufgabe abgebrochen wurde.
        let _ = (&mut self.sending).await;
    }

    /// Die Uhrzeit für neue Einträge, möglichst nach der Uhr des Servers.
    fn now(&self) -> WallTime {
        self.sync.status().borrow().correct(local_time())
    }
}

impl Backend {
    /// Öffnet die Daten in `folder` und legt ihn an, falls es ihn nicht gibt.
    /// Ist jemand angemeldet, beginnt auch der Abgleich.
    ///
    /// Als temporärer Server gibt die App `website` an Browser im lokalen Netz.
    pub async fn open(folder: &Path, website: WebFiles) -> Result<Self, AppError> {
        let times = SwitchTimes::default();
        Self::open_with(folder, website, Arc::new(Mdns), times, DISK_RESERVE).await
    }

    /// Wie [`Self::open`], mit einem anderen lokalen Netz und anderen Wartezeiten.
    /// So kommen Tests ohne echtes Netz und ohne langes Warten aus.
    pub async fn open_with(
        folder: &Path,
        website: WebFiles,
        network: Arc<dyn LocalNetwork>,
        times: SwitchTimes,
        disk_reserve: u64,
    ) -> Result<Self, AppError> {
        let store = open_store(folder, DATABASE).await?;
        let Identity { device, author } = Identity::load_or_create(folder)?;
        let saved = Saved::load(folder);
        let way = CurrentWay::new(network.way());
        let local = Workspace {
            store,
            device,
            author,
            lan_files: None,
        };
        let local_files = LocalFiles::new(folder);
        let handed_files = HandedFiles::new(folder, local.clone(), local_files.clone());
        // Klappt es nicht, belegen alte Dateien nur Platz bis zum nächsten Start.
        let _ = handed_files.clean().await;
        let shared = Arc::new(Shared {
            folder: folder.to_owned(),
            local,
            local_files,
            handed_files,
            http: Http::new(way.clone()).await?,
            way,
            times,
            disk_reserve,
            current: RwLock::new(Current {
                saved: Saved::Undecided,
                online: None,
                unfinished: None,
            }),
            changes: watch::Sender::new(Counters {
                version: 1,
                data: 0,
            }),
            browser_login: Mutex::default(),
            sharing: Mutex::default(),
            website,
            network,
            receiver: Receiver::start(folder),
        });
        let signed_in = match &saved {
            Saved::Server { login, .. } => login.as_ref().and_then(|login| login.account.id()),
            _ => None,
        };
        delete_files_except(folder, signed_in).await;
        let online = match &saved {
            Saved::Server {
                address,
                login: Some(login),
                ..
            } => Some(shared.go_online(vec![address.clone()], login, None).await?),
            _ => None,
        };
        *shared.current.write().await = Current {
            saved,
            online,
            unfinished: None,
        };
        Ok(Self(shared))
    }

    /// Wartet, bis sich seit `seen` etwas geändert hat, und liefert dann alles.
    /// Jede Übersicht hat eine höhere Nummer als 0.
    pub async fn overview(&self, seen: u64) -> Overview {
        let mut changes = self.0.changes.subscribe();
        // Der Sender lebt so lange wie `self`, darum gelingt das Warten immer.
        let _ = changes.wait_for(|now| now.version != seen).await;
        let current = self.0.current.read().await;
        // Erst danach lesen. Eine zu alte Nummer führt nur zu einer Antwort mehr.
        let Counters { version, data } = *changes.borrow();
        Overview {
            version,
            data,
            place: current.place(),
        }
    }

    /// Merkt sich die Adresse eines Servers. `None` heißt: ohne Server arbeiten.
    pub async fn connect(&self, address: Option<&str>) -> Result<(), AppError> {
        let saved = match address {
            None => Saved::Local,
            Some(text) => {
                let address = normalize_address(&with_scheme(text))?;
                self.0.http.check(&address).await?;
                Saved::Server {
                    address,
                    servers: Vec::new(),
                    login: None,
                }
            }
        };
        let mut current = self.0.current.write().await;
        // Vorher muss sich die Person abmelden, dabei warnt die Oberfläche.
        if current.online.is_some() {
            return Err(AppError::InvalidRequest);
        }
        self.0.replace(&mut current, saved, None)
    }

    /// Stellt eine Anfrage an den Server. Beim An- und Abmelden wechselt die App
    /// dabei zum passenden Speicher.
    pub async fn request(&self, request: ServerRequest) -> Result<ServerAnswer, AppError> {
        let (addresses, session, unfinished) = {
            let current = self.0.current.read().await;
            let Saved::Server { login, .. } = &current.saved else {
                return Err(AppError::InvalidRequest);
            };
            let session = login.as_ref().map(|login| login.session.clone());
            (current.addresses(), session, current.unfinished.clone())
        };
        let is_question = request.method == "GET";
        let is_sign_out = request.method == "DELETE" && request.path == "api/session";
        let cookie = session.as_deref().or(unfinished.as_deref());
        let (address, reply) = self.0.http.send_to_any(&addresses, cookie, request).await?;
        if is_sign_out && reply.answer.status == 204 {
            let mut current = self.0.current.write().await;
            current.stop_loading().await;
            let saved = current.signed_out();
            self.0.replace(&mut current, saved, None)?;
            delete_files_except(&self.0.folder, None).await;
        } else if let Some(session) = reply.session {
            self.sign_in(address, session, None).await?;
        } else if let Some(session) = unfinished
            && matches!(reply.answer.status, 200..=299)
        {
            // Vielleicht hat die Person gerade ihr eigenes Passwort gesetzt.
            let result = self.sign_in(address, session.clone(), Some(&session)).await;
            // Das neue Passwort gilt dann trotzdem. Die nächste Frage versucht das
            // Anmelden noch einmal.
            if is_question {
                result?;
            }
        }
        Ok(reply.answer)
    }

    /// Schickt einen Teil einer Datei an den Server.
    pub async fn send_bytes(&self, path: &str, bytes: Vec<u8>) -> Result<ServerAnswer, AppError> {
        let (address, session) = self.signed_in_server().await?;
        self.0
            .http
            .send_bytes(&address, &session, path, bytes)
            .await
    }

    /// Lädt eine Datei an einer Chat-Nachricht, damit die Oberfläche sie zeigen kann.
    pub async fn attachment(&self, message: Id, number: usize) -> Result<Vec<u8>, AppError> {
        if let Some(copy) = self.own_attachment(message, number).await? {
            if copy.content.size > LARGEST_SHOWN as u64 {
                return Err(AppError::InvalidRequest);
            }
            return tokio::fs::read(copy.path).await.map_err(AppError::Folder);
        }
        if let Some((files, file)) = self.lan_attachment(message, number).await? {
            if file.content().size > LARGEST_SHOWN as u64 {
                return Err(AppError::InvalidRequest);
            }
            let reading = files.open_whole(&file).await;
            if let Some(reading) = self.unless_bridged(reading).await? {
                return reading.read_all().await;
            }
        }
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let show = ContentPurpose::Show;
        let response = http.attachment(&address, &session, message, number, show);
        read_content(response.await?, LARGEST_SHOWN).await
    }

    /// Lädt einen Teil des 3D-Modells mit der Prüfsumme `hash`.
    pub async fn model_part(
        &self,
        project: Id,
        hash: &str,
        range: Range<u64>,
    ) -> Result<Vec<u8>, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        http.model_part(&address, &session, project, hash, range)
            .await
    }

    /// Speichert eine Datei an einer Chat-Nachricht in `folder` und liefert ihren
    /// Namen dort. Vorhandene Dateien bleiben, wie sie sind.
    pub async fn save_attachment(
        &self,
        message: Id,
        number: usize,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        if let Some(copy) = self.own_attachment(message, number).await? {
            return download::save_copy(&copy.path, folder, name).await;
        }
        if let Some((files, file)) = self.lan_attachment(message, number).await? {
            file.check_download()?;
            let reading = files.open_whole(&file).await;
            if let Some(reading) = self.unless_bridged(reading).await? {
                return download::save_reading(reading, folder, name).await;
            }
        }
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let save = ContentPurpose::Save;
        let response = http.attachment(&address, &session, message, number, save);
        download::save(response.await?, folder, name).await
    }

    /// Der Inhalt einer Datei aus einem Projekt, um sie zu zeigen. Ohne `version`
    /// ist es die geltende Fassung.
    pub async fn file_content(
        &self,
        file: ObjectRef,
        version: Option<Id>,
    ) -> Result<Vec<u8>, AppError> {
        if let Some(copy) = self.copy_here(file, version).await? {
            if copy.content.size > LARGEST_COMPARED as u64 {
                return Err(AppError::InvalidRequest);
            }
            return tokio::fs::read(copy.path).await.map_err(AppError::Folder);
        }
        if version.is_none()
            && let Some((files, file)) = self.lan_file(file).await?
        {
            if file.content().size > LARGEST_COMPARED as u64 {
                return Err(AppError::InvalidRequest);
            }
            let reading = files.open_whole(&file).await;
            if let Some(reading) = self.unless_bridged(reading).await? {
                return reading.read_all().await;
            }
        }
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let response = http.file(&address, &session, file, version, ContentPurpose::Show);
        read_content(response.await?, LARGEST_COMPARED).await
    }

    /// Der Inhalt einer Datei, wenn er gerade von diesem Rechner kommt und nicht vom
    /// Server. Mit Konto siehe [`OfflineFiles::instead_of_server`].
    pub(crate) async fn copy_here(
        &self,
        file: ObjectRef,
        version: Option<Id>,
    ) -> Result<Option<Copy>, AppError> {
        {
            let current = self.0.current.read().await;
            if let Some(online) = &current.online {
                if version.is_some() {
                    return Ok(None);
                }
                if let Some(copy) = online.offline_files.instead_of_server(file) {
                    return Ok(Some(copy));
                }
                if GdtfFile::is_in_library(file) {
                    return online.new_files.own_gdtf(file).await;
                }
                return online.new_files.own_copy(file).await;
            }
            if current.saved != Saved::Local {
                return Ok(None);
            }
        }
        let state = self.0.local.current(&Person::default()).await?;
        let node = FileNode::find_with_deleted(&state.current, file);
        let node = node.ok_or(AppError::NoAttachment)?;
        let content = match (version, node.kind) {
            (Some(version), _) => {
                let mut changes = state.history.iter().map(|(change, _)| change);
                let change = changes.find(|change| change.id == version && change.object == file);
                change.and_then(FileContent::of_change)
            }
            (None, NodeKind::File(content)) => content,
            (None, NodeKind::Folder) => None,
        };
        let content = content.ok_or(AppError::NoAttachment)?;
        let stored = self.0.local_files.find(content).await?;
        Ok(Some(Copy {
            path: stored.ok_or(AppError::HandedOver)?.path(),
            name: node.name,
            content,
        }))
    }

    /// Nimmt ohne Hauptserver einen Teil einer Datei auf, siehe [`LocalFiles::add`]. In den
    /// Verlauf trägt sie die Oberfläche danach selbst ein. Mit Konto bringt die App den
    /// Inhalt später zum Hauptserver.
    pub async fn add_file_part(
        &self,
        content: FileContent,
        offset: u64,
        part: Vec<u8>,
    ) -> Result<u64, AppError> {
        // Bis das geschrieben ist, soll niemand das Konto wechseln.
        let current = self.0.current.read().await;
        if let Some(online) = &current.online {
            return online.new_files.add_own(content, offset, part).await;
        }
        if current.saved != Saved::Local {
            return Err(AppError::InvalidRequest);
        }
        self.0.local_files.add(content, offset, part).await
    }

    /// Wartet, bis sich bei den Dateien aus übernommenen Projekten seit `seen` etwas
    /// geändert hat. Bei 0 kommt die Antwort sofort.
    pub async fn handed_files(&self, seen: u64) -> Result<ep_json::HandedFiles, AppError> {
        let account = self.account().await?;
        Ok(self.0.handed_files.overview(account, seen).await)
    }

    /// Lädt eine übernommene Datei nach einem Fehler noch einmal hoch.
    pub async fn send_handed_file(&self, file: ObjectRef) -> Result<(), AppError> {
        self.0.handed_files.retry(self.account().await?, file)
    }

    /// Siehe [`HandedFiles::keep_here`].
    pub async fn keep_handed_file(&self, file: ObjectRef) -> Result<(), AppError> {
        self.0.handed_files.keep_here(self.account().await?, file)
    }

    async fn account(&self) -> Result<Id, AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        Ok(online.workspace.author)
    }

    /// Die Datei am temporären Server, wenn sie gerade von dort kommen soll. Mit `None`
    /// geht die Anfrage wie sonst an den Hauptserver.
    pub(crate) async fn lan_file(
        &self,
        file: ObjectRef,
    ) -> Result<Option<(Arc<LanFiles>, LanFile)>, AppError> {
        let Some(files) = self.files_at_pc().await else {
            return Ok(None);
        };
        let Some(found) = files.find(file).await else {
            return Ok(None);
        };
        let found = self.unless_bridged(found).await?;
        Ok(found.map(|found| (files, found)))
    }

    /// Wie [`Self::lan_file`], für eine Datei an einer Chat-Nachricht.
    pub(crate) async fn lan_attachment(
        &self,
        message: Id,
        number: usize,
    ) -> Result<Option<(Arc<LanFiles>, LanFile)>, AppError> {
        let Some(files) = self.files_at_pc().await else {
            return Ok(None);
        };
        let found = files.find_attachment(message, number).await?;
        Ok(found.map(|found| (files, found)))
    }

    /// Die Dateien am temporären Server, wenn sie gerade nicht vom Hauptserver kommen.
    async fn files_at_pc(&self) -> Option<Arc<LanFiles>> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref()?;
        let is_online = offline_files::may_load(&online.sync.status().borrow());
        (!is_online).then(|| Arc::clone(&online.lan_files))
    }

    /// Eine Datei an einer Chat-Nachricht, die von diesem Gerät kommt und die der
    /// Hauptserver noch nicht hat.
    pub(crate) async fn own_attachment(
        &self,
        message: Id,
        number: usize,
    ) -> Result<Option<Copy>, AppError> {
        let current = self.0.current.read().await;
        match &current.online {
            Some(online) => online.new_files.own_attachment(message, number).await,
            None => Ok(None),
        }
    }

    /// Klappt es am temporären Server nicht, kommen kleine Dateien vielleicht noch über
    /// das Gerät einer anderen Person vom Hauptserver. Dann steht hier `None`.
    pub(crate) async fn unless_bridged<T>(
        &self,
        result: Result<T, AppError>,
    ) -> Result<Option<T>, AppError> {
        let error = match result {
            Ok(found) => return Ok(Some(found)),
            Err(error) => error,
        };
        let current = self.0.current.read().await;
        let is_bridged = current.online.as_ref().is_some_and(|online| {
            let status = online.sync.status();
            matches!(status.borrow().link, client::Link::Online)
        });
        if is_bridged { Ok(None) } else { Err(error) }
    }

    /// Wartet, bis sich bei den behaltenen Dateien seit `seen` etwas geändert hat. Bei 0
    /// kommt die Antwort sofort.
    pub async fn offline_files(&self, seen: u64) -> Result<ep_json::OfflineFiles, AppError> {
        let watcher = {
            let current = self.0.current.read().await;
            let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
            online.offline_files.watch()
        };
        watcher.overview(seen).await.ok_or(AppError::NotSignedIn)
    }

    /// Behält eine Datei oder einen Ordner für die Zeit ohne Verbindung oder hört damit
    /// auf. Dann ist auch die Kopie gleich weg.
    pub async fn keep_offline(&self, object: ObjectRef, keep: bool) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        online.offline_files.mark(object, keep)
    }

    /// Siehe [`Http::media_part`].
    pub(crate) async fn media_part(
        &self,
        file: MediaFile,
        first: u64,
        last: u64,
    ) -> Result<reqwest::Response, AppError> {
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        http.media_part(&address, &session, file, first, last).await
    }

    /// Speichert eine Datei aus einem Projekt, sonst wie [`Self::file_content`] und
    /// [`Self::save_attachment`].
    pub async fn save_file(
        &self,
        file: ObjectRef,
        version: Option<Id>,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        if let Some(copy) = self.copy_here(file, version).await? {
            return download::save_copy(&copy.path, folder, name).await;
        }
        if version.is_none()
            && let Some((files, file)) = self.lan_file(file).await?
        {
            file.check_download()?;
            let reading = files.open_whole(&file).await;
            if let Some(reading) = self.unless_bridged(reading).await? {
                return download::save_reading(reading, folder, name).await;
            }
        }
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let response = http.file(&address, &session, file, version, ContentPurpose::Save);
        download::save(response.await?, folder, name).await
    }

    /// Speichert etwas, das die Oberfläche schon hat, sonst wie
    /// [`Self::save_attachment`].
    pub async fn save_bytes(
        &self,
        content: &[u8],
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        download::save_bytes(content, folder, name).await
    }

    /// Speichert eine Version eines Plugins, sonst wie [`Self::save_attachment`]. Ohne
    /// `file` alle Dateien als Archiv.
    pub async fn save_plugin_version(
        &self,
        plugin: Id,
        version: Id,
        file: Option<usize>,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        if let Some(wanted) = self.new_plugin_files(plugin, version, file).await? {
            let saved = match file {
                Some(_) => wanted.save_first(folder, name).await,
                None => wanted.save_archive(folder, name).await,
            };
            if let Some(saved) = self.unless_bridged(saved).await? {
                return Ok(saved);
            }
        }
        let (address, session) = self.signed_in_server().await?;
        let http = &self.0.http;
        let response = http.plugin_version(&address, &session, plugin, version, file);
        download::save(response.await?, folder, name).await
    }

    /// Lädt ein Bild von der Seite eines Plugins, damit die Oberfläche es zeigen kann.
    pub async fn plugin_image(&self, plugin: Id, image: ContentHash) -> Result<Vec<u8>, AppError> {
        if let Some(wanted) = self.new_plugin_image(plugin, image).await? {
            let shown = wanted.read_first().await;
            if let Some(shown) = self.unless_bridged(shown).await? {
                return Ok(shown);
            }
        }
        let (address, session) = self.signed_in_server().await?;
        let response = self.0.http.plugin_image(&address, &session, plugin, image);
        read_content(response.await?, PluginImage::MAX_BYTES as usize).await
    }

    /// Der Server, mit dem die App gerade arbeitet, und die Anmeldung dort.
    pub(crate) async fn signed_in_server(&self) -> Result<(String, String), AppError> {
        let current = self.0.current.read().await;
        let address = current.addresses().into_iter().next();
        match (&current.saved, address) {
            (
                Saved::Server {
                    login: Some(login), ..
                },
                Some(address),
            ) => Ok((address, login.session.clone())),
            _ => Err(AppError::NotSignedIn),
        }
    }

    /// `account` ist das Konto, mit dem die Oberfläche rechnet, bei allen
    /// Funktionen für Daten. So landet nach einem Wechsel nichts beim falschen.
    pub async fn load(&self, account: Option<Id>) -> Result<Answer, AppError> {
        let current = self.0.current.read().await;
        let (workspace, person, _) = self.0.workspace(&current, account)?;
        workspace.load(&person).await
    }

    /// Siehe [`Workspace::write`].
    pub async fn write(
        &self,
        account: Option<Id>,
        request: WriteRequest,
    ) -> Result<Answer, AppError> {
        let current = self.0.current.read().await;
        let (workspace, person, now) = self.0.workspace(&current, account)?;
        let answer = workspace.write(request, now, &person).await?;
        current.wake();
        Ok(answer)
    }

    /// Siehe [`Workspace::decide`].
    pub async fn decide(
        &self,
        account: Option<Id>,
        request: DecideRequest,
    ) -> Result<Answer, AppError> {
        let current = self.0.current.read().await;
        let (workspace, person, now) = self.0.workspace(&current, account)?;
        let answer = workspace.decide(request, now, &person).await?;
        current.wake();
        Ok(answer)
    }

    /// Löscht eine eigene Entscheidung, die nicht gilt. `decision` ist wie von
    /// [`ep_json::encode_decision`].
    pub async fn discard_rejected(
        &self,
        account: Option<Id>,
        decision: &str,
    ) -> Result<(), AppError> {
        let decision = decode_decision(decision).ok_or(AppError::InvalidRequest)?;
        let current = self.0.current.read().await;
        let (workspace, person, _) = self.0.workspace(&current, account)?;
        workspace
            .discard_rejected(&decision.decision, &person)
            .await
    }

    /// Löscht abgelehnte Änderungen.
    pub async fn discard_refused(
        &self,
        account: Option<Id>,
        changes: &BTreeSet<Id>,
    ) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let (workspace, ..) = self.0.workspace(&current, account)?;
        workspace.discard_refused(changes).await
    }

    /// Gleicht ab jetzt mit dem Server ab, der gerade antwortet. Nur aufrufen,
    /// wenn die Person das ausdrücklich bestätigt.
    pub async fn trust_new_server(&self) -> Result<(), AppError> {
        let mut current = self.0.current.write().await;
        let Current {
            saved:
                Saved::Server {
                    address,
                    login: Some(login),
                    ..
                },
            online: Some(online),
            ..
        } = &mut *current
        else {
            return Err(AppError::InvalidRequest);
        };
        online.workspace.store.forget_main_server().await?;
        // Sonst arbeiteten gleich zwei im selben Ordner.
        online.stop_loading().await;
        // Was gerade geteilt wird, hat mit dem Abgleich nichts zu tun.
        let sharing = Some(Arc::clone(&online.sharing));
        *online = self
            .0
            .go_online(vec![address.clone()], login, sharing)
            .await?;
        self.0.announce(false);
        Ok(())
    }

    /// Wie es um den temporären Server steht. `None`, solange niemand angemeldet
    /// ist. Ändert sich etwas, meldet das auch [`Self::overview`].
    pub async fn temp_server(&self) -> Option<TempServerOverview> {
        let current = self.0.current.read().await;
        current.online.as_ref().map(|o| o.temp_server.overview())
    }

    /// Entscheidet, ob ein Gerät an diesem PC hereindarf. Das und
    /// [`Self::kick_all_devices`] darf, wer hier am PC sitzt.
    pub async fn decide_device(
        &self,
        device: Id,
        decision: DeviceDecision,
    ) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| temp_server.decide(device, decision))
            .await
    }

    /// Lässt am temporären Server einen Browser herein oder schickt ihn weg.
    pub async fn decide_browser(
        &self,
        browser: Id,
        decision: DeviceDecision,
    ) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| temp_server.decide_browser(browser, decision))
            .await
    }

    /// Trennt alle, auch Browser. Wer wieder herein will, muss neu anfragen.
    pub async fn kick_all_devices(&self) -> Result<(), AppError> {
        self.at_temp_server(TempServer::kick_all).await
    }

    /// Dürfen andere Geräte den Hauptserver über dieses erreichen? Das fragt die
    /// Oberfläche immer zuerst die Person, denn es kostet ihr Datenvolumen. Nur der
    /// festgelegte PC tut es ungefragt, bis die Person es hier beendet.
    pub async fn allow_bridge(&self, allowed: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| {
            temp_server.allow_bridge(allowed);
            Ok(())
        })
        .await
    }

    /// Darf ein anderes Gerät diesen Tempshare über dieses online anbieten? Auch das kostet
    /// Datenvolumen, darum entscheidet die Person über jeden einzelnen.
    pub async fn allow_share(&self, device: Id, share: Id, allowed: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| {
            temp_server.allow_share(device, share, allowed);
            Ok(())
        })
        .await
    }

    /// Dürfen Browser im selben Netz den Hauptserver über diesen PC erreichen?
    pub async fn allow_browser_way(&self, allowed: bool) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| temp_server.allow_browser_way(allowed))
            .await
    }

    /// Fragt den temporären Server noch einmal, etwa nach einer Ablehnung. Nur
    /// aufrufen, wenn die Person das möchte.
    pub async fn ask_temp_server(&self) -> Result<(), AppError> {
        self.at_temp_server(|temp_server| {
            temp_server.ask();
            Ok(())
        })
        .await
    }

    async fn at_temp_server(
        &self,
        act: impl FnOnce(&TempServer) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        act(&online.temp_server)
    }

    /// Was ohne Server auf diesem Rechner liegt.
    pub async fn load_local(&self) -> Result<Answer, AppError> {
        self.0.local.load(&Person::default()).await
    }

    /// Übergibt ausgewählte Projekte dieses Rechners an das angemeldete Konto.
    ///
    /// Danach stehen sie hier unter den gelöschten. Dateien laden danach nach und nach
    /// hoch, siehe [`HandedFiles`]. Bricht es dazwischen ab, sind sie an beiden Stellen,
    /// und ein zweiter Versuch legt nichts doppelt an.
    pub async fn hand_over(&self, projects: &BTreeSet<Id>) -> Result<(), AppError> {
        let current = self.0.current.read().await;
        let (Some(online), Some(login)) = (&current.online, current.login()) else {
            return Err(AppError::InvalidRequest);
        };
        let local = &self.0.local;
        loop {
            let account = online.workspace.author;
            let changes = local.for_target(projects, &online.workspace).await?;
            let separated = separate_files(changes, &self.0.handed_files.waiting(account));
            for change in &separated.at_once {
                let is_stock = change.object == StockItem::object(change.object.object);
                let area = if is_stock {
                    Area::Material
                } else {
                    Area::Projects
                };
                // Sonst lehnte der Server sie erst ab, wenn sie hier weg sind. Und
                // ohne das Recht zu lesen sähe die Person sie danach nie wieder.
                for needed in [area.write(), area.read()] {
                    if !login.account.may(needed) {
                        return Err(AppError::MissingPermission(needed));
                    }
                }
            }
            // Zuerst, sonst fehlten die Dateien nach einem Absturz im Konto.
            self.0.handed_files.add(account, &separated.files).await?;
            online.workspace.take(separated.at_once).await?;
            current.wake();
            let mut known = online.workspace.known_ids().await?;
            known.extend(self.0.handed_files.waiting_changes(account));
            let is_known = |id| known.contains(&id);
            // Kam inzwischen etwas dazu, geht auch das noch mit.
            if local
                .remove_projects(projects, is_known, local_time())
                .await?
            {
                break;
            }
        }
        self.0.announce(true);
        Ok(())
    }

    /// Wartet, bis sich beim Teilen seit `seen` etwas geändert hat. Bei 0 kommt
    /// die Antwort sofort.
    pub async fn shares(&self, seen: u64) -> Result<ShareOverview, AppError> {
        let mut overview = self.sharing(ShareClient::overview).await?;
        // Scheitert, sobald sich die Person abmeldet.
        let now = overview.wait_for(|now| now.version != seen).await;
        now.map(|now| now.clone())
            .map_err(|_| AppError::NotSignedIn)
    }

    /// Merkt sich, was die Person im Fenster des Systems ausgewählt hat. Die
    /// Oberfläche erfährt nur Namen und Größen und kann nur das teilen.
    pub async fn choose_files(&self, paths: Vec<PathBuf>) -> Result<ChosenFiles, AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        Ok(online.sharing.shares.choose(paths).await?)
    }

    /// Teilt die Auswahl `chosen`, siehe [`ChosenFiles::id`].
    pub async fn share(
        &self,
        chosen: &str,
        password: Option<String>,
        duration: Duration,
    ) -> Result<temp_share::Link, AppError> {
        Ok(self
            .sharing(|shares| shares.share(chosen, password, duration))
            .await??)
    }

    pub async fn extend_share(
        &self,
        link: temp_share::Link,
        duration: Duration,
    ) -> Result<(), AppError> {
        self.sharing(|shares| shares.extend(link, duration)).await
    }

    /// Bittet darum, einen Tempshare über ein anderes Gerät online anbieten zu dürfen.
    pub async fn offer_online(&self, link: temp_share::Link) -> Result<(), AppError> {
        self.sharing(|shares| shares.ask_online(link)).await
    }

    /// Beendet das Teilen, falls es noch läuft, und nimmt es aus der Liste.
    pub async fn end_share(&self, link: temp_share::Link) -> Result<(), AppError> {
        self.sharing(|shares| shares.remove(link)).await
    }

    /// Bräche beim Beenden der App etwas ab?
    pub fn is_sharing(&self) -> bool {
        self.0
            .sharing()
            .is_some_and(|sharing| sharing.shares.is_busy())
    }

    /// Lädt gerade jemand etwas von diesem Rechner oder über ihn, oder kommt hier etwas an?
    pub async fn is_loading(&self) -> bool {
        if self.0.receiver.is_loading() {
            return true;
        }
        let current = self.0.current.read().await;
        let online = current.online.as_ref();
        online.is_some_and(|online| {
            online.sharing.shares.is_loading() || online.temp_server.is_loading()
        })
    }

    /// Siehe [`ShareClient::ask_to_close`].
    pub fn ask_to_close(&self, asks: bool) -> bool {
        self.0
            .sharing()
            .is_some_and(|sharing| sharing.shares.ask_to_close(asks))
    }

    /// Siehe [`Receiver::overview`]. Alles zum Empfangen geht ohne Konto und gehört
    /// deshalb zum Rechner.
    pub async fn received(&self, seen: u64, downloads: &Path) -> Received {
        self.0.receiver.overview(seen, downloads).await
    }

    /// Siehe [`Receiver::use_folder`].
    pub fn receive_into(&self, folder: PathBuf) -> Result<(), AppError> {
        self.0.receiver.use_folder(folder)
    }

    /// Siehe [`Receiver::receive`].
    pub async fn receive(
        &self,
        request: ReceiveRequest,
        downloads: &Path,
    ) -> Result<ReceiveAnswer, AppError> {
        self.0.receiver.receive(request, downloads).await
    }

    /// Siehe [`Receiver::act`].
    pub async fn act_on_received(&self, id: &str, action: ReceivedAction) -> Result<(), AppError> {
        self.0.receiver.act(id, action).await
    }

    async fn sharing<T>(&self, use_it: impl FnOnce(&ShareClient) -> T) -> Result<T, AppError> {
        let current = self.0.current.read().await;
        let online = current.online.as_ref().ok_or(AppError::NotSignedIn)?;
        Ok(use_it(&online.sharing.shares))
    }
}

impl Current {
    fn login(&self) -> Option<&Login> {
        match &self.saved {
            Saved::Server { login, .. } => login.as_deref(),
            _ => None,
        }
    }

    /// Dieselbe Wahl ohne Anmeldung.
    fn signed_out(&self) -> Saved {
        let mut saved = self.saved.clone();
        if let Saved::Server { login, .. } = &mut saved {
            *login = None;
        }
        saved
    }

    /// Wohin Anfragen gehen. Mit laufendem Abgleich genau zu dem Server, mit dem er
    /// arbeitet, sonst zum ersten, der antwortet.
    fn addresses(&self) -> Vec<String> {
        match &self.online {
            Some(online) => vec![online.sync.status().borrow().address.clone()],
            None => self.saved.addresses(),
        }
    }

    /// Danach schreibt niemand mehr in die Ordner mit den Dateien.
    async fn stop_loading(&mut self) {
        if let Some(online) = &mut self.online {
            online.stop_loading().await;
        }
    }

    fn wake(&self) {
        if let Some(online) = &self.online {
            online.sync.wake();
        }
    }

    fn place(&self) -> Place {
        let (address, servers, login) = match &self.saved {
            Saved::Undecided => return Place::Undecided,
            Saved::Local => return Place::Local,
            Saved::Server {
                address,
                servers,
                login,
            } => (address, servers, login),
        };
        let (Some(login), Some(online)) = (login, &self.online) else {
            return Place::SignedOut {
                server: address.clone(),
                servers: servers.clone(),
            };
        };
        // Eine Kopie, denn `borrow` hält den Abgleich an. Holt dieser Faden den Zustand
        // dabei ein zweites Mal, wartet er vielleicht für immer.
        let status = online.sync.status().borrow().clone();
        let (link, problem) = describe(&status);
        Place::SignedIn {
            server: status.address,
            servers: status.servers,
            is_provisional: status.is_provisional,
            on_second: status.on_second.iter().map(Id::to_string).collect(),
            id: login.account.id.clone(),
            name: login.account.name.clone(),
            is_admin: login.account.is_admin,
            permissions: login.account.permissions.clone(),
            projects: login.account.projects.clone(),
            link,
            problem,
            temp_server: Box::new(online.temp_server.overview().into()),
        }
    }
}

impl Shared {
    fn announce(&self, has_new_data: bool) {
        self.changes.send_modify(|counters| {
            counters.version += 1;
            counters.data += u64::from(has_new_data);
        });
    }

    /// `None`, solange niemand angemeldet ist.
    fn sharing(&self) -> Option<Arc<Sharing>> {
        let sharing = &self.sharing;
        sharing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
    }

    fn replace(
        &self,
        current: &mut Current,
        saved: Saved,
        online: Option<Online>,
    ) -> Result<(), AppError> {
        saved.save(&self.folder)?;
        *current = Current {
            saved,
            online,
            unfinished: None,
        };
        self.announce(true);
        Ok(())
    }

    fn workspace<'a>(
        &'a self,
        current: &'a Current,
        account: Option<Id>,
    ) -> Result<(&'a Workspace, Person, WallTime), AppError> {
        match (&current.online, current.login()) {
            (Some(online), Some(login)) if account == Some(online.workspace.author) => {
                Ok((&online.workspace, login.account.person(), online.now()))
            }
            (None, _) if account.is_none() => Ok((&self.local, Person::default(), local_time())),
            _ => Err(AppError::OtherAccount),
        }
    }

    /// Öffnet den Speicher des Kontos und beginnt den Abgleich.
    ///
    /// `addresses` sind alle bekannten. Mit der ersten beginnt er. `sharing` läuft
    /// weiter, falls es das schon gibt.
    async fn go_online(
        self: &Arc<Self>,
        addresses: Vec<String>,
        login: &Login,
        sharing: Option<Arc<Sharing>>,
    ) -> Result<Online, AppError> {
        let author = login.account.id().ok_or(AppError::NoPlanner)?;
        let store = open_store(&self.folder, &account_database(author)).await?;
        let key = device_key(&store).await?;
        let device = key.public().id();
        let first = addresses.first().ok_or(AppError::InvalidRequest)?;
        let sharing = match sharing {
            Some(sharing) => sharing,
            None => {
                let way = Arc::new(self.way.clone());
                let shares = ShareClient::start_over(first, login.session.clone(), way)?;
                let network = Arc::clone(&self.network);
                let name = login.account.name.clone();
                let direct = DirectShare::start(shares.direct(), network, author, name);
                Arc::new(Sharing { shares, direct })
            }
        };
        *self.sharing.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&sharing);
        let settings = Settings {
            addresses,
            session: login.session.clone(),
            times: self.times,
        };
        let (detour, bridge) = watch::channel(None);
        let ways = Ways {
            direct: self.network.way(),
            detour: bridge.clone(),
        };
        let sync = SyncClient::start_over(store.clone(), settings, ways).await?;
        // Erst jetzt, denn ohne neuen Abgleich gilt der bisherige Umweg weiter.
        self.way.follow(bridge);
        let (small_files, bridge) = watch::channel(None);
        self.way.follow_for_files(bridge, sync.status());
        let new_files = NewFiles::new(
            &self.folder,
            store.clone(),
            device,
            author,
            self.disk_reserve,
        );
        let new_files = Arc::new(new_files);
        let lan_files = LanFiles::load(
            &self.folder,
            store.clone(),
            author,
            sync.status(),
            Arc::clone(&new_files),
        );
        let lan_files = Arc::new(lan_files);
        lan_files.read_pass().await?;
        let shared = Arc::downgrade(self);
        let temp_server = TempServer::start(Setup {
            store: store.clone(),
            key,
            account: author,
            main_server: sync.status(),
            network: Arc::clone(&self.network),
            detour,
            small_files,
            http: self.http.clone(),
            lan_files: Arc::clone(&lan_files),
            stock: StockFolder::of(&self.folder, author),
            new_files: Arc::clone(&new_files),
            times: self.times,
            website: self.website.clone(),
            shares: sharing.shares.at_temp_server(),
            guest_shares: sharing.direct.guests(),
            file: self.folder.join(format!("lokale-geraete-{author}.json")),
            browsers_file: self.folder.join(format!("lokale-browser-{author}.json")),
            browser_way_file: self.folder.join(format!("browser-weg-{author}.json")),
            on_change: Box::new(move |has_new_data| {
                if let Some(shared) = shared.upgrade() {
                    shared.announce(has_new_data);
                }
            }),
        });
        let workspace = Workspace {
            store,
            device,
            author,
            lan_files: Some(Arc::clone(&lan_files)),
        };
        let offline_files = offline_files::Setup {
            workspace: workspace.clone(),
            account: login.account.clone(),
            http: self.http.clone(),
            session: login.session.clone(),
            status: sync.status(),
            lan_files: Arc::clone(&lan_files),
        };
        let offline_files = OfflineFiles::start(&self.folder, offline_files).await?;
        let lan_stock = LanStock::start(
            &self.folder,
            lan_stock::Setup {
                store: workspace.store.clone(),
                account: author,
                http: self.http.clone(),
                session: login.session.clone(),
                status: sync.status(),
                disk_reserve: self.disk_reserve,
            },
        );
        let main_server = || MainServer {
            http: self.http.clone(),
            session: login.session.clone(),
            status: sync.status(),
        };
        let files = Arc::clone(&lan_files);
        let sending = Arc::clone(&new_files).start(main_server(), move || files.is_pc());
        let shared = Arc::downgrade(self);
        let handing = self.handed_files.start(Target {
            workspace: workspace.clone(),
            server: main_server(),
            on_change: Box::new(move || {
                if let Some(shared) = shared.upgrade() {
                    shared.announce(true);
                }
            }),
        });
        let watching = tokio::spawn(watch_sync(
            Arc::downgrade(self),
            workspace.clone(),
            sync.status(),
            self.http.clone(),
            login.session.clone(),
            Arc::clone(&lan_files),
            lan_stock.check(),
        ));
        Ok(Online {
            workspace,
            sync,
            sharing,
            temp_server,
            offline_files,
            lan_stock,
            lan_files,
            new_files,
            sending,
            handing,
            watching,
        })
    }

    /// Merkt sich beide Hauptserver für die Zeit, in der niemand angemeldet ist.
    async fn save_servers(&self, session: &str, new: &[String]) {
        let mut current = self.current.write().await;
        if current.login().is_none_or(|login| login.session != session) {
            return;
        }
        if let Saved::Server { servers, .. } = &mut current.saved
            && servers != new
        {
            *servers = new.to_vec();
            // Klappt es nicht, stehen sie weiter in der Serverliste des Kontos.
            let _ = current.saved.save(&self.folder);
        }
    }

    /// Übernimmt neue Rechte und Namen des Kontos, das mit `session` angemeldet ist.
    async fn update_account(&self, session: &str, new: SavedAccount) {
        let mut current = self.current.write().await;
        let Saved::Server {
            login: Some(login), ..
        } = &mut current.saved
        else {
            return;
        };
        // Inzwischen kann sich jemand anderes angemeldet haben.
        if login.session != session || login.account.id != new.id || login.account == new {
            return;
        }
        login.account = new.clone();
        // Klappt es nicht, fragt die App beim nächsten Start einfach neu.
        let _ = current.saved.save(&self.folder);
        if let Some(online) = &current.online {
            online.offline_files.use_account(new);
        }
        self.announce(true);
    }
}

/// Kein Netz zu haben, ist kein Fehler und braucht keine Erklärung.
fn describe(status: &Status) -> (Link, Option<String>) {
    match &status.link {
        client::Link::Connecting => (Link::Connecting, None),
        // Fast alles außer dem Abgleich wartet dann. Was die Oberfläche dazu sagt, steht in
        // `BridgeState`, und welche Dateien trotzdem gehen, in `TempServer::file_limit`.
        client::Link::Online if status.is_sync_only => (Link::Offline, None),
        client::Link::Online => (Link::Online, None),
        client::Link::Offline(problem) | client::Link::Stopped(problem) => match &**problem {
            Problem::Unreachable(_) | Problem::Lost => (Link::Offline, None),
            Problem::NotSignedIn | Problem::Fault(Fault::NotSignedIn) => (Link::Expired, None),
            // Das kann nur Server 2 sein. Mit Server 1 geht es weiter wie bisher.
            Problem::OtherServer if matches!(status.link, client::Link::Offline(_)) => {
                (Link::Offline, None)
            }
            Problem::OtherServer => (Link::OtherServer, None),
            problem => (Link::Failing, Some(format!("{problem}."))),
        },
    }
}

/// Wer nur `planer.example.com` eintippt, meint die verschlüsselte Adresse.
fn with_scheme(text: &str) -> String {
    let text = text.trim();
    if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    }
}

/// Löscht, was die App für andere Konten als `signed_in` auf dieses Gerät geladen hat.
async fn delete_files_except(folder: &Path, signed_in: Option<Id>) {
    offline_files::delete_copies_except(folder, signed_in).await;
    lan_stock::delete_stock_except(folder, signed_in).await;
    delete_lists_except(folder, signed_in);
    // Eigenes wartet dort weiter auf den Hauptserver, auch nach dem Abmelden.
    new_files::delete_foreign_except(folder, signed_in).await;
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// Mit Anmeldung bei einem Server, der nicht antwortet.
    async fn signed_in(folder: &TempDir) -> Backend {
        let account = Id::from_u128(7);
        let saved = serde_json::json!({ "Server": {
            "address": "http://127.0.0.1:9",
            "login": {
                "session": "cookie=erfunden",
                "account": {
                    "id": account.to_string(),
                    "name": "Kim",
                    "is_admin": false,
                    "permissions": [],
                    "names": {},
                },
            },
        }});
        std::fs::write(folder.path().join("verbindung.json"), saved.to_string()).unwrap();
        Backend::open(folder.path(), WebFiles::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn window_can_close_while_the_account_changes() {
        let folder = TempDir::new().unwrap();
        let backend = signed_in(&folder).await;
        // So lange wie ein Wechsel des Kontos.
        let mut current = backend.0.current.write().await;
        assert!(!backend.is_sharing());
        assert!(!backend.ask_to_close(true));
        assert!(backend.ask_to_close(true));
        // Danach gibt es nichts mehr, was abbräche.
        current.online = None;
        assert!(!backend.ask_to_close(true));
    }
}
