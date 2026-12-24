//! Lädt Dateien ins Projekt oder in die GDTF-Ablage hoch, eine nach der anderen. Die
//! Liste gilt für alle Seiten, damit es beim Wechseln weitergeht.
//!
//! Dateien fürs Projekt liegen auf dem Gerät, bis der Server sie hat. Sie überstehen
//! ein Neuladen und warten ohne Verbindung. Passt eine nicht aufs Gerät, geht sie nur
//! mit Verbindung und solange die Seite offen ist. So ist es auch bei der GDTF-Ablage.
//!
//! Arbeitet die Desktop-App ganz ohne Server, legt sie Dateien fürs Projekt selbst ab. Dann
//! ist nichts hochzuladen, und in der Liste steht nur, was gerade noch gespeichert wird.
//! Ebenso ist es am temporären Server. Den Rest erledigt dort die App, siehe
//! `docs/TEMPORAERER-SERVER.md`.
//!
//! In den Verlauf kommt eine Datei erst, wenn ihr Inhalt beim Server oder bei der App ist.

use std::time::Duration;

use ep_core::{
    Action, FileContent, FileName, FileNode, GdtfDetails, GdtfFile, History, Id, NodeKind,
    ObjectRef, Project, ProjectFiles, UpdateError,
};
use ep_gdtf::GdtfError;
use ep_web_store::{
    FileGoal, Snapshot, StoreError, WaitingFile, WaitingFileStore, WaitingState, app, new_id,
};
use futures_util::future::{AbortHandle, abortable};
use js_sys::Uint8Array;
use leptos::{
    ev,
    prelude::*,
    reactive::{owner::ArcStoredValue, signal::ArcRwSignal},
    task::spawn_local,
};
use web_sys::{Blob, File};

use crate::{
    api::ApiError,
    browser::{TabLock, current_route, sleep},
    route::Route,
    session::{self, Session},
    state::{AppState, Data, on},
    transfer::{self, TransferError},
};

/// So lange wartet die Seite nach einem Fehler, danach immer doppelt so lange.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
/// So viel bekommt die Desktop-App auf einmal, wenn es keinen Server gibt.
const LOCAL_PART: u64 = 4 * 1024 * 1024;
const LONGEST_PAUSE: Duration = Duration::from_secs(15);

/// Was aus einer Datei werden soll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Goal {
    /// Eine neue Datei in diesem Ordner.
    New(Option<Id>),
    /// Eine neue Fassung dieser Datei, so wie die Person sie gesehen hat.
    Version(FileNode),
    /// Eine Datei der GDTF-Ablage. Wozu sie gehört, steht in ihr selbst.
    Gdtf,
}

impl From<FileGoal> for Goal {
    fn from(goal: FileGoal) -> Self {
        match goal {
            FileGoal::New(folder) => Self::New(folder),
            FileGoal::Version(node) => Self::Version(node),
        }
    }
}

