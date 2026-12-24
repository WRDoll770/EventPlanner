//! Behält Dateien aus Projekten auf dem Rechner, damit sie ohne Verbindung aufgehen.
//!
//! Die Person markiert Dateien und Ordner. Solange die Verbindung steht, holt die App
//! dazu die geltenden Fassungen und löscht, was nicht mehr hierher gehört. Was das ist,
//! entscheidet [`ep_core::keeps_copy`]. Ob die Person eine Datei haben darf, prüft der
//! Hauptserver bei jedem Laden.

mod folder;
mod loading;

use std::{
    collections::{BTreeMap, BTreeSet},
    future::pending,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use ep_core::{
    CopyClaim, FileContent, FileField, FileNode, Id, LARGEST_BRIDGED_FILE, NodeKind, ObjectRef,
    Permission, ProjectFiles, ServerContact, keeps_copy,
};
use ep_json::{OfflineFile, OfflineFiles as Overview, OfflineState};
use ep_sync::{
    Fault, Retry,
    client::{Link, Problem as SyncProblem, Status},
};
use reqwest::Response;
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

use self::{
    folder::{Folder, Saved},
    loading::load,
};
pub use self::{
    folder::{delete_copies_except, private_folder},
    loading::{Problem, fill},
};
use crate::{
    AppError, lan_files::LanFiles, saved::SavedAccount, server::Http, workspace::Workspace,
};

/// Bei vielen Änderungen kurz nacheinander rechnet die App nur einmal neu.
const GATHER: Duration = Duration::from_millis(300);
/// Nach einem Fehler der Datenbank.
const TRY_AGAIN: Duration = Duration::from_secs(10);
/// Wenn der Platz fehlt oder der Server ablehnt, hilft schnelles Wiederholen nicht.
const LONG_PAUSE: Duration = Duration::from_secs(60);
/// Kleinere Fortschritte meldet die App der Oberfläche nicht.
const SHOWN_STEP: u64 = 512 * 1024;

/// Die behaltenen Dateien eines Kontos. Das Laden endet, wenn dieser Wert verschwindet,
/// und geht beim nächsten Mal weiter.
pub struct OfflineFiles {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

/// Was die App dafür braucht.
pub struct Setup {
    pub workspace: Workspace,
    pub account: SavedAccount,
    pub http: Http,
    pub session: String,
    pub status: watch::Receiver<Status>,
    /// Ohne Hauptserver kommen neue Fassungen vom temporären.
    pub lan_files: Arc<LanFiles>,
}

/// Eine Kopie zum Lesen.
pub struct Copy {
    pub path: PathBuf,
    pub name: String,
    pub content: FileContent,
}

struct Shared {
    folder: Folder,
    workspace: Workspace,
    http: Http,
    session: String,
    status: watch::Receiver<Status>,
    lan_files: Arc<LanFiles>,
    state: Mutex<State>,
    version: watch::Sender<u64>,
    /// Die Person oder ihre Rechte haben etwas geändert.
    changed: Notify,
}

struct State {
    account: SavedAccount,
    saved: Saved,
    /// Was laut Verlauf hier liegen soll.
    wanted: BTreeMap<ObjectRef, Wanted>,
}

struct Wanted {
    name: String,
    content: FileContent,
    /// Kennt der Server diese Fassung noch nicht?
    is_waiting: bool,
    loaded: u64,
    is_loading: bool,
    problem: Option<String>,
    retry: Retry,
    /// Vorher versucht es die App nicht noch einmal.
    not_before: Option<Instant>,
}

type Loading = Pin<Box<dyn Future<Output = Result<(), Problem>> + Send>>;

impl OfflineFiles {
    /// Macht mit dem weiter, was in `data` steht. Danach lassen sich vorhandene Kopien
    /// sofort öffnen.
    pub async fn start(data: &Path, setup: Setup) -> Result<Self, AppError> {
        let Setup {
            workspace,
            account,
            http,
            session,
            status,
            lan_files,
        } = setup;
        let folder = Folder::open(data, workspace.author)?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                account,
                saved: folder.load(),
                wanted: BTreeMap::new(),
            }),
            folder,
            workspace,
            http,
            session,
            status,
            lan_files,
            version: watch::Sender::new(1),
            changed: Notify::new(),
        });
        shared.review().await?;
        Ok(Self {
            task: tokio::spawn(run(Arc::clone(&shared))),
            shared,
        })
    }

    /// Beendet das Laden und wartet, bis es wirklich ruht.
    pub async fn stop(&mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    /// Übernimmt neue Rechte.
    pub fn use_account(&self, account: SavedAccount) {
        self.shared.state().account = account;
        self.shared.changed.notify_one();
    }

    /// Behält eine Datei oder einen Ordner oder hört damit auf.
    pub fn mark(&self, object: ObjectRef, keep: bool) -> Result<(), AppError> {
        let shared = &self.shared;
        {
            let mut state = shared.state();
            let needed = Permission::DownloadFiles;
            if keep
                && !state
                    .account
                    .permissions_in(object.project)
                    .contains(needed)
            {
                return Err(AppError::MissingPermission(needed));
            }
            let marked = &mut state.saved.marked;
            let has_changed = if keep {
                marked.insert(object)
            } else {
                marked.remove(&object)
            };
            if !has_changed {
                return Ok(());
            }
            if let Err(error) = shared.folder.save(&state.saved) {
                // Sonst zeigte die Oberfläche etwas, das nach einem Neustart nicht gilt.
                let marked = &mut state.saved.marked;
                if keep {
                    marked.remove(&object);
                } else {
                    marked.insert(object);
                }
                return Err(error);
            }
        }
        shared.announce();
        shared.changed.notify_one();
        Ok(())
    }

    /// Damit lässt sich warten, ohne das Abmelden aufzuhalten.
    pub fn watch(&self) -> Watcher {
        Watcher {
            version: self.shared.version.subscribe(),
            shared: Arc::downgrade(&self.shared),
        }
    }

    /// Die Kopie, die gerade anstelle des Servers dran ist. `None`, solange er
    /// erreichbar ist oder es keine gibt.
    pub fn instead_of_server(&self, file: ObjectRef) -> Option<Copy> {
        let is_sync_only = {
            let status = self.shared.status.borrow();
            let is_online = matches!(status.link, Link::Online);
            if is_online && !status.is_sync_only {
                return None;
            }
            is_online
        };
        let state = self.shared.state();
        let content = *state.saved.copies.get(&file)?;
        let wanted = state.wanted.get(&file)?;
        // Über das Gerät einer anderen Person kommen kleine Dateien trotzdem. Die
        // geltende Fassung geht dann vor.
        let is_better_there = is_sync_only
            && wanted.content != content
            && wanted.content.size <= LARGEST_BRIDGED_FILE;
        (!is_better_there).then(|| Copy {
            path: self.shared.folder.copy(content),
            name: wanted.name.clone(),
            content,
        })
    }
}

