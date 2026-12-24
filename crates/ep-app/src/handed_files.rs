//! Bringt Dateien zum Server, die mit einem Projekt vom Arbeiten ohne Server ins Konto
//! gehen.
//!
//! In den Verlauf des Kontos kommt eine Datei erst, wenn ihre Inhalte beim Server sind.
//! Bis er auch den Eintrag bestätigt, bleiben sie auf diesem Rechner. Lehnt er etwas ab,
//! steht die Datei mit dem Grund in der Liste, bis die Person entscheidet.

mod upload;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::pending,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ep_core::{
    ChangeContent, Entry, FileContent, FileNode, History, Id, ObjectRef, Project, contents_to_keep,
    hand_over,
};
use ep_json::{HandedFile, HandedFiles as Overview, HandedState};
use ep_sync::{
    EntryDigest, Retry,
    client::{Link, Status},
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, sleep, sleep_until},
};

use self::upload::{Problem, upload};
use crate::{
    AppError, local_files::LocalFiles, saved::write_private, server::Http, workspace::Workspace,
};

const LIST: &str = "uebernahme.json";
/// Nach einem Fehler der Datenbank.
const TRY_AGAIN: Duration = Duration::from_secs(10);
const MISSING_PROJECT: &str = "Das Projekt ist gelöscht, oder du darfst es nicht mehr sehen.";

/// Klone arbeiten mit derselben Liste.
#[derive(Clone)]
pub struct HandedFiles(Arc<Shared>);

struct Shared {
    list: PathBuf,
    /// Die Projekte ohne Server und die Inhalte ihrer Dateien.
    local: Workspace,
    files: LocalFiles,
    state: Mutex<State>,
    version: watch::Sender<u64>,
}

struct State {
    saved: Saved,
    /// Was die Liste zu den Dateien des angemeldeten Kontos sagt.
    shown: BTreeMap<ObjectRef, HandedState>,
}

/// Was die App sich merkt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    waiting: Vec<Waiting>,
    /// Änderungen an Dateien, die ein Server bestätigt hat.
    handed: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Waiting {
    account: String,
    project: String,
    entry: String,
    name: String,
    size: u64,
    /// Genau diese Änderungen gehen mit. Was die Person hier danach noch ändert, nicht.
    changes: BTreeSet<String>,
    /// Damit geht es erst weiter, wenn die Person es will.
    problem: Option<String>,
}

impl Waiting {
    fn object(&self) -> Option<ObjectRef> {
        Some(ObjectRef {
            project: self.project.parse().ok()?,
            object: self.entry.parse().ok()?,
        })
    }

    fn is(&self, account: Id, object: ObjectRef) -> bool {
        self.account == account.to_string() && self.object() == Some(object)
    }

    fn change_ids(&self) -> BTreeSet<Id> {
        let ids = self.changes.iter();
        ids.filter_map(|id| id.parse().ok()).collect()
    }
}

/// Das Konto, in das die Dateien gehen.
pub struct Target {
    pub workspace: Workspace,
    pub http: Http,
    pub session: String,
    pub status: watch::Receiver<Status>,
    /// Im Speicher des Kontos hat sich etwas geändert.
    pub on_change: Box<dyn Fn() + Send + Sync>,
}

impl HandedFiles {
    /// Ist die Liste in `data` unlesbar, ist sie leer. Die Inhalte bleiben dann hier, und
    /// das Projekt lässt sich wiederherstellen und noch einmal übernehmen.
    pub fn new(data: &Path, local: Workspace, files: LocalFiles) -> Self {
        let list = data.join(LIST);
        let saved = fs::read_to_string(&list)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self(Arc::new(Shared {
            list,
            local,
            files,
            state: Mutex::new(State {
                saved,
                shown: BTreeMap::new(),
            }),
            version: watch::Sender::new(1),
        }))
    }