impl Goal {
    /// `None` bei der GDTF-Ablage. Ihre Dateien bleiben nicht auf dem Gerät.
    fn to_saved(&self) -> Option<FileGoal> {
        match self {
            Self::New(folder) => Some(FileGoal::New(*folder)),
            Self::Version(node) => Some(FileGoal::Version(node.clone())),
            Self::Gdtf => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Kommt gerade auf dieses Gerät.
    Saving,
    /// Im Ordner liegt schon eine Datei mit diesem Namen.
    NameTaken(Box<FileNode>),
    Waiting,
    /// So viele Bytes sind beim Server. `None`, solange die Prüfsumme entsteht.
    Running(Option<u64>),
    Paused,
    /// Inzwischen hat jemand anderes eine neue Fassung hochgeladen.
    Changed(Box<FileNode>),
    /// Die Datei, die eine neue Fassung bekommen sollte, ist gelöscht.
    Gone,
    Failed(String),
    /// Keine gültige GDTF-Datei. Noch einmal versuchen hilft nicht.
    Invalid(String),
    /// Diese GDTF-Datei liegt schon in der Ablage, bei diesem Gerät.
    AlreadyThere(String),
    /// Mit diesem Inhalt eingetragen. Lehnt der Server das noch ab, ist die Datei hier
    /// noch da. Die Seite zeigt sie bis dahin nur unter den Dateien im Projekt.
    Entered(FileContent),
}

impl From<WaitingState> for Status {
    fn from(state: WaitingState) -> Self {
        match state {
            WaitingState::Waiting => Self::Waiting,
            WaitingState::Paused => Self::Paused,
            WaitingState::NameTaken(node) => Self::NameTaken(Box::new(node)),
            WaitingState::Changed(node) => Self::Changed(Box::new(node)),
            WaitingState::Gone => Self::Gone,
            WaitingState::Failed(reason) => Self::Failed(reason),
            WaitingState::Entered(content) => Self::Entered(content),
        }
    }
}

impl Status {
    fn to_saved(&self) -> WaitingState {
        match self {
            // Nach einem Neuladen geht es von vorn los.
            Self::Saving | Self::Waiting | Self::Running(_) => WaitingState::Waiting,
            Self::Paused => WaitingState::Paused,
            Self::NameTaken(node) => WaitingState::NameTaken((**node).clone()),
            Self::Changed(node) => WaitingState::Changed((**node).clone()),
            Self::Gone => WaitingState::Gone,
            Self::Failed(reason) | Self::Invalid(reason) | Self::AlreadyThere(reason) => {
                WaitingState::Failed(reason.clone())
            }
            Self::Entered(content) => WaitingState::Entered(*content),
        }
    }
}

/// Eine ausgewählte Datei. Die Angaben ändern sich einzeln, damit die Zeile und mit
/// ihr der Tastaturfokus stehen bleibt. Sie gehören keiner Seite, sonst verschwänden
/// sie beim Wechseln.
#[derive(Clone)]
pub struct Upload {
    /// Kennung, die eine neue Datei bekommt.
    pub id: Id,
    /// `None` bei der GDTF-Ablage.
    pub project: Option<Id>,
    pub name: FileName,
    pub size: u64,
    pub goal: ArcRwSignal<Goal>,
    pub status: ArcRwSignal<Status>,
    /// Die gewählte Datei, solange sie nicht auf dem Gerät gespeichert ist.
    unsaved: ArcRwSignal<Option<File>>,
    /// Berechnet, sobald sie zum ersten Mal an der Reihe war.
    content: ArcStoredValue<Option<FileContent>>,
    /// Was in einer geprüften GDTF-Datei steht.
    details: ArcStoredValue<Option<GdtfDetails>>,
    /// Geht sie gerade an die App und nicht zum Server?
    is_kept: ArcStoredValue<bool>,
}

impl Upload {
    fn new(
        id: Id,
        project: Option<Id>,
        name: FileName,
        size: u64,
        goal: Goal,
        status: Status,
        unsaved: Option<File>,
    ) -> Self {
        Self {
            id,
            project,
            name,
            size,
            goal: ArcRwSignal::new(goal),
            status: ArcRwSignal::new(status),
            unsaved: ArcRwSignal::new(unsaved),
            content: ArcStoredValue::new(None),
            details: ArcStoredValue::new(None),
            is_kept: ArcStoredValue::new(false),
        }
    }

    /// Liegt sie auf dem Gerät und übersteht ein Neuladen?
    pub fn is_saved(&self) -> bool {
        self.unsaved.with(Option::is_none)
    }

    /// Steht sie schon bei den Dateien im Projekt?
    pub fn is_entered(&self) -> bool {
        matches!(*self.status.read(), Status::Entered(_))
    }

    /// Kann sie gerade zum Server oder in den Ordner der App?
    fn can_go(&self, session: Session) -> bool {
        session.keeps_file(self.project, self.size) || session.can_send(self.size)
    }

    fn is_running(&self) -> bool {
        matches!(*self.status.read_untracked(), Status::Running(_))
    }
}

/// Lädt eine Datei nach der anderen hoch.
#[derive(Clone, Copy)]
struct Lane {
    is_running: StoredValue<bool>,
    current: StoredValue<Option<(Id, AbortHandle)>>,
}

impl Lane {
    fn new() -> Self {
        Self {
            is_running: StoredValue::new(false),
            current: StoredValue::new(None),
        }
    }

    fn interrupt(self, id: Id) {
        self.current.with_value(|current| {
            if let Some((running, handle)) = current
                && *running == id
            {
                handle.abort();
            }
        });
    }
}

#[derive(Clone, Copy)]
pub struct Uploads {
    // Dateien des Browsers sind an diesen Thread gebunden.
    pub all: RwSignal<Vec<Upload>, LocalStorage>,
    store: StoredValue<Option<WaitingFileStore>, LocalStorage>,
    /// Gespeicherte Dateien teilen sich alle Tabs, und nur einer lädt hoch.
    saved: Lane,
    /// Der Rest gehört diesem Tab und wartet nicht auf andere.
    unsaved: Lane,
    is_settling: StoredValue<bool>,
}

/// Wie weit eine Datei kam.
enum Sent {
    Entered(FileContent),
    /// Hier ist nichts mehr zu tun.
    Done,
    /// Jemand hat sie inzwischen verworfen.
    Discarded,
}

/// Warum es nicht weiterging.
enum Problem {
    /// Später noch einmal versuchen.
    Later,
    /// Jemand muss entscheiden.
    Stop(Status),
}

impl From<TransferError> for Problem {
    fn from(error: TransferError) -> Self {
        match error {
            TransferError::Unreadable => Self::Stop(Status::Failed(UNREADABLE.to_owned())),
            TransferError::Api(error @ ApiError::Refused(_)) => {
                Self::Stop(Status::Failed(error.text()))
            }
            TransferError::Api(_) => Self::Later,
        }
    }
}

const UNREADABLE: &str = "Die Datei lässt sich nicht mehr lesen. Bitte wähl sie neu aus.";

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        Self::Stop(Status::Failed(error.to_string()))
    }
}

impl Uploads {
    pub fn new() -> Self {
        Self {
            all: RwSignal::new_local(Vec::new()),
            store: StoredValue::new_local(None),
            saved: Lane::new(),
            unsaved: Lane::new(),
            is_settling: StoredValue::new(false),
        }
    }

