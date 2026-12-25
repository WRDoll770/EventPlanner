//! Dateien der Projekte vom temporären Server, solange kein Hauptserver da ist.
//!
//! Vorher holt sich jede App vom Hauptserver ihre Dateilisten mit den Schlüsseln. Auch am
//! festgelegten PC selbst geht eine Datei nur damit auf. Den Ablauf beschreibt
//! `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    fmt, fs,
    future::pending,
    io::{self, SeekFrom},
    net::SocketAddr,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ep_core::{
    Action, Attachment, ChatMessage, DevicePass, FileContent, FileNode, GdtfFile, Id, LanAccess,
    LanFileChanges, LanPlace, LanViewer, NodeKind, ObjectRef, Permission, WallTime, is_file_change,
};
use ep_discovery::{PcStream, join_for_files};
use ep_json::ServerRequest;
use ep_store::{SealedContent, Snapshot, Store};
use ep_sync::{
    ContentKey, FileListRequest, NewFileList, ProjectFileList, PublicKey, SecretKey, SignedPass,
    client::{Status, direct::Direct, lan::GuestFiles, trusted_servers},
    lan::EnvelopeId,
    lan_transfer::{self, Contents, LoadError, NoNewContent, Pieces},
};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt},
    sync::watch,
    time::{sleep, timeout},
};

use crate::{
    AppError,
    new_files::{NewFiles, PcContents, content_key, find_attachment},
    offline_files::private_folder,
    pass::device_proof,
    saved::write_private,
    server::Http,
    temp_server::corrected_time,
};

const PREFIX: &str = "dateilisten-";
const PIECE: u64 = 64 * 1024;
/// So lange darf der PC für das nächste Stück brauchen.
const PATIENCE: Duration = Duration::from_secs(30);
/// Nimmt der PC einen neuen Inhalt nicht, versucht es das Gerät danach noch einmal.
const GIVE_AGAIN: Duration = Duration::from_secs(20);

pub type Lists = BTreeMap<Id, Arc<NewFileList>>;

/// Was ein Konto über Dateien am temporären Server weiß, und der Weg dorthin.
pub struct LanFiles {
    store: Store,
    account: Id,
    folder: PathBuf,
    lists: watch::Sender<Lists>,
    /// Der eigene Ausweis. `None`, solange es keinen gibt.
    pass: Mutex<Option<DevicePass>>,
    new: Arc<NewFiles>,
    /// Siehe [`Store::has_collected`].
    has_collected: AtomicBool,
    /// Neue Inhalte, die der PC schon ganz hat. Bei Direktnachrichten stehen hier die
    /// verschlüsselten.
    given: watch::Sender<BTreeSet<FileContent>>,
    /// Nimmt der PC gerade nichts Neues, weil seine Festplatte zu voll ist?
    is_pc_full: watch::Sender<bool>,
    source: watch::Sender<Option<Source>>,
    main_server: watch::Receiver<Status>,
    /// Die letzte Verbindung zum PC. Ein Player fragt oft nacheinander.
    unused: Mutex<Option<Box<PcStream>>>,
}

/// Woher die Inhalte gerade kommen.
#[derive(Clone)]
pub enum Source {
    /// Dieser Rechner ist der temporäre Server.
    Here(Arc<PcContents>),
    Pc(Arc<PcDoor>),
}

/// Womit sich dieses Gerät am PC ausweist.
pub struct PcDoor {
    pub address: SocketAddr,
    pub key: SecretKey,
    pub pass: SignedPass,
    pub servers: Vec<PublicKey>,
    /// Kennt er neue und geänderte Dateien?
    pub takes_changes: bool,
    /// Kennt er Dateien im Chat der Projekte?
    pub takes_attachments: bool,
    /// Kennt er verschlüsselte Dateien aus Direktnachrichten?
    pub takes_direct_files: bool,
    /// Kennt er GDTF-Ablage und Plugins?
    pub takes_libraries: bool,
}

/// Ein neuer Inhalt auf dem Weg zum PC.
enum Parcel {
    Plain(LanPlace, FileContent),
    Sealed(Box<SealedContent>),
}

impl Parcel {
    /// So kommt er beim PC an.
    const fn content(&self) -> FileContent {
        match self {
            Self::Plain(_, content) => *content,
            Self::Sealed(one) => one.sealed,
        }
    }
}

impl Source {
    fn takes_changes(&self) -> bool {
        match self {
            Self::Here(_) => true,
            Self::Pc(door) => door.takes_changes,
        }
    }

    fn takes_attachments(&self) -> bool {
        match self {
            Self::Here(_) => true,
            Self::Pc(door) => door.takes_attachments,
        }
    }

    fn takes_direct_files(&self) -> bool {
        match self {
            Self::Here(_) => true,
            Self::Pc(door) => door.takes_direct_files,
        }
    }