    /// Lädt für dieses Konto hoch, was wartet, bis jemand die Aufgabe abbricht.
    pub fn start(&self, target: Target) -> JoinHandle<()> {
        self.0.state().shown.clear();
        let shared = Arc::clone(&self.0);
        tokio::spawn(async move { shared.run(&target).await })
    }

    /// Dateien, die schon auf dem Weg in dieses Konto sind.
    pub fn waiting(&self, account: Id) -> BTreeSet<ObjectRef> {
        let waiting = self.0.of(account);
        waiting.iter().filter_map(Waiting::object).collect()
    }

    /// Alle Änderungen, die mit [`Self::waiting`] mitgehen.
    pub fn waiting_changes(&self, account: Id) -> BTreeSet<Id> {
        let waiting = self.0.of(account);
        waiting.iter().flat_map(Waiting::change_ids).collect()
    }

    /// Merkt sich Dateien, die in dieses Konto sollen. Los geht es, sobald es dort das
    /// Projekt gibt. Die Dateien und ihre Änderungen stammen aus
    /// [`ep_core::separate_files`].
    pub async fn add(
        &self,
        account: Id,
        files: &BTreeMap<ObjectRef, Vec<ChangeContent>>,
    ) -> Result<(), AppError> {
        if files.is_empty() {
            return Ok(());
        }
        let history = self.0.local.store.load().await?;
        self.0.update(|saved| {
            for (object, changes) in files {
                let index = saved.waiting.iter().position(|w| w.is(account, *object));
                let mut waiting = index.map_or_else(
                    || Waiting {
                        account: account.to_string(),
                        project: object.project.to_string(),
                        entry: object.object.to_string(),
                        name: String::new(),
                        size: 0,
                        changes: BTreeSet::new(),
                        problem: None,
                    },
                    |index| saved.waiting.remove(index),
                );
                let new = changes.iter().map(|change| change.id.to_string());
                waiting.changes.extend(new);
                waiting.problem = None;
                let node = FileNode::find_with_deleted(&history, *object);
                waiting.name = node.map(|node| node.name).unwrap_or_default();
                let contents = contents_of(&history, &waiting.change_ids());
                waiting.size = contents.iter().map(|content| content.size).sum();
                saved.waiting.push(waiting);
            }
        })
    }

    /// Versucht es nach einem Fehler noch einmal.
    pub fn retry(&self, account: Id, object: ObjectRef) -> Result<(), AppError> {
        self.0.update(|saved| {
            for waiting in &mut saved.waiting {
                if waiting.is(account, object) {
                    waiting.problem = None;
                }
            }
        })
    }

    /// Übernimmt eine Datei doch nicht. Mit dem Projekt ohne Server lässt sie sich
    /// weiter wiederherstellen.
    pub fn keep_here(&self, account: Id, object: ObjectRef) -> Result<(), AppError> {
        self.0
            .update(|saved| saved.waiting.retain(|w| !w.is(account, object)))
    }

    /// Wartet, bis sich seit `seen` etwas geändert hat. Bei 0 kommt die Antwort sofort.
    pub async fn overview(&self, account: Id, seen: u64) -> Overview {
        let mut version = self.0.version.subscribe();
        // Der Sender lebt so lange wie `self`, darum gelingt das Warten immer.
        let _ = version.wait_for(|now| *now != seen).await;
        // Erst danach lesen. Eine zu alte Nummer führt nur zu einer Antwort mehr.
        let version = *version.borrow();
        let state = self.0.state();
        let account = account.to_string();
        let own = state.saved.waiting.iter().filter(|w| w.account == account);
        let files = own.filter_map(|waiting| {
            Some(HandedFile {
                project: waiting.project.clone(),
                entry: waiting.entry.clone(),
                name: waiting.name.clone(),
                size: waiting.size,
                // Was hier fehlt, gehört noch zu einem Projekt auf diesem Rechner.
                state: state.shown.get(&waiting.object()?)?.clone(),
            })
        });
        Overview {
            version,
            files: files.collect(),
        }
    }