    /// Holt, was noch auf dem Gerät liegt, und macht weiter, sobald die Verbindung
    /// steht. Fragt beim Schließen der Seite nach, wenn dabei etwas verloren ginge.
    pub fn start(self, state: AppState, session: Session, account: Id) {
        Effect::new(move |_| {
            self.wait(session);
            self.go_on(state, session);
        });
        Effect::new(move |_| {
            state.data.track();
            self.settle(state);
        });
        let warning = window_event_listener(ev::beforeunload, move |event| {
            // Nach dem Abmelden lädt die Seite neu, dann ist nichts mehr zu retten.
            if untrack(|| self.has_unsaved()) && session::remembered().is_some() {
                event.prevent_default();
                // Ältere Browser fragen nur hiermit nach.
                event.set_return_value("Dateien werden noch hochgeladen");
            }
        });
        on_cleanup(move || warning.remove());
        spawn_local(async move {
            // Klappt es nicht, sagt es der Versuch, etwas zu speichern.
            let Ok(store) = WaitingFileStore::open(account).await else {
                return;
            };
            let refresh = move || {
                spawn_local(async move {
                    if let Err(error) = self.reload(state).await {
                        state.alert.set(Some(format!(
                            "Wartende Dateien lassen sich nicht laden. {error}"
                        )));
                    }
                    self.go_on(state, session);
                });
            };
            store.on_change_elsewhere(refresh);
            self.store.set_value(Some(store));
            refresh();
        });
    }

    /// Ginge beim Schließen der Seite etwas verloren?
    pub fn has_unsaved(self) -> bool {
        self.all.read().iter().any(|upload| !upload.is_saved())
    }

    /// Dateien auf diesem Gerät, die noch nicht im Projekt stehen.
    pub fn waiting(self) -> usize {
        let all = self.all.read();
        let waiting = all
            .iter()
            .filter(|upload| upload.is_saved() && !upload.is_entered());
        waiting.count()
    }

    /// Nimmt Dateien für einen Ordner an. `files` ist der Stand, den die Person
    /// gerade sieht.
    pub fn add(
        self,
        state: AppState,
        session: Session,
        files: &ProjectFiles,
        project: Id,
        folder: Option<Id>,
        chosen: Vec<File>,
    ) {
        let mut added = Vec::new();
        for data in chosen {
            let same_name = files
                .in_folder(folder)
                .into_iter()
                .find(|node| node.kind != NodeKind::Folder && node.name == data.name().trim());
            let next = same_name.map_or(Status::Waiting, |node| {
                Status::NameTaken(Box::new(node.clone()))
            });
            let upload = self.push(
                state,
                Some(project),
                data,
                Goal::New(folder),
                Status::Saving,
            );
            added.extend(upload.map(|upload| (upload, next)));
        }
        self.save_all(state, session, added);
    }

    pub fn add_version(self, state: AppState, session: Session, node: FileNode, data: File) {
        let project = node.object.project;
        let goal = Goal::Version(node);
        let upload = self.push(state, Some(project), data, goal, Status::Saving);
        let added = upload.map(|upload| (upload, Status::Waiting));
        self.save_all(state, session, added.into_iter().collect());
    }

    /// Nimmt Dateien für die GDTF-Ablage an.
    pub fn add_gdtf(self, state: AppState, session: Session, chosen: Vec<File>) {
        for data in chosen {
            self.push(state, None, data, Goal::Gdtf, Status::Waiting);
        }
        self.go_on(state, session);
    }

    fn push(
        self,
        state: AppState,
        project: Option<Id>,
        data: File,
        goal: Goal,
        status: Status,
    ) -> Option<Upload> {
        // Der Name kommt vom Betriebssystem. Unter Linux darf darin ein Rückstrich
        // stehen, im Projekt nicht.
        let name = match FileName::new(&data.name().replace('\\', "_")) {
            Ok(name) => name,
            Err(problem) => {
                state
                    .alert
                    .set(Some(format!("Nicht hochgeladen. {problem}")));
                return None;
            }
        };
        match new_id() {
            Ok(id) => {
                let size = data.size() as u64;
                let upload = Upload::new(id, project, name, size, goal, status, Some(data));
                self.all.update(|all| all.push(upload.clone()));
                Some(upload)
            }
            Err(error) => {
                state.alert.set(Some(format!("Nicht hochgeladen. {error}")));
                None
            }
        }
    }

    /// Speichert Dateien auf dem Gerät. Danach haben sie den Zustand daneben.
    fn save_all(self, state: AppState, session: Session, added: Vec<(Upload, Status)>) {
        spawn_local(async move {
            for (upload, next) in added {
                let result = self.save(&upload, &next).await;
                if !self.contains(upload.id) {
                    // Schon wieder verworfen, während sie noch gespeichert wurde.
                    self.forget(state, upload.id).await;
                    continue;
                }
                match result {
                    Ok(()) => {
                        upload.unsaved.set(None);
                        upload.status.set(next);
                        state.request_protection();
                    }
                    // Mit Verbindung geht sie auch so hoch. Dann muss nur die Seite
                    // offen bleiben, und das sagt sie.
                    Err(StoreError::Full | StoreError::Unavailable | StoreError::Browser(_))
                        if untrack(|| upload.can_go(session)) && is_readable(&upload).await =>
                    {
                        upload.status.set(next);
                    }
                    Err(error) => {
                        self.take_out(upload.id);
                        let reason = if is_readable(&upload).await {
                            error.to_string()
                        } else {
                            UNREADABLE.to_owned()
                        };
                        state.alert.set(Some(format!(
                            "„{}“ ist nicht hinzugefügt. {reason}",
                            upload.name.as_str()
                        )));
                    }
                }
                self.go_on(state, session);
            }
        });
    }