    fn takes_libraries(&self) -> bool {
        match self {
            Self::Here(_) => true,
            Self::Pc(door) => door.takes_libraries,
        }
    }
}

/// Eine Datei, die gerade vom temporären Server kommen kann.
pub struct LanFile {
    pub name: String,
    kind: Kind,
}

enum Kind {
    /// Sie stammt vom Hauptserver und liegt verschlüsselt auf dem PC.
    Stocked {
        list: Arc<NewFileList>,
        key: ContentKey,
    },
    /// Sie kam seit dem Ausfall dazu.
    New {
        /// Gibt es nur für Dateien eines Projekts.
        list: Option<Arc<NewFileList>>,
        /// Die Datei, die Nachricht im Chat, die GDTF-Datei oder das Plugin.
        object: ObjectRef,
        content: FileContent,
        show_only: bool,
    },
    /// Sie hängt an einer Direktnachricht. Der PC kann sie nicht öffnen.
    Sealed {
        envelope: EnvelopeId,
        sealed: FileContent,
        key: ContentKey,
    },
}

impl LanFile {
    pub const fn content(&self) -> FileContent {
        match &self.kind {
            Kind::Stocked { key, .. } | Kind::Sealed { key, .. } => key.content,
            Kind::New { content, .. } => *content,
        }
    }

    /// Fehlt der Person „Dateien herunterladen“, darf die App sie nur zeigen.
    pub const fn check_download(&self) -> Result<(), AppError> {
        let show_only = match &self.kind {
            Kind::Stocked { key, .. } | Kind::Sealed { key, .. } => key.show_only,
            Kind::New { show_only, .. } => *show_only,
        };
        if show_only {
            return Err(AppError::MissingPermission(Permission::DownloadFiles));
        }
        Ok(())
    }
}

impl LanFile {
    async fn ask(&self, stream: &mut PcStream, range: &Range<u64>) -> Result<(), LoadError> {
        match &self.kind {
            Kind::Stocked { list, key } => lan_transfer::ask(stream, list, key, range).await,
            Kind::New {
                list: Some(list),
                object,
                content,
                ..
            } => lan_transfer::ask_new(stream, list, *object, *content, range).await,
            Kind::New {
                list: None,
                object,
                content,
                ..
            } if LanPlace::library_of(*object).is_some() => {
                lan_transfer::ask_library(stream, *object, *content, range).await
            }
            Kind::New {
                list: None,
                object,
                content,
                ..
            } => lan_transfer::ask_attachment(stream, object.object, *content, range).await,
            Kind::Sealed {
                envelope,
                sealed,
                key,
            } => lan_transfer::ask_sealed(stream, *envelope, *sealed, key, range).await,
        }
    }
}

impl fmt::Debug for LanFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanFiles").finish_non_exhaustive()
    }
}

impl LanFiles {
    /// Macht mit den Listen weiter, die in `data` liegen.
    pub fn load(
        data: &Path,
        store: Store,
        account: Id,
        main_server: watch::Receiver<Status>,
        new: Arc<NewFiles>,
    ) -> Self {
        let folder = data.join(format!("{PREFIX}{account}"));
        let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
        let lists = entries.filter_map(|entry| {
            // Unlesbares holt die App beim nächsten Mal neu.
            let text = fs::read_to_string(entry.path()).ok()?;
            let list: NewFileList = serde_json::from_str(&text).ok()?;
            Some((list.known.project(), Arc::new(list)))
        });
        Self {
            store,
            account,
            lists: watch::Sender::new(lists.collect()),
            pass: Mutex::default(),
            new,
            given: watch::Sender::default(),
            is_pc_full: watch::Sender::default(),
            folder,
            has_collected: AtomicBool::new(false),
            source: watch::Sender::new(None),
            main_server,
            unused: Mutex::default(),
        }
    }

    /// Liest den eigenen Ausweis, der gerade gespeichert ist.
    pub async fn read_pass(&self) -> Result<(), AppError> {
        let servers = trusted_servers(&self.store).await?;
        let pass = self.store.device_pass().await?;
        let pass = pass.and_then(|(content, signature)| {
            let pass = SignedPass { content, signature };
            pass.open_from(&servers).ok()
        });
        *self.pass() = pass.filter(|pass| pass.account == self.account);
        self.look_for_collected().await
    }

    async fn look_for_collected(&self) -> Result<(), AppError> {
        let has_collected = self.store.has_collected().await?;
        self.has_collected.store(has_collected, Ordering::Relaxed);
        Ok(())
    }

    /// Ab jetzt nimmt dieser PC auch an, was seine Person nicht sehen darf.
    pub async fn start_collecting(&self) -> Result<(), AppError> {
        self.store.start_collecting().await?;
        self.look_for_collected().await
    }