    /// Löscht Inhalte, die hier niemand mehr braucht.
    pub async fn clean(&self) -> Result<(), AppError> {
        self.0.clean().await
    }
}

/// Wie es mit einer Datei weitergeht.
enum Step {
    /// Das Projekt ist noch gar nicht im Konto. Nach einem Abbruch übernimmt die Person es
    /// noch einmal.
    NotYet,
    Send,
    /// Der Server muss antworten.
    Wait,
    /// Er hat alles bestätigt.
    Done,
    Failed(String),
    /// Er hat etwas abgelehnt.
    Refused(String),
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn announce(&self) {
        self.version.send_modify(|version| *version += 1);
    }

    fn of(&self, account: Id) -> Vec<Waiting> {
        let account = account.to_string();
        let state = self.state();
        let waiting = state.saved.waiting.iter();
        waiting.filter(|w| w.account == account).cloned().collect()
    }

    /// Ändert die Liste erst, wenn sie gespeichert ist. Sonst zeigte die Oberfläche etwas,
    /// das nach einem Neustart nicht gilt.
    fn update(&self, change: impl FnOnce(&mut Saved)) -> Result<(), AppError> {
        {
            let mut state = self.state();
            let mut new = state.saved.clone();
            change(&mut new);
            if new == state.saved {
                return Ok(());
            }
            let text = serde_json::to_string(&new).expect("nur Texte und Zahlen, das geht immer");
            write_private(&self.list, &text)?;
            state.saved = new;
        }
        self.announce();
        Ok(())
    }

    fn show(&self, object: ObjectRef, new: HandedState) {
        let old = self.state().shown.insert(object, new.clone());
        if old != Some(new) {
            self.announce();
        }
    }

    async fn run(&self, target: &Target) {
        let mut status = target.status.clone();
        let mut version = self.version.subscribe();
        let mut has_ended = false;
        let mut retry = Retry::default();
        let mut not_before = None;
        loop {
            let is_ready = may_upload(&status.borrow_and_update());
            version.borrow_and_update();
            if !is_ready {
                // Steht die Verbindung wieder, lohnt sich ein neuer Versuch sofort.
                (retry, not_before) = (Retry::default(), None);
            }
            let next = match self.review(target).await {
                Ok(next) => next.filter(|_| is_ready),
                Err(_) => {
                    sleep(TRY_AGAIN).await;
                    continue;
                }
            };
            let pause = not_before.filter(|at| *at > Instant::now());
            if let Some(file) = next.filter(|_| pause.is_none()) {
                let result = tokio::select! {
                    result = self.send(target, file) => result,
                    () = self.is_stopped(target, file) => Ok(()),
                };
                match result {
                    Ok(()) => (retry, not_before) = (Retry::default(), None),
                    Err(Problem::Later) => {
                        // Zufall, damit nicht alle Geräte im selben Moment fragen.
                        let random = getrandom::u32().unwrap_or_default();
                        not_before = Some(Instant::now() + retry.next_pause(random));
                    }
                    Err(Problem::Stop(reason)) => {
                        if self.fail(target, file, &reason).is_err() {
                            sleep(TRY_AGAIN).await;
                        }
                    }
                }
                continue;
            }
            let wake = pause.filter(|_| next.is_some());
            tokio::select! {
                changed = status.changed(), if !has_ended => has_ended = changed.is_err(),
                _ = version.changed() => {}
                () = wait_until(wake) => {}
            }
        }
    }

    fn fail(&self, target: &Target, file: ObjectRef, reason: &str) -> Result<(), AppError> {
        self.update(|saved| {
            for waiting in &mut saved.waiting {
                if waiting.is(target.workspace.author, file) {
                    waiting.problem = Some(reason.to_owned());
                }
            }
        })
    }