    async fn save(self, upload: &Upload, next: &Status) -> Result<(), StoreError> {
        let goal = upload.goal.get_untracked().to_saved();
        let (Some(project), Some(goal), Some(data)) =
            (upload.project, goal, upload.unsaved.get_untracked())
        else {
            return Ok(());
        };
        let file = WaitingFile {
            id: upload.id,
            project,
            name: upload.name.clone(),
            size: upload.size,
            goal,
            state: next.to_saved(),
        };
        self.store()?.add(&file, &data).await
    }

    fn store(self) -> Result<WaitingFileStore, StoreError> {
        self.store.get_value().ok_or(StoreError::Unavailable)
    }

    fn contains(self, id: Id) -> bool {
        let all = self.all.read_untracked();
        all.iter().any(|upload| upload.id == id)
    }

    /// Übernimmt, was auf dem Gerät liegt, auch aus anderen Tabs.
    async fn reload(self, state: AppState) -> Result<(), StoreError> {
        let files = self.store()?.all().await?;
        let known = self.all.get_untracked();
        for upload in &known {
            let is_there = files.iter().any(|file| file.id == upload.id);
            if untrack(|| upload.is_saved()) && !is_there {
                self.take_out(upload.id);
            }
        }
        for file in files {
            match known.iter().find(|upload| upload.id == file.id) {
                Some(upload) => self.adopt(upload, file),
                None => self.all.update(|all| {
                    let (goal, status) = (file.goal.into(), file.state.into());
                    let project = Some(file.project);
                    let (id, name, size) = (file.id, file.name, file.size);
                    all.push(Upload::new(id, project, name, size, goal, status, None));
                }),
            }
        }
        self.settle(state);
        Ok(())
    }

    fn adopt(self, upload: &Upload, file: WaitingFile) {
        // Solange das Speichern läuft, kümmert sich `save_all` darum.
        if !untrack(|| upload.is_saved()) {
            return;
        }
        let goal = file.goal.into();
        if upload.goal.get_untracked() != goal {
            upload.goal.set(goal);
        }
        if upload.status.get_untracked().to_saved() != file.state {
            let was_running = upload.is_running();
            upload.status.set(file.state.into());
            if was_running {
                self.interrupt(upload.id);
            }
        }
    }

    /// Ändert den Zustand auch auf dem Gerät, wenn die Datei dort liegt.
    async fn set_status(self, state: AppState, upload: &Upload, status: Status) {
        upload.status.set(status.clone());
        let goal = upload.goal.get_untracked().to_saved();
        let Some(goal) = goal.filter(|_| untrack(|| upload.is_saved())) else {
            return;
        };
        let result = async {
            let store = self.store()?;
            store.change(upload.id, goal, status.to_saved()).await?;
            // Vielleicht kam ein anderer Tab dazwischen.
            self.reload(state).await
        };
        if let Err(error) = result.await {
            upload.status.set(Status::Failed(error.to_string()));
        }
    }

    /// Setzt eine wartende Datei mit diesem Ziel fort.
    pub fn resume(self, state: AppState, session: Session, upload: Upload, goal: Goal) {
        upload.goal.set(goal);
        spawn_local(async move {
            self.set_status(state, &upload, Status::Waiting).await;
            self.go_on(state, session);
        });
    }

    pub fn pause(self, state: AppState, upload: Upload) {
        // Zuerst, sonst ginge es gleich weiter.
        upload.status.set(Status::Paused);
        self.interrupt(upload.id);
        spawn_local(async move { self.set_status(state, &upload, Status::Paused).await });
    }

    /// Hört ohne Verbindung sofort auf. Sonst hinge der angefangene Teil bis zum
    /// Ablauf seiner Frist, auch wenn der Server längst wieder da ist.
    fn wait(self, session: Session) {
        // Auch ohne Dateien soll der Aufrufer von jeder Änderung erfahren.
        session.can_send(0);
        let all = self.all.read_untracked();
        for upload in all.iter() {
            // Was schon an die App geht, darf fertig werden, auch wenn der Hauptserver
            // gerade zurückkommt.
            let can_go_on = if upload.is_kept.get_value() {
                upload.can_go(session)
            } else {
                session.can_send(upload.size)
            };
            if upload.is_running() && !can_go_on {
                upload.status.set(Status::Waiting);
                self.interrupt(upload.id);
            }
        }
    }

    /// Verwirft eine Datei. Was schon beim Server ist, räumt er später selbst weg.
    ///
    /// Eine gespeicherte bleibt in der Liste, bis sie auch vom Gerät gelöscht ist. Sonst
    /// käme sie wieder, wenn jemand die Seite gleich danach neu lädt.
    pub fn remove(self, state: AppState, id: Id) {
        let all = self.all.get_untracked();
        match all.iter().find(|upload| upload.id == id) {
            Some(upload) if untrack(|| upload.is_saved()) => {
                if upload.is_running() {
                    upload.status.set(Status::Waiting);
                }
                self.interrupt(id);
            }
            _ => self.take_out(id),
        }
        spawn_local(self.forget(state, id));
    }