    fn pass(&self) -> MutexGuard<'_, Option<DevicePass>> {
        self.pass.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holt neue Listen vom Hauptserver und löscht, was nicht mehr gilt.
    pub async fn refresh(&self, http: &Http, address: &str, session: &str) -> Result<(), AppError> {
        self.read_pass().await?;
        if !self.is_pc() && !matches!(*self.source.borrow(), Some(Source::Here(_))) {
            self.store.finish_collecting(self.account).await?;
            self.look_for_collected().await?;
        }
        let Some(proof) = device_proof(&self.store, self.account).await? else {
            return Ok(());
        };
        let known = {
            let lists = self.lists.borrow();
            lists.values().map(|list| list.known.clone()).collect()
        };
        let request = FileListRequest { proof, known };
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: "api/lan-files/access".to_owned(),
            body: Some(serde_json::to_string(&request).expect("nur Texte, das geht immer")),
        };
        // Ältere Server kennen die Adresse noch nicht. Dann bleibt es ohne Listen.
        let new: Vec<ProjectFileList> = http.ask(address, Some(session), request).await?;
        self.replace(new)
    }

    fn replace(&self, new: Vec<ProjectFileList>) -> Result<(), AppError> {
        let mut old = self.lists.borrow().clone();
        let mut lists = Lists::new();
        let mut result = Ok(());
        for ProjectFileList { list, .. } in &new {
            let Some(list) = list else { continue };
            // Klappt es nicht, gilt die Liste bis zum Ende der App. Danach fragt sie neu.
            result = result.and(self.save(list));
        }
        for answer in new {
            let project = answer.project();
            let known = old.remove(&project);
            if let Some(list) = answer.list.map(Arc::new).or(known) {
                lists.insert(project, list);
            }
        }
        for project in old.into_keys() {
            let _ = fs::remove_file(self.file(project));
        }
        self.lists.send_if_modified(|known| {
            let is_new = *known != lists;
            *known = lists;
            is_new
        });
        result
    }

    fn save(&self, list: &NewFileList) -> Result<(), AppError> {
        private_folder(self.folder.clone())?;
        let text = serde_json::to_string(list).expect("nur Texte, das geht immer");
        write_private(&self.file(list.known.project()), &text)
    }

    fn file(&self, project: Id) -> PathBuf {
        self.folder.join(format!("{project}.json"))
    }

    /// Die eigenen Listen und jede Änderung daran.
    pub fn lists(&self) -> watch::Receiver<Lists> {
        self.lists.subscribe()
    }

    /// Damit bekommt der PC vom Abgleich auch Änderungen an Dateien.
    pub fn for_sync(&self) -> GuestFiles {
        GuestFiles {
            lists: self.lists.subscribe(),
            given: self.given.subscribe(),
        }
    }

    /// Diese Inhalte hat der PC schon, siehe [`Direct::given`].
    pub fn given(&self) -> watch::Receiver<BTreeSet<FileContent>> {
        self.given.subscribe()
    }

    fn unused(&self) -> MutexGuard<'_, Option<Box<PcStream>>> {
        self.unused.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ab jetzt kommen Dateien von dort. `None`, sobald der temporäre Server weg ist.
    pub fn set_source(&self, source: Option<Source>) {
        self.unused().take();
        // Ein anderer PC hat noch nichts davon.
        self.given.send_replace(BTreeSet::new());
        self.is_pc_full.send_replace(false);
        self.source.send_replace(source);
    }

    /// Meldet, wenn der temporäre Server kommt oder geht.
    pub fn source_changes(&self) -> watch::Receiver<Option<Source>> {
        self.source.subscribe()
    }

    /// Wartet Neues nur, weil auf der Festplatte des PCs kein Platz mehr ist?
    pub fn is_pc_full(&self) -> watch::Receiver<bool> {
        self.is_pc_full.subscribe()
    }

    /// Gehen gerade auch Dateien im Chat der Projekte über den temporären Server?
    pub fn takes_attachments(&self) -> bool {
        let source = self.source.borrow();
        source.as_ref().is_some_and(Source::takes_attachments)
    }

    /// Gehen gerade auch Dateien in Direktnachrichten über den temporären Server?
    pub fn takes_direct_files(&self) -> bool {
        let source = self.source.borrow();
        source.as_ref().is_some_and(Source::takes_direct_files)
    }

    /// Gehen gerade auch GDTF-Ablage und Plugins über den temporären Server?
    pub fn takes_libraries(&self) -> bool {
        let source = self.source.borrow();
        source.as_ref().is_some_and(Source::takes_libraries)
    }

    pub fn is_available(&self) -> bool {
        self.source.borrow().is_some()
    }

    /// Projekte, aus denen diese Person jetzt Dateien vom temporären Server bekommt.
    pub fn projects(&self) -> Vec<Id> {
        if !self.is_available() {
            return Vec::new();
        }
        let now = self.now();
        let lists = self.lists.borrow();
        let valid = lists.iter().filter(|(_, list)| is_valid(list, now));
        valid.map(|(project, _)| *project).collect()
    }

    /// Projekte, in denen gerade auch neue und geänderte Dateien über den temporären Server
    /// gehen. Ob die Person dort schreiben darf, sagt das nicht.
    pub fn changing_projects(&self) -> Vec<Id> {
        let takes_changes = self.source.borrow().as_ref().map(Source::takes_changes);
        if takes_changes != Some(true) {
            return Vec::new();
        }
        self.projects()
    }

    /// Unbestätigte Änderungen an Dateien, die nur für andere hier liegen. Am festgelegten
    /// PC sammelt sich mehr, als die Person dort sehen darf. Das bleibt so, bis der
    /// Hauptserver alles davon kennt, auch wenn inzwischen ein anderer PC festgelegt ist.
    pub fn hidden_changes(&self, state: &Snapshot) -> BTreeSet<Id> {
        let has_collected = self.has_collected.load(Ordering::Relaxed);
        if !has_collected || state.unconfirmed.is_empty() {
            return BTreeSet::new();
        }
        let mut files = BTreeMap::new();
        let mut others = BTreeSet::new();
        for (change, _) in state.history.iter() {
            if is_file_change(change) {
                let is_confirmed = !state.unconfirmed.contains(&change.id);
                *files.entry(change.object).or_insert(false) |= is_confirmed;
            } else if matches!(change.action, Action::Set { .. }) {
                others.insert(change.object);
            }
        }
        let mut changes = LanFileChanges::default();
        for (object, is_confirmed) in &files {
            if *is_confirmed {
                changes.add_known(*object);
            }
        }
        // Eine Löschung verrät nicht, was sie löscht. Kennt der PC es gar nicht, hat ihm der
        // Hauptserver nichts davon gesagt.
        let pending = state.history.iter().map(|(change, _)| change);
        let pending: Vec<_> = pending
            .filter(|change| state.unconfirmed.contains(&change.id))
            .filter(|change| files.contains_key(&change.object) || !others.contains(&change.object))
            .collect();
        pending.iter().for_each(|change| changes.add(change));
        let now = self.now();
        let lists = self.lists.borrow();
        let access: BTreeMap<_, _> = lists
            .iter()
            .filter_map(|(project, list)| Some((*project, list.own_access()?)))
            .collect();
        let sees = |object: ObjectRef| {
            access.get(&object.project).is_some_and(|access| {
                let viewer = LanViewer {
                    account: self.account,
                    access,
                };
                changes.sees(viewer, object, now)
            })
        };
        let hidden = pending
            .iter()
            .filter(|change| change.author != self.account && !sees(change.object));
        hidden.map(|change| change.id).collect()
    }

    /// Ist dieser Rechner laut Ausweis der festgelegte PC?
    pub fn is_pc(&self) -> bool {
        let pass = self.pass();
        pass.as_ref().is_some_and(|pass| {
            let pc = pass.temp_server.as_ref();
            pc.is_some_and(|pc| pc.key == pass.device)
        })
    }

    /// Bringt eigene neue Inhalte zum temporären Server, damit ihre Einträge folgen können.
    /// Endet nie.
    pub async fn give_new(
        &self,
        to: &Source,
        projects: &BTreeSet<Id>,
        direct: Option<&Direct>,
    ) -> Infallible {
        let mut saved = self.store.saved();
        loop {
            saved.borrow_and_update();
            let (mut has_problem, mut is_full) = (false, false);
            let mut own = Vec::new();
            // An ihm selbst liegen sie schon richtig.
            if let Source::Pc(door) = to {
                let plain = self.new.own_contents(projects).await;
                has_problem |= plain.is_err();
                let plain = plain.unwrap_or_default().into_iter();
                let plain = plain.filter(|(place, _)| match place {
                    LanPlace::Chat(_) => door.takes_attachments,
                    LanPlace::Gdtf | LanPlace::Plugins => door.takes_libraries,
                    _ => true,
                });
                own.extend(plain.map(|(place, content)| Parcel::Plain(place, content)));
            }
            if let Some(direct) = direct.filter(|_| to.takes_direct_files()) {
                let sealed = self.new.own_sealed(direct).await;
                has_problem |= sealed.is_err();
                let sealed = sealed.unwrap_or_default().into_iter();
                own.extend(sealed.map(|one| Parcel::Sealed(Box::new(one))));
            }
            if !has_problem {
                // Ist eine Nachricht gelöscht, wirft der PC ihre Dateien weg. Dieselbe Datei an
                // einer neuen Nachricht braucht er dann noch einmal.
                let named: BTreeSet<_> = own.iter().map(Parcel::content).collect();
                self.given.send_if_modified(|given| {
                    let before = given.len();
                    given.retain(|content| named.contains(content));
                    given.len() != before
                });
            }
            for parcel in own {
                let content = parcel.content();
                if self.given.borrow().contains(&content) {
                    continue;
                }
                match self.give(to, &parcel).await {
                    Ok(true) => self.given.send_modify(|given| {
                        given.insert(content);
                    }),
                    // Es gibt ihn hier nicht mehr. Der Hauptserver hat ihn schon.
                    Ok(false) => {}
                    Err(error) => {
                        has_problem = true;
                        is_full |= matches!(error, AppError::Lan(LoadError::NoSpace));
                    }
                }
            }
            self.is_pc_full.send_if_modified(|known| {
                let is_new = *known != is_full;
                *known = is_full;
                is_new
            });
            tokio::select! {
                () = sleep(GIVE_AGAIN), if has_problem => {}
                changed = saved.changed() => if changed.is_err() {
                    pending().await
                },
            }
        }
    }

    /// `false`, wenn der Hauptserver den Inhalt schon hat.
    async fn give(&self, to: &Source, parcel: &Parcel) -> Result<bool, AppError> {
        match (to, parcel) {
            (Source::Here(_), Parcel::Plain(..)) => Ok(true),
            (Source::Here(_), Parcel::Sealed(one)) => self.new.offer_sealed(one).await,
            (Source::Pc(door), Parcel::Plain(place, content)) => {
                let Some(stored) = self.new.find(*content).await? else {
                    return Ok(false);
                };
                let mut stream = self.join(door).await?;
                let open = async |start| {
                    let mut file = File::open(stored.path()).await?;
                    file.seek(SeekFrom::Start(start)).await?;
                    Ok(file)
                };
                lan_transfer::give(&mut stream, *place, *content, open).await?;
                Ok(true)
            }
            (Source::Pc(door), Parcel::Sealed(one)) => {
                if self.new.find(one.content).await?.is_none() {
                    return Ok(false);
                }
                let mut stream = self.join(door).await?;
                let open = async |start| {
                    let sealing = self.new.seal(one, start).await;
                    let sealing = sealing.map_err(|error| match error {
                        AppError::Lan(error) => error,
                        error => LoadError::Lost(io::Error::other(error)),
                    });
                    sealing?.ok_or(LoadError::NotHere)
                };
                lan_transfer::give_sealed(&mut stream, one.sealed, open).await?;
                Ok(true)
            }
        }
    }

    /// Die geltende Fassung, wenn sie gerade vom temporären Server kommen kann. `Err`
    /// sagt, warum nicht. `None`, wenn er mit dem Projekt nichts zu tun hat.
    pub async fn find(&self, file: ObjectRef) -> Option<Result<LanFile, AppError>> {
        if GdtfFile::is_in_library(file) {
            return self.find_gdtf(file).await.transpose();
        }
        let list = self.is_available().then(|| self.list(file.project))??;
        let history = self.store.history_of(&[file].into()).await;
        let node = match history {
            Ok(history) => FileNode::find(&history, file),
            Err(error) => return Some(Err(error.into())),
        };
        let Some((name, content)) = node.and_then(|node| match node.kind {
            NodeKind::File(content) => Some((node.name, content?)),
            NodeKind::Folder => None,
        }) else {
            return Some(Err(AppError::NoAttachment));
        };
        let key = list.keys.iter().find(|key| key.content == content).cloned();
        let takes_changes = self.source.borrow().as_ref().map(Source::takes_changes);
        let kind = match key {
            Some(key) => Kind::Stocked { list, key },
            // Dann kam er vielleicht seit dem Ausfall dazu. Das weiß nur der PC.
            None if takes_changes == Some(true) => Kind::New {
                list: Some(list),
                object: file,
                content,
                show_only: !self.may_download(file.project),
            },
            None => return Some(Err(LoadError::NotAllowed.into())),
        };
        Some(Ok(LanFile { name, kind }))
    }

    /// Die Datei mit dieser Nummer an einer Nachricht, wenn sie vom temporären Server kommen
    /// kann. Er hat nur, was seit dem Ausfall dazukam.
    pub async fn find_attachment(
        &self,
        message: Id,
        number: usize,
    ) -> Result<Option<LanFile>, AppError> {
        if !self.is_available() {
            return Ok(None);
        }
        let found = find_attachment(&self.store, message, number).await?;
        let Some((project, Attachment { name, content, .. })) = found else {
            return Ok(None);
        };
        let Some(project) = project else {
            let kind = self.find_sealed(message, content).await?;
            return Ok(kind.map(|kind| LanFile {
                name: name.as_str().to_owned(),
                kind,
            }));
        };
        if !self.takes_attachments() {
            return Ok(None);
        }
        Ok(Some(LanFile {
            name: name.as_str().to_owned(),
            kind: Kind::New {
                list: None,
                object: ChatMessage::object(message),
                content,
                show_only: !self.may_download(project),
            },
        }))
    }

    async fn find_gdtf(&self, file: ObjectRef) -> Result<Option<LanFile>, AppError> {
        if !self.takes_libraries() {
            return Ok(None);
        }
        let history = self.store.history_of(&[file].into()).await?;
        let found = GdtfFile::find(&history, file.object).ok_or(AppError::NoAttachment)?;
        Ok(self.find_in_library(file, found.details.title(), found.content))
    }

    /// Dieser Inhalt einer GDTF-Datei oder eines Plugins, wenn er vom temporären Server
    /// kommen kann. Er hat nur, was seit dem Ausfall dazukam.
    pub fn find_in_library(
        &self,
        object: ObjectRef,
        name: String,
        content: FileContent,
    ) -> Option<LanFile> {
        let may_download = || {
            let pass = self.pass();
            pass.as_ref()
                .is_some_and(DevicePass::downloads_from_libraries)
        };
        self.takes_libraries().then(|| LanFile {
            name,
            kind: Kind::New {
                list: None,
                object,
                content,
                show_only: !may_download(),
            },
        })
    }

    /// `None`, wenn mit der Nachricht kein Schlüssel für diese Datei kam. Dann wartet sie auf
    /// den Hauptserver.
    async fn find_sealed(
        &self,
        message: Id,
        content: FileContent,
    ) -> Result<Option<Kind>, AppError> {
        if !self.takes_direct_files() {
            return Ok(None);
        }
        let known = self.store.sealed_contents(message).await?;
        let known = known.into_iter().find(|one| one.content == content);
        let may_load = self
            .pass()
            .as_ref()
            .is_some_and(DevicePass::loads_direct_files);
        Ok(known.map(|one| Kind::Sealed {
            envelope: EnvelopeId {
                change: one.change,
                from_device: one.from_device,
            },
            sealed: one.sealed,
            key: ContentKey {
                show_only: !may_load,
                ..content_key(message, content, one.secret)
            },
        }))
    }

    fn may_download(&self, project: Id) -> bool {
        let pass = self.pass();
        pass.as_ref()
            .is_some_and(|pass| pass.downloads_files(project))
    }

    fn list(&self, project: Id) -> Option<Arc<NewFileList>> {
        let list = self.lists.borrow().get(&project).cloned()?;
        is_valid(&list, self.now()).then_some(list)
    }

    fn now(&self) -> WallTime {
        corrected_time(&self.main_server)
    }

    /// Beginnt, die Bytes aus `range` zu lesen.
    pub async fn open<'a>(
        &'a self,
        file: &'a LanFile,
        range: Range<u64>,
    ) -> Result<Reading<'a>, AppError> {
        let source = self.source.borrow().clone();
        let pieces = match (source.ok_or(LoadError::NotHere)?, &file.kind) {
            (Source::Here(contents), Kind::Stocked { key, .. }) => {
                let start = lan_transfer::sealed_start(key, &range)?;
                let sealed = contents.open(key.id).await;
                let (mut sealed, _) = sealed.ok_or(LoadError::NotHere)?;
                sealed.seek(SeekFrom::Start(start)).await?;
                Incoming::Here(Pieces::new(sealed, key, range)?)
            }
            (
                Source::Here(contents),
                Kind::New {
                    object, content, ..
                },
            ) => {
                let pass = self.pass().clone().ok_or(LoadError::NotAllowed)?;
                let found = contents.open_new(&pass, *object, *content).await;
                let mut found = found.map_err(why_not)?;
                found.seek(SeekFrom::Start(range.start)).await?;
                Incoming::NewHere(Plain::new(found, &range))
            }
            (
                Source::Here(contents),
                Kind::Sealed {
                    envelope,
                    sealed,
                    key,
                },
            ) => {
                let pass = self.pass().clone().ok_or(LoadError::NotAllowed)?;
                let found = contents.open_sealed(&pass, *envelope, *sealed).await;
                let mut found = found.map_err(why_not)?;
                let start = lan_transfer::sealed_start(key, &range)?;
                found.seek(SeekFrom::Start(start)).await?;
                Incoming::Here(Pieces::new(found, key, range)?)
            }
            (Source::Pc(door), Kind::Stocked { key, .. } | Kind::Sealed { key, .. }) => {
                let stream = self.ask(&door, file, &range).await?;
                Incoming::Pc(Pieces::new(stream, key, range)?)
            }
            (Source::Pc(door), Kind::New { .. }) => {
                let stream = self.ask(&door, file, &range).await?;
                Incoming::NewPc(Plain::new(stream, &range))
            }
        };
        Ok(Reading {
            files: self,
            file,
            pieces: Some(pieces),
            check: None,
        })
    }

    /// Beginnt, die ganze Datei zu lesen. Stimmt am Ende ihre Prüfsumme nicht, meldet das
    /// das letzte [`Reading::next`]. Vorher darf niemand den Inhalt benutzen.
    pub async fn open_whole<'a>(&'a self, file: &'a LanFile) -> Result<Reading<'a>, AppError> {
        let FileContent { hash, size } = file.content();
        let mut reading = self.open(file, 0..size).await?;
        reading.check = Some((Box::default(), hash));
        Ok(reading)
    }

    async fn ask(
        &self,
        door: &PcDoor,
        file: &LanFile,
        range: &Range<u64>,
    ) -> Result<Box<PcStream>, AppError> {
        let unused = self.unused().take();
        if let Some(mut stream) = unused {
            match file.ask(&mut stream, range).await {
                Ok(()) => return Ok(stream),
                // Der PC trennt nach einer Weile. Dann hilft eine neue Verbindung.
                Err(LoadError::Lost(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let mut stream = self.join(door).await?;
        file.ask(&mut stream, range).await?;
        Ok(stream)
    }

    async fn join(&self, door: &PcDoor) -> Result<Box<PcStream>, AppError> {
        let PcDoor {
            address,
            key,
            pass,
            servers,
            ..
        } = door;
        let joined = join_for_files(*address, key, pass, servers, self.now()).await;
        Ok(Box::new(joined.map_err(AppError::TempServer)?))
    }

    /// Damit der PC den Inhalt neu holt, sobald der Hauptserver wieder da ist.
    async fn report_damage(&self, file: &LanFile) -> Result<(), AppError> {
        let Kind::Stocked { list, key } = &file.kind else {
            // Einen neuen hat nur das Gerät des Verfassers noch einmal.
            return Ok(());
        };
        let source = self.source.borrow().clone();
        match source.ok_or(LoadError::NotHere)? {
            Source::Here(contents) => contents.suspect(key.id),
            Source::Pc(door) => {
                let mut stream = self.join(&door).await?;
                lan_transfer::report_damage(&mut stream, list, key).await?;
            }
        }
        Ok(())
    }
}

const fn why_not(reason: NoNewContent) -> LoadError {
    match reason {
        NoNewContent::NotAllowed => LoadError::NotAllowed,
        NoNewContent::NotHere => LoadError::NotHere,
    }
}

/// Eine Datei, die gerade ankommt.
pub struct Reading<'a> {
    files: &'a LanFiles,
    file: &'a LanFile,
    /// `None`, sobald alles da ist.
    pieces: Option<Incoming>,
    /// Was bisher ankam und die Prüfsumme, die am Ende stimmen muss.
    check: Option<(Box<blake3::Hasher>, [u8; 32])>,
}

enum Incoming {
    Here(Pieces<File>),
    Pc(Pieces<Box<PcStream>>),
    NewHere(Plain<File>),
    NewPc(Plain<Box<PcStream>>),
}

/// Unverschlüsselte Bytes, so wie neue Inhalte auf dem PC liegen.
struct Plain<R> {
    source: R,
    left: u64,
}

impl<R: AsyncRead + Unpin> Plain<R> {
    const fn new(source: R, range: &Range<u64>) -> Self {
        Self {
            source,
            left: range.end.saturating_sub(range.start),
        }
    }

    async fn next(&mut self) -> Result<Option<Vec<u8>>, LoadError> {
        if self.left == 0 {
            return Ok(None);
        }
        let length = self.left.min(PIECE);
        let mut piece = vec![0; usize::try_from(length).unwrap_or_default()];
        let reading = timeout(PATIENCE, self.source.read_exact(&mut piece));
        reading.await.map_err(io::Error::from)??;
        self.left -= length;
        Ok(Some(piece))
    }
}

impl Reading<'_> {
    /// Das nächste Stück, höchstens 64 KiB. `None`, wenn alles da ist.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, AppError> {
        let result = self.read_next().await;
        if matches!(result, Err(AppError::Lan(LoadError::Damaged))) {
            // Klappt die Meldung nicht, kommt sie beim nächsten Versuch wieder.
            let _ = self.files.report_damage(self.file).await;
        }
        result
    }

    async fn read_next(&mut self) -> Result<Option<Vec<u8>>, AppError> {
        let next = match &mut self.pieces {
            Some(Incoming::Here(pieces)) => pieces.next().await?,
            Some(Incoming::Pc(pieces)) => pieces.next().await?,
            Some(Incoming::NewHere(plain)) => plain.next().await?,
            Some(Incoming::NewPc(plain)) => plain.next().await?,
            None => None,
        };
        if let Some(piece) = next {
            if let Some((hasher, _)) = &mut self.check {
                hasher.update(&piece);
            }
            return Ok(Some(piece));
        }
        let stream = match self.pieces.take() {
            Some(Incoming::Pc(pieces)) => Some(pieces.into_inner()),
            Some(Incoming::NewPc(plain)) => Some(plain.source),
            _ => None,
        };
        if stream.is_some() {
            *self.files.unused() = stream;
        }
        match self.check.take() {
            Some((hasher, hash)) if *hasher.finalize().as_bytes() != hash => {
                Err(LoadError::Damaged.into())
            }
            _ => Ok(None),
        }
    }

    /// Alles auf einmal.
    pub async fn read_all(mut self) -> Result<Vec<u8>, AppError> {
        let mut content = Vec::new();
        while let Some(piece) = self.next().await? {
            content.extend(piece);
        }
        Ok(content)
    }
}