    /// Wartet, bis das Hochladen dieser Datei keinen Sinn mehr hat.
    async fn is_stopped(&self, target: &Target, file: ObjectRef) {
        let mut status = target.status.clone();
        let mut version = self.version.subscribe();
        loop {
            let is_wanted = self
                .of(target.workspace.author)
                .iter()
                .any(|w| w.object() == Some(file) && w.problem.is_none());
            if !is_wanted || !may_upload(&status.borrow_and_update()) {
                return;
            }
            tokio::select! {
                changed = status.changed() => if changed.is_err() {
                    return;
                },
                _ = version.changed() => {}
            }
        }
    }

    /// Sieht nach, was der Server inzwischen zu den Dateien gesagt hat, und liefert die
    /// nächste zum Hochladen.
    async fn review(&self, target: &Target) -> Result<Option<ObjectRef>, AppError> {
        let own = self.of(target.workspace.author);
        if own.is_empty() {
            self.state().shown.clear();
            return Ok(None);
        }
        let local = self.local.store.load().await?;
        // In dieser Reihenfolge fehlt nichts, was der Server dazwischen ablehnt.
        let known = target.workspace.store.snapshot().await?;
        let ids: BTreeSet<Id> = known.history.iter().map(|(change, _)| change.id).collect();
        let withheld = self.withheld(target, &local, &own).await?;
        let refused: BTreeMap<Id, String> = target
            .workspace
            .store
            .refused()
            .await?
            .into_iter()
            .filter_map(|(entry, refusal)| match entry {
                Entry::Change(change) => Some((change.id, format!("{refusal}."))),
                Entry::Decision(_) => None,
            })
            .collect();
        let step = |waiting: &Waiting, project: Id| {
            let changes = waiting.change_ids();
            let refusal = changes.iter().find_map(|id| refused.get(id));
            let is_confirmed = |id: &Id| {
                let is_here = ids.contains(id) && !known.unconfirmed.contains(id);
                (is_here && !refused.contains_key(id)) || withheld.contains(id)
            };
            // Das gilt auch, wenn die Person das Projekt inzwischen nicht mehr sehen darf.
            if waiting.problem.is_none() && changes.iter().all(is_confirmed) {
                return Step::Done;
            }
            if Project::find(&known.history, project).is_none() {
                return match Project::find(&local, project) {
                    Some(_) => Step::NotYet,
                    None => Step::Failed(MISSING_PROJECT.to_owned()),
                };
            }
            if changes.iter().any(|id| known.unconfirmed.contains(id)) {
                return Step::Wait;
            }
            match (&waiting.problem, refusal) {
                (Some(problem), Some(_)) => Step::Refused(problem.clone()),
                (None, Some(reason)) => Step::Refused(reason.clone()),
                (Some(problem), None) => Step::Failed(problem.clone()),
                (None, None) => Step::Send,
            }
        };
        let mut next = None;
        let mut has_finished = false;
        for waiting in &own {
            let Some(object) = waiting.object() else {
                continue;
            };
            match step(waiting, object.project) {
                Step::NotYet => {
                    self.state().shown.remove(&object);
                }
                Step::Failed(reason) => self.show(object, HandedState::Failed(reason)),
                Step::Wait => self.show(object, HandedState::Entered),
                Step::Send => {
                    next = next.or(Some(object));
                    self.show(object, HandedState::Waiting);
                }
                Step::Refused(reason) => {
                    self.show(object, HandedState::Failed(reason.clone()));
                    // Erst merken, dann löschen. Der Grund steht ab jetzt bei der Datei.
                    self.fail(target, object, &reason)?;
                    let changes = waiting.change_ids();
                    target.workspace.discard_refused(&changes).await?;
                    (target.on_change)();
                }
                Step::Done => {
                    self.update(|saved| {
                        saved
                            .waiting
                            .retain(|w| !w.is(target.workspace.author, object));
                        saved.handed.extend(waiting.changes.iter().cloned());
                    })?;
                    self.state().shown.remove(&object);
                    has_finished = true;
                }
            }
        }
        if has_finished {
            // Klappt es nicht, holt es der nächste Start nach.
            let _ = self.clean().await;
        }
        Ok(next)
    }