    fn take_out(self, id: Id) {
        self.interrupt(id);
        self.all.update(|all| all.retain(|upload| upload.id != id));
    }

    /// Löscht eine Datei vom Gerät. Steht sie noch in der Liste, geht sie auch dort weg.
    async fn forget(self, state: AppState, id: Id) {
        let Ok(store) = self.store() else {
            return; // Dann liegt dort auch nichts.
        };
        let result = async {
            store.remove(id).await?;
            // Ein Laden, das gerade lief, hat sie vielleicht noch gesehen.
            self.reload(state).await
        };
        if let Err(error) = result.await {
            state.alert.set(Some(error.to_string()));
        }
    }

    fn interrupt(self, id: Id) {
        self.saved.interrupt(id);
        self.unsaved.interrupt(id);
    }

    /// Die nächste Datei, die gerade gehen kann.
    fn next(self, session: Session, is_saved: bool) -> Option<Upload> {
        untrack(|| {
            let all = self.all.read();
            let mut waiting = all.iter().filter(|upload| {
                upload.is_saved() == is_saved
                    && *upload.status.read() == Status::Waiting
                    && upload.can_go(session)
            });
            waiting.next().cloned()
        })
    }

    fn go_on(self, state: AppState, session: Session) {
        for (lane, is_saved) in [(self.saved, true), (self.unsaved, false)] {
            if !lane.is_running.get_value() {
                lane.is_running.set_value(true);
                spawn_local(async move {
                    self.run(state, session, lane, is_saved).await;
                    lane.is_running.set_value(false);
                });
            }
        }
    }

    async fn run(self, state: AppState, session: Session, lane: Lane, is_saved: bool) {
        let account = session.account_id().map(|id| id.to_string());
        let lock = format!("event-planner-uploads-{}", account.unwrap_or_default());
        let mut pause = FIRST_PAUSE;
        while let Some(mut upload) = self.next(session, is_saved) {
            let _lock = if is_saved {
                let lock = TabLock::acquire(&lock).await;
                // Bis dahin kann ein anderer Tab etwas erledigt haben.
                if let Err(error) = self.reload(state).await {
                    upload.status.set(Status::Failed(error.to_string()));
                    continue;
                }
                match self.next(session, is_saved) {
                    Some(next) => upload = next,
                    None => return,
                }
                lock
            } else {
                None
            };
            let (work, handle) = abortable(self.send(state, session, upload.clone()));
            lane.current.set_value(Some((upload.id, handle)));
            let result = work.await;
            lane.current.set_value(None);
            match result {
                // Angehalten oder entfernt.
                Err(_) => {}
                Ok(Ok(Sent::Discarded)) => self.take_out(upload.id),
                Ok(Ok(sent)) => {
                    pause = FIRST_PAUSE;
                    match sent {
                        Sent::Entered(content) => {
                            self.set_status(state, &upload, Status::Entered(content))
                                .await;
                        }
                        _ => self.take_out(upload.id),
                    }
                    let done = done_word(upload.is_kept.get_value());
                    state.notify(format!("„{}“ ist {done}.", upload.name.as_str()));
                }
                Ok(Err(Problem::Stop(status))) => {
                    upload.content.set_value(None);
                    self.set_status(state, &upload, status).await;
                    if is_saved || untrack(|| session.keeps_files()) {
                        let (name, done) =
                            (upload.name.as_str(), done_word(upload.is_kept.get_value()));
                        tell_place(state, upload.project, name, done);
                    }
                }
                Ok(Err(Problem::Later)) => {
                    upload.status.set(Status::Waiting);
                    drop(_lock);
                    sleep(pause).await;
                    pause = LONGEST_PAUSE.min(pause * 2);
                }
            }
        }
    }

    async fn send(
        self,
        state: AppState,
        session: Session,
        upload: Upload,
    ) -> Result<Sent, Problem> {
        let Some(project) = upload.project else {
            return send_gdtf(state, upload).await.map(|()| Sent::Done);
        };
        // Schon vorher nachsehen, damit niemand umsonst wartet.
        let has_project = state.data.with_untracked(|data| match data {
            Data::Ready(snapshot) => Project::find(&snapshot.current, project).is_some(),
            _ => true,
        });
        if !has_project {
            return Err(Problem::Stop(missing_project()));
        }
        let status = &upload.status;
        upload
            .is_kept
            .set_value(untrack(|| session.keeps_file(upload.project, upload.size)));
        status.set(Status::Running(None));
        let unsaved = upload.unsaved.get_untracked();
        let is_saved = unsaved.is_none();
        let data: Blob = match unsaved {
            Some(file) => file.into(),
            None => match self.store()?.data(upload.id).await? {
                Some(data) => data,
                None => return Ok(Sent::Discarded),
            },
        };
        let content = match upload.content.get_value() {
            Some(known) => known,
            None => {
                let new = transfer::content_of(&data).await?;
                upload.content.set_value(Some(new));
                new
            }
        };
        let report = |bytes| status.set(Status::Running(Some(bytes)));
        if upload.is_kept.get_value() {
            store_here(&data, content, report).await?;
        } else {
            transfer::send(&data, content, report).await?;
        }
        // Hat ein anderer Tab sie inzwischen verworfen, darf sie nicht mehr ankommen.
        if is_saved && !self.store()?.contains(upload.id).await? {
            return Ok(Sent::Discarded);
        }
        let goal = upload.goal.get_untracked();
        let result = state
            .write(|history| enter(history, project, upload.id, &upload.name, &goal, content))
            .await?;
        result.map_err(Problem::Stop)?;
        Ok(if is_saved {
            Sent::Entered(content)
        } else {
            Sent::Done
        })
    }