/// Wie beim PC. Eine abgelaufene Liste öffnet auch an ihm selbst nichts mehr.
fn is_valid(list: &NewFileList, now: WallTime) -> bool {
    now < LanAccess::end(WallTime::from_unix_millis(list.known.issued_at()))
}

/// Löscht die Listen aller Konten außer `signed_in`. Klappt es nicht ganz, holt die App
/// es beim nächsten Start nach.
pub fn delete_lists_except(data: &Path, signed_in: Option<Id>) {
    let own = signed_in.map(|account| format!("{PREFIX}{account}"));
    for entry in fs::read_dir(data).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or_default();
        if name.starts_with(PREFIX) && Some(name) != own.as_deref() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ep_core::LanAccess;
    use tempfile::TempDir;

    use super::*;
    use crate::lan_stock::tests::offline;

    const KIM: Id = Id::from_u128(7);

    fn list(project: u128, issued_at: u64) -> NewFileList {
        let server = SecretKey::from_bytes(&[1; 32]);
        let issued_at = WallTime::from_unix_millis(issued_at);
        let access = LanAccess {
            device: SecretKey::from_bytes(&[2; 32]).public().into(),
            project: Id::from_u128(project),
            issued_at,
            valid_until: LanAccess::end(issued_at),
            sees_all: true,
            entries: BTreeMap::new(),
            contents: BTreeSet::new(),
        };
        NewFileList::issue(access, Vec::new(), &server, None).unwrap()
    }

    /// Der Hauptserver schickt eine Liste nur, wenn sie neu ist. Ein Projekt, das er gar
    /// nicht mehr nennt, darf die Person nicht mehr sehen.
    #[tokio::test]
    async fn lists_follow_the_main_server_and_survive_a_restart() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path().join("test.db")).await.unwrap();
        let (_sender, status) = offline();
        let new = NewFiles::new(data.path(), store.clone(), Id::from_u128(8), KIM, 0);
        let new = Arc::new(new);
        let load = || {
            let (store, new) = (store.clone(), Arc::clone(&new));
            LanFiles::load(data.path(), store, KIM, status.clone(), new)
        };
        let known = |files: &LanFiles| -> Vec<_> {
            let lists = files.lists.borrow();
            let lists = lists.iter();
            lists
                .map(|(project, list)| (project.as_u128(), list.known.issued_at()))
                .collect()
        };
        let answer = |project, issued_at: Option<u64>| {
            let list = issued_at.map(|issued_at| list(project, issued_at));
            ProjectFileList::new(Id::from_u128(project), list)
        };
        let files = load();
        let first = [1, 2, 3].map(|project| answer(project, Some(5)));
        files.replace(first.into()).unwrap();
        assert_eq!(known(&files), [(1, 5), (2, 5), (3, 5)]);
        files
            .replace(vec![answer(1, None), answer(2, Some(6))])
            .unwrap();
        for files in [files, load()] {
            assert_eq!(known(&files), [(1, 5), (2, 6)]);
            // Ohne temporären Server hilft keine Liste, und abgelaufen hilft sie auch nicht.
            assert!(files.projects().is_empty());
            files.set_source(Some(Source::Pc(Arc::new(PcDoor {
                address: ([127, 0, 0, 1], 9).into(),
                key: SecretKey::from_bytes(&[2; 32]),
                pass: SignedPass {
                    content: String::new(),
                    signature: ep_core::Signature::from_bytes(vec![0; 64]),
                },
                servers: Vec::new(),
                takes_changes: true,
                takes_attachments: true,
                takes_direct_files: true,
                takes_libraries: true,
            }))));
            assert!(files.projects().is_empty());
        }
        delete_lists_except(data.path(), Some(KIM));
        assert_eq!(known(&load()).len(), 2);
        delete_lists_except(data.path(), None);
        assert!(known(&load()).is_empty());
    }
}