    /// Welche Änderungen an diesen Dateien der Server hat, das Konto aber nicht behalten
    /// darf, weil der Person inzwischen das Leserecht fehlt.
    async fn withheld(
        &self,
        target: &Target,
        local: &History,
        files: &[Waiting],
    ) -> Result<BTreeSet<Id>, AppError> {
        let Workspace {
            store,
            device,
            author,
            ..
        } = &target.workspace;
        let entries = store.withheld_entries().await?;
        if entries.is_empty() {
            return Ok(BTreeSet::new());
        }
        let projects = files.iter().filter_map(|w| Some(w.object()?.project));
        let handed = hand_over(local, &projects.collect(), *device, *author);
        let digest = |entry: &Entry| EntryDigest::of(entry).to_bytes();
        Ok(handed
            .into_iter()
            .map(|change| (change.id, Entry::Change(change)))
            .filter(|(_, entry)| entries.contains(&digest(entry)))
            .map(|(id, _)| id)
            .collect())
    }

    /// Bringt alle Fassungen einer Datei zum Server und trägt sie danach im Konto ein.
    async fn send(&self, target: &Target, file: ObjectRef) -> Result<(), Problem> {
        let own = self.of(target.workspace.author);
        let Some(waiting) = own.iter().find(|w| w.object() == Some(file)) else {
            return Ok(());
        };
        let changes = waiting.change_ids();
        let history = self.local.store.load().await.map_err(AppError::Store)?;
        let mut sent = 0;
        for content in contents_of(&history, &changes) {
            let stored = self.files.find(content).await?;
            let stored = stored.ok_or(AppError::HandedOver)?;
            let report = |bytes| self.show(file, HandedState::Sending(sent + bytes));
            upload(target, content, Arc::new(stored), report).await?;
            sent += content.size;
        }
        let Workspace { device, author, .. } = target.workspace;
        let mut handed = hand_over(&history, &[file.project].into(), device, author);
        let known = target
            .workspace
            .store
            .load()
            .await
            .map_err(AppError::Store)?;
        let known: BTreeSet<Id> = known.iter().map(|(change, _)| change.id).collect();
        handed.retain(|change| changes.contains(&change.id) && !known.contains(&change.id));
        target.workspace.take(handed).await?;
        self.show(file, HandedState::Entered);
        (target.on_change)();
        Ok(())
    }

    async fn clean(&self) -> Result<(), AppError> {
        // Die Reihenfolge ist wichtig, siehe `LocalFiles::start_cleanup`.
        let Some(cleanup) = self.files.start_cleanup().await? else {
            return Ok(());
        };
        let history = self.local.store.load().await?;
        let handed: BTreeSet<Id> = {
            let Saved { waiting, handed } = &self.state().saved;
            // Vielleicht soll dieselbe Datei noch in ein anderes Konto.
            let still: BTreeSet<&String> = waiting.iter().flat_map(|w| &w.changes).collect();
            let done = handed.iter().filter(|id| !still.contains(id));
            done.filter_map(|id| id.parse().ok()).collect()
        };
        let all = history.iter();
        let known: BTreeSet<_> = all
            .filter_map(|(change, _)| FileContent::of_change(change))
            .collect();
        let needed = contents_to_keep(&history, &handed);
        cleanup.finish(needed, known).await
    }
}

/// Alle Inhalte, die diese Änderungen nennen, jeder einmal.
fn contents_of(history: &History, changes: &BTreeSet<Id>) -> BTreeSet<FileContent> {
    let all = history.iter().map(|(change, _)| change);
    let own = all.filter(|change| changes.contains(&change.id));
    own.filter_map(FileContent::of_change).collect()
}

/// Server 2 nimmt keine Dateien an, und über das Gerät einer anderen Person geht hier
/// nichts von selbst, denn das kostet deren Datenvolumen.
const fn may_upload(status: &Status) -> bool {
    matches!(status.link, Link::Online) && !status.is_sync_only && !status.is_provisional
}

async fn wait_until(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
}