    /// Räumt eingetragene Dateien vom Gerät, sobald der Server sie bestätigt hat. Hat
    /// er sie abgelehnt, etwa weil inzwischen das Recht fehlt, stehen sie mit dem Grund
    /// wieder in der Liste.
    fn settle(self, state: AppState) {
        let answers = move || {
            let all = self.all.read_untracked();
            state.data.with_untracked(|data| {
                let Data::Ready(snapshot) = data else {
                    return Vec::new();
                };
                let answers = all.iter().filter_map(|upload| {
                    let Status::Entered(content) = *upload.status.read_untracked() else {
                        return None;
                    };
                    let goal = upload.goal.get_untracked();
                    let object = match &goal {
                        Goal::Version(seen) => seen.object,
                        _ => FileNode::object(upload.project?, upload.id),
                    };
                    let answer = answer(snapshot, object, &goal, content)?;
                    Some((upload.clone(), answer))
                });
                answers.collect::<Vec<_>>()
            })
        };
        if self.is_settling.get_value() || answers().is_empty() {
            return;
        }
        self.is_settling.set_value(true);
        spawn_local(async move {
            while !answers().is_empty() {
                // Hat ein anderer Tab sie eingetragen, kennt dieser den Eintrag vielleicht
                // noch nicht und hielte ihn für bestätigt.
                state.reload().await;
                for (upload, answer) in answers() {
                    match answer {
                        Answer::Confirmed => {
                            self.take_out(upload.id);
                            self.forget(state, upload.id).await;
                        }
                        Answer::Refused { reason, changes } => {
                            upload.content.set_value(None);
                            self.set_status(state, &upload, Status::Failed(reason))
                                .await;
                            tell_place(state, upload.project, upload.name.as_str(), "hochgeladen");
                            // Der Grund steht jetzt bei der Datei.
                            if let Err(error) = state.discard_refused(&changes).await {
                                state.alert.set(Some(error.to_string()));
                            }
                        }
                    }
                }
            }
            self.is_settling.set_value(false);
        });
    }
}

/// Lässt sich die gewählte Datei lesen? Bei einem Ordner zum Beispiel nicht.
async fn is_readable(upload: &Upload) -> bool {
    match upload.unsaved.get_untracked() {
        Some(file) => transfer::read(&file, 0, upload.size.min(1)).await.is_ok(),
        None => true,
    }
}

fn missing_project() -> Status {
    let text = "Das Projekt ist gelöscht, oder du darfst es nicht mehr sehen.";
    Status::Failed(text.to_owned())
}

/// Legt den Inhalt ohne Hauptserver auf diesem Rechner ab.
async fn store_here(
    data: &Blob,
    content: FileContent,
    report: impl Fn(u64),
) -> Result<(), Problem> {
    let mut stored = 0;
    loop {
        report(stored);
        let end = content.size.min(stored + LOCAL_PART);
        let part = transfer::read(data, stored, end).await?;
        let part = Uint8Array::from(part.as_slice());
        // Von einem früheren Versuch kann schon mehr da sein.
        stored = app::add_file_part(content, stored, &part).await?;
        if stored == content.size {
            return Ok(());
        }
    }
}

/// Was mit einer fertigen Datei passiert ist. `is_kept` heißt, dass die App sie hat.
pub fn done_word(is_kept: bool) -> &'static str {
    if is_kept {
        "hinzugefügt"
    } else {
        "hochgeladen"
    }
}

/// Sagt, wo der Grund steht, wenn die Person die Liste damit gerade nicht sieht. `done`
/// ist, was mit der Datei nicht geklappt hat.
pub fn tell_place(state: AppState, project: Option<Id>, name: &str, done: &str) {
    let has_project = |id| {
        let projects = state.projects.read_untracked();
        projects.iter().any(|project| project.id == id)
    };
    let (is_shown, place) = match project {
        Some(id) if has_project(id) => (
            matches!(current_route(), Route::Files(shown, _) if shown == id),
            "Im Projekt unter „Dateien“",
        ),
        _ => (current_route() == Route::Projects, "Unter „Projekte“"),
    };
    if !is_shown {
        state.alert.set(Some(format!(
            "„{name}“ ist nicht {done}. {place} steht, warum."
        )));
    }
}

/// Was der Server zu einer eingetragenen Datei sagt.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Confirmed,
    Refused {
        reason: String,
        /// Die abgelehnten Änderungen.
        changes: Vec<Id>,
    },
}

/// `None`, solange er noch nicht geantwortet hat.
fn answer(
    snapshot: &Snapshot,
    object: ObjectRef,
    goal: &Goal,
    content: FileContent,
) -> Option<Answer> {
    if snapshot.waiting.contains(&object) {
        return None;
    }
    let own = || {
        let refused = snapshot.refused.iter();
        refused.filter(|(change, _)| change.object == object)
    };
    let gives_content = |change| FileContent::of_change(change) == Some(content);
    let Some((_, refusal)) = own().find(|(change, _)| gives_content(change)) else {
        return Some(Answer::Confirmed);
    };
    // Bei einer neuen Datei gehören auch Name und Ordner dazu.
    let is_new = matches!(goal, Goal::New(_));
    let changes = own().filter(|(change, _)| is_new || gives_content(change));
    Some(Answer::Refused {
        reason: format!("{refusal}."),
        changes: changes.map(|(change, _)| change.id).collect(),
    })
}