impl Drop for OfflineFiles {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Watcher {
    version: watch::Receiver<u64>,
    shared: Weak<Shared>,
}

impl Watcher {
    /// Wartet, bis sich seit `seen` etwas geändert hat. Bei 0 kommt die Antwort sofort.
    /// `None`, sobald sich die Person abmeldet.
    pub async fn overview(mut self, seen: u64) -> Option<Overview> {
        self.version.wait_for(|now| *now != seen).await.ok()?;
        Some(self.shared.upgrade()?.overview())
    }
}

/// Hält die Kopien aktuell. Lädt immer nur eine, damit für alles andere Netz bleibt.
async fn run(shared: Arc<Shared>) {
    let mut status = shared.status.clone();
    let mut source = shared.lan_files.source_changes();
    let mut seen = None;
    let mut has_ended = false;
    let mut review_at = None;
    let mut loading: Option<(ObjectRef, FileContent, Loading)> = None;
    loop {
        let now = {
            let status = status.borrow_and_update();
            let can_load = may_load(&status) || source.borrow_and_update().is_some();
            (contact(&status), can_load, status.revision)
        };
        if seen != Some(now) {
            let could_load = seen.is_some_and(|(_, could_load, _)| could_load);
            seen = Some(now);
            if now.1 && !could_load {
                shared.forget_pauses();
            }
            review_at.get_or_insert_with(|| Instant::now() + GATHER);
        }
        if review_at.is_some_and(|at| at <= Instant::now()) {
            let reviewing = shared.review();
            tokio::pin!(reviewing);
            // Ruhte das Laden so lange, könnte es die Datenbank festhalten, auf die der
            // Blick in das Projekt wartet. Dann ginge es nie weiter.
            let failed = loop {
                tokio::select! {
                    result = &mut reviewing => break result.is_err(),
                    () = load_on(&shared, &mut loading) => {}
                }
            };
            review_at = failed.then(|| Instant::now() + TRY_AGAIN);
        }
        let may_go_on = |file, content| now.1 && shared.wants(file, content);
        if let Some((file, ..)) = loading.take_if(|(file, content, _)| !may_go_on(*file, *content))
        {
            shared.stopped(file);
        }
        let mut next_try = None;
        if loading.is_none() && now.1 {
            match shared.next() {
                Next::Load(file, content) => {
                    let shared = Arc::clone(&shared);
                    let work = async move { load(&shared, file, content).await };
                    loading = Some((file, content, Box::pin(work)));
                }
                Next::Wait(until) => next_try = until,
            }
        }
        let wake = [review_at, next_try].into_iter().flatten().min();
        tokio::select! {
            // Auch wenn der Abgleich endgültig aufhört, etwa bei einem gesperrten Konto,
            // muss die App noch aufräumen.
            changed = status.changed(), if !has_ended => has_ended = changed.is_err(),
            // Den Sender hält `shared`.
            Ok(()) = source.changed() => shared.forget_pauses(),
            () = shared.changed.notified() => review_at = Some(Instant::now()),
            () = load_on(&shared, &mut loading) => {}
            () = wait_until(wake) => {}
        }
    }
}

/// Lädt weiter. Ohne Datei wartet das für immer.
async fn load_on(shared: &Shared, loading: &mut Option<(ObjectRef, FileContent, Loading)>) {
    let Some((file, content, work)) = loading else {
        return pending().await;
    };
    let (file, content, result) = (*file, *content, work.await);
    *loading = None;
    shared.finished(file, content, result);
}

pub async fn wait_until(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
}

enum Next {
    Load(ObjectRef, FileContent),
    /// Vor diesem Zeitpunkt gibt es nichts zu tun. `None`: erst nach einer Änderung.
    Wait(Option<Instant>),
}

fn contact(status: &Status) -> ServerContact {
    match &status.link {
        Link::Online => ServerContact::Connected,
        Link::Stopped(problem)
            if matches!(
                **problem,
                SyncProblem::NotSignedIn | SyncProblem::Fault(Fault::NotSignedIn)
            ) =>
        {
            ServerContact::SignedOut
        }
        _ => ServerContact::Missing,
    }
}

/// Über das Gerät einer anderen Person lädt die App nichts von selbst, denn das kostet
/// deren Datenvolumen.
pub const fn may_load(status: &Status) -> bool {
    matches!(status.link, Link::Online) && !status.is_sync_only
}

impl Wanted {
    fn new(node: &FileNode, content: FileContent, is_waiting: bool) -> Self {
        Self {
            name: node.name.clone(),
            content,
            is_waiting,
            loaded: 0,
            is_loading: false,
            problem: None,
            retry: Retry::default(),
            not_before: None,
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn announce(&self) {
        self.version.send_modify(|version| *version += 1);
    }

    /// Vergleicht die Kopien mit dem Verlauf und den Rechten. Löscht, was wegmuss, und
    /// merkt sich, was fehlt.
    async fn review(&self) -> Result<(), AppError> {
        let (projects, person) = {
            let state = self.state();
            let marked = state.saved.marked.iter();
            let projects: BTreeSet<Id> = marked.map(|object| object.project).collect();
            (projects, state.account.person())
        };
        // Wer nichts behält, soll davon auch nichts merken.
        let snapshot = match projects.is_empty() {
            true => None,
            false => Some(self.workspace.current(&person).await?),
        };
        let (contact, on_second) = {
            let status = self.status.borrow();
            (contact(&status), status.on_second.clone())
        };
        let files: BTreeMap<Id, ProjectFiles> = snapshot
            .iter()
            .flat_map(|snapshot| {
                let files = |id: &Id| (*id, ProjectFiles::from_history(&snapshot.current, *id));
                projects.iter().map(files)
            })
            .collect();
        let is_waiting = |file| {
            let field = FileField::Content.of_file();
            let snapshot = snapshot.as_ref();
            snapshot.is_some_and(|state| state.is_field_waiting(file, &field, &on_second))
        };

        let mut state = self.state();
        let state = &mut *state;
        let marked_in = |project| -> BTreeSet<Id> {
            let marked = state.saved.marked.iter();
            let here = marked.filter(|object| object.project == project);
            here.map(|object| object.object).collect()
        };
        let mut wanted = BTreeMap::new();
        for (project, files) in &files {
            let permissions = state.account.permissions_in(*project);
            for node in files.to_keep(&marked_in(*project), permissions) {
                let NodeKind::File(Some(content)) = node.kind else {
                    continue;
                };
                let new = Wanted::new(node, content, is_waiting(node.object));
                let known = state.wanted.remove(&node.object);
                let new = match known.filter(|known| known.content == content) {
                    Some(known) => Wanted {
                        name: new.name,
                        is_waiting: new.is_waiting,
                        ..known
                    },
                    None => new,
                };
                wanted.insert(node.object, new);
            }
        }
        state.wanted = wanted;
        let gone: Vec<ObjectRef> = state
            .saved
            .copies
            .keys()
            .filter(|file| {
                let claim = files.get(&file.project).map(|files| {
                    let permissions = state.account.permissions_in(file.project);
                    files.copy_claim(file.object, &marked_in(file.project), permissions)
                });
                !keeps_copy(contact, claim.unwrap_or(CopyClaim::Unmarked))
            })
            .copied()
            .collect();
        for file in &gone {
            state.saved.copies.remove(file);
        }
        let saved = if gone.is_empty() {
            Ok(())
        } else {
            self.folder.save(&state.saved)
        };
        // Angefangenes bleibt nur, solange die Person noch angemeldet ist.
        let parts = state.wanted.values().map(|wanted| wanted.content);
        let parts = parts.filter(|_| contact != ServerContact::SignedOut);
        self.folder
            .clean(state.saved.copies.values().copied(), parts);
        self.announce();
        saved
    }

    fn overview(&self) -> Overview {
        let version = *self.version.borrow();
        let state = self.state();
        let State { saved, wanted, .. } = &*state;
        let contents: BTreeSet<_> = saved.copies.values().collect();
        let texts = |object: &ObjectRef| (object.project.to_string(), object.object.to_string());
        Overview {
            version,
            marked: saved.marked.iter().map(texts).collect(),
            files: wanted
                .iter()
                .map(|(file, wanted)| {
                    let (project, entry) = texts(file);
                    let copy = saved.copies.get(file);
                    OfflineFile {
                        project,
                        entry,
                        size: wanted.content.size,
                        has_copy: copy.is_some(),
                        state: match &wanted.problem {
                            _ if copy == Some(&wanted.content) => OfflineState::Current,
                            _ if wanted.is_loading => OfflineState::Loading(wanted.loaded),
                            Some(problem) => OfflineState::Failed(problem.clone()),
                            None => OfflineState::Waiting,
                        },
                    }
                })
                .collect(),
            used: contents.iter().map(|content| content.size).sum(),
        }
    }

    /// Soll dieser Inhalt noch hierher?
    fn wants(&self, file: ObjectRef, content: FileContent) -> bool {
        let state = self.state();
        let wanted = state.wanted.get(&file);
        wanted.is_some_and(|wanted| wanted.content == content)
            && state.saved.copies.get(&file) != Some(&content)
    }

    fn next(&self) -> Next {
        let mut state = self.state();
        let State { saved, wanted, .. } = &mut *state;
        let now = Instant::now();
        let mut earliest: Option<Instant> = None;
        for (file, wanted) in wanted {
            if wanted.is_waiting || saved.copies.get(file) == Some(&wanted.content) {
                continue;
            }
            match wanted.not_before.filter(|at| *at > now) {
                Some(at) => earliest = Some(earliest.map_or(at, |earliest| earliest.min(at))),
                None => {
                    wanted.is_loading = true;
                    return Next::Load(*file, wanted.content);
                }
            }
        }
        Next::Wait(earliest)
    }

    /// Jetzt steht die Verbindung wieder, da lohnt sich ein neuer Versuch sofort.
    fn forget_pauses(&self) {
        for wanted in self.state().wanted.values_mut() {
            wanted.not_before = None;
            wanted.retry.reset();
        }
    }

    fn show_loaded(&self, file: ObjectRef, loaded: u64) {
        {
            let mut state = self.state();
            let Some(wanted) = state.wanted.get_mut(&file) else {
                return;
            };
            if loaded.abs_diff(wanted.loaded) < SHOWN_STEP && loaded != 0 {
                return;
            }
            wanted.loaded = loaded;
        }
        self.announce();
    }

    /// Das Laden wurde abgebrochen, weil sich etwas geändert hat.
    fn stopped(&self, file: ObjectRef) {
        let mut state = self.state();
        if let Some(wanted) = state.wanted.get_mut(&file) {
            wanted.is_loading = false;
        }
        drop(state);
        self.announce();
    }

    fn finished(&self, file: ObjectRef, content: FileContent, result: Result<(), Problem>) {
        {
            let mut state = self.state();
            let State { saved, wanted, .. } = &mut *state;
            let Some(wanted) = wanted.get_mut(&file) else {
                return;
            };
            wanted.is_loading = false;
            let result = result.and_then(|()| {
                let before = saved.copies.insert(file, content);
                self.folder.save(saved).map_err(|error| {
                    match before {
                        Some(before) => saved.copies.insert(file, before),
                        None => saved.copies.remove(&file),
                    };
                    error.into()
                })
            });
            match result {
                Ok(()) => wanted.problem = None,
                Err(problem) => {
                    // Zufall, damit nicht alle Geräte im selben Moment fragen.
                    let random = getrandom::u32().unwrap_or_default();
                    let mut pause = wanted.retry.next_pause(random);
                    if problem.lasts() {
                        pause = pause.max(LONG_PAUSE);
                    }
                    wanted.problem = problem.text();
                    wanted.not_before = Some(Instant::now() + pause);
                }
            }
            // Die vorige Fassung braucht niemand mehr.
            let parts = state.wanted.values().map(|wanted| wanted.content);
            let copies = state.saved.copies.values().copied();
            self.folder.clean(copies, parts);
        }
        self.announce();
    }

    /// Der Inhalt ab `start` und wo er wirklich beginnt. `None`, wenn beim Server eine
    /// andere Fassung gilt.
    async fn rest_of(
        &self,
        file: ObjectRef,
        content: FileContent,
        start: u64,
    ) -> Result<Option<(u64, Response)>, AppError> {
        let address = self.status.borrow().address.clone();
        self.http
            .rest_of_file(&address, &self.session, file, content, start)
            .await
    }
}