/// Prüft die Datei hier, bevor etwas zum Server geht. Verbindlich prüft er sie danach
/// noch einmal.
async fn send_gdtf(state: AppState, upload: Upload) -> Result<(), Problem> {
    let status = upload.status;
    status.set(Status::Running(None));
    // Dateien für die Ablage bleiben immer in diesem Tab.
    let Some(data) = upload.unsaved.get_untracked() else {
        return Ok(());
    };
    let known = (upload.content.get_value()).zip(upload.details.get_value());
    let (content, details) = match known {
        Some(known) => known,
        None => {
            let size = upload.size;
            if size > ep_gdtf::MAX_FILE as u64 {
                let reason = GdtfError::TooLarge.to_string();
                return Err(Problem::Stop(Status::Invalid(reason)));
            }
            let bytes = transfer::read(&data, 0, size).await?;
            // Das Prüfen hält die Seite kurz an. Vorher soll sie noch zeigen, was sie tut.
            sleep(Duration::from_millis(50)).await;
            let details = ep_gdtf::read(&bytes)
                .map_err(|error| Problem::Stop(Status::Invalid(error.to_string())))?;
            let content = FileContent {
                hash: *blake3::hash(&bytes).as_bytes(),
                size,
            };
            upload.content.set_value(Some(content));
            upload.details.set_value(Some(details.clone()));
            (content, details)
        }
    };
    let is_there = state.data.with_untracked(|data| {
        matches!(data, Data::Ready(snapshot)
            if GdtfFile::add(&snapshot.current, content, &details).is_empty())
    });
    if is_there {
        return Err(Problem::Stop(Status::AlreadyThere(details.title())));
    }
    let report = |bytes| status.set(Status::Running(Some(bytes)));
    transfer::send(&data, content, report).await?;
    let object = GdtfFile::object(content);
    let result = state
        .write(|history| Ok(on(object, GdtfFile::add(history, content, &details))))
        .await?;
    result.map_err(Problem::Stop)
}

/// Aktionen, die den hochgeladenen Inhalt eintragen, oder was jetzt zu klären ist.
fn enter(
    history: &History,
    project: Id,
    id: Id,
    name: &FileName,
    goal: &Goal,
    content: FileContent,
) -> Result<Vec<(ObjectRef, Action)>, Status> {
    if Project::find(history, project).is_none() {
        return Err(missing_project());
    }
    match goal {
        Goal::New(folder) => {
            let object = FileNode::object(project, id);
            // Steht sie schon da, fehlte nur der Vermerk auf dem Gerät.
            Ok(match history.object_state(object) {
                Some(_) => Vec::new(),
                None => on(object, FileNode::create_file(name, *folder, content)),
            })
        }
        Goal::Gdtf => unreachable!("die Ablage gehört zu keinem Projekt"),
        Goal::Version(seen) => {
            let now = FileNode::find(history, seen.object);
            match (seen.replace_content(now.as_ref(), content), now) {
                (Ok(actions), _) => Ok(on(seen.object, actions)),
                (Err(UpdateError::ChangedMeanwhile(_)), Some(now)) => {
                    Err(Status::Changed(Box::new(now)))
                }
                (Err(_), _) => Err(Status::Gone),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, Permission, ProjectField, Refusal, Value, WallTime};

    use super::*;

    const GALA: Id = Id::from_u128(10);
    const PLAN: Id = Id::from_u128(20);

    fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: 5,
        }
    }

    fn write(history: &mut History, changes: Vec<(ObjectRef, Action)>) {
        for (object, action) in changes {
            let id = Id::from_u128(100 + history.iter().count() as u128);
            let now = WallTime::from_unix_millis(1);
            let content = history
                .next_change(id, now, GALA, GALA, object, action)
                .unwrap();
            history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    fn enter_at(
        history: &History,
        goal: &Goal,
        content: FileContent,
    ) -> Result<Vec<(ObjectRef, Action)>, Status> {
        let name = FileName::new("Plan.pdf").unwrap();
        enter(history, GALA, PLAN, &name, goal, content)
    }

    /// Ein Projekt mit einer Datei.
    fn example() -> (History, FileNode) {
        let mut history = History::default();
        let action = Action::Set {
            field: ProjectField::Name.to_field(),
            value: Value::Text("Gala".to_owned()),
        };
        write(&mut history, vec![(Project::object(GALA), action)]);
        let changes = enter_at(&history, &Goal::New(None), content(1)).unwrap();
        write(&mut history, changes);
        let node = FileNode::find(&history, FileNode::object(GALA, PLAN)).unwrap();
        (history, node)
    }

    #[test]
    fn new_file_and_new_version_are_entered() {
        let (mut history, node) = example();
        assert_eq!(node.name, "Plan.pdf");
        assert_eq!(node.kind, NodeKind::File(Some(content(1))));

        let goal = Goal::Version(node.clone());
        assert_eq!(enter_at(&history, &goal, content(1)), Ok(Vec::new()));
        let changes = enter_at(&history, &goal, content(2)).unwrap();
        write(&mut history, changes);
        let now = FileNode::find(&history, node.object).unwrap();
        assert_eq!(now.kind, NodeKind::File(Some(content(2))));
    }

    #[test]
    fn newer_version_of_someone_else_is_not_replaced_silently() {
        let (mut history, seen) = example();
        let goal = Goal::Version(seen);
        let changes = enter_at(&history, &goal, content(2)).unwrap();
        write(&mut history, changes);
        let Err(Status::Changed(now)) = enter_at(&history, &goal, content(3)) else {
            panic!("die Person muss gefragt werden");
        };
        assert_eq!(now.kind, NodeKind::File(Some(content(2))));
        // Erst nach der Antwort gilt die eigene Fassung.
        assert!(enter_at(&history, &Goal::Version(*now), content(3)).is_ok());
    }

    #[test]
    fn deleted_file_or_project_is_reported() {
        let (mut history, seen) = example();
        let object = seen.object;
        write(&mut history, vec![(object, Action::Delete)]);
        let goal = Goal::Version(seen);
        assert_eq!(enter_at(&history, &goal, content(2)), Err(Status::Gone));

        write(&mut history, vec![(Project::object(GALA), Action::Delete)]);
        for goal in [goal, Goal::New(None)] {
            let result = enter_at(&history, &goal, content(2));
            assert!(matches!(result, Err(Status::Failed(_))));
        }
    }

    #[test]
    fn a_file_is_entered_only_once() {
        let (mut history, node) = example();
        let again = enter_at(&history, &Goal::New(None), content(1));
        assert_eq!(again, Ok(Vec::new()));
        // Auch nicht, wenn sie inzwischen jemand gelöscht hat.
        write(&mut history, vec![(node.object, Action::Delete)]);
        let again = enter_at(&history, &Goal::New(None), content(1));
        assert_eq!(again, Ok(Vec::new()));
    }

    /// Änderungen, wie sie `enter` macht, alle vom Server abgelehnt.
    fn refused(history: &History, goal: &Goal, new: FileContent) -> Snapshot {
        let mut entered = history.clone();
        let known = history.iter().count();
        write(&mut entered, enter_at(history, goal, new).unwrap());
        let refusal = Refusal::MissingPermission(Permission::WriteFiles);
        let mut snapshot = Snapshot::default();
        let changes = entered.iter().map(|(change, _)| change.clone());
        let new = changes.filter(|change| change.id >= Id::from_u128(100 + known as u128));
        snapshot.refused = new.map(|change| (change, refusal)).collect();
        assert!(!snapshot.refused.is_empty());
        snapshot
    }

    #[test]
    fn a_file_stays_here_until_the_server_answers() {
        let (_, node) = example();
        let goal = Goal::New(None);
        let mut snapshot = Snapshot::default();
        snapshot.waiting.insert(node.object);
        assert_eq!(answer(&snapshot, node.object, &goal, content(1)), None);
        snapshot.waiting.clear();
        let confirmed = answer(&snapshot, node.object, &goal, content(1));
        assert_eq!(confirmed, Some(Answer::Confirmed));
    }

    #[test]
    fn a_refused_file_comes_back_with_the_reason() {
        let mut history = History::default();
        let action = Action::Set {
            field: ProjectField::Name.to_field(),
            value: Value::Text("Gala".to_owned()),
        };
        write(&mut history, vec![(Project::object(GALA), action)]);
        let (goal, object) = (Goal::New(None), FileNode::object(GALA, PLAN));
        let mut snapshot = refused(&history, &goal, content(1));
        let Some(Answer::Refused { reason, changes }) =
            answer(&snapshot, object, &goal, content(1))
        else {
            panic!("der Server hat abgelehnt");
        };
        assert_eq!(reason, "Dafür fehlt das Recht „Dateien schreiben“.");
        assert_eq!(changes.len(), 2, "Inhalt und Name");
        // Solange noch etwas unterwegs ist, kann sich das ändern.
        snapshot.waiting.insert(object);
        assert_eq!(answer(&snapshot, object, &goal, content(1)), None);
    }

    #[test]
    fn only_the_own_refused_version_counts() {
        let (history, seen) = example();
        let (object, goal) = (seen.object, Goal::Version(seen));
        let snapshot = refused(&history, &goal, content(2));
        let find = |content| answer(&snapshot, object, &goal, content);
        assert!(
            matches!(find(content(2)), Some(Answer::Refused { changes, .. }) if changes.len() == 1)
        );
        assert_eq!(find(content(3)), Some(Answer::Confirmed));
    }

    #[test]
    fn status_survives_saving() {
        let (_, node) = example();
        let node = Box::new(node);
        for status in [
            Status::NameTaken(node.clone()),
            Status::Waiting,
            Status::Paused,
            Status::Changed(node),
            Status::Gone,
            Status::Failed("Grund".to_owned()),
            Status::Entered(content(1)),
        ] {
            assert_eq!(Status::from(status.to_saved()), status);
        }
        let running = Status::Running(Some(3)).to_saved();
        assert_eq!(Status::from(running), Status::Waiting);
    }
}
