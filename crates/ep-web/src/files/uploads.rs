//! Lädt Dateien ins Projekt oder in die GDTF-Ablage hoch, eine nach der anderen. Die
//! Liste gilt für alle Seiten, damit es beim Wechseln weitergeht.
//!
//! In den Verlauf kommt eine Datei erst, wenn ihr Inhalt beim Server ist. Wird die
//! Seite vorher geschlossen, behält der Server, was schon da ist. Wer dieselbe Datei
//! noch einmal wählt, macht dort weiter.

use std::time::Duration;

use ep_core::{
    Action, FileContent, FileName, FileNode, GdtfDetails, GdtfFile, History, Id, NodeKind,
    ObjectRef, Project, ProjectFiles, UpdateError,
};
use ep_gdtf::GdtfError;
use ep_web_store::{StoreError, new_id};
use futures_util::future::{AbortHandle, abortable};
use leptos::{
    ev,
    prelude::*,
    reactive::{owner::ArcStoredValue, signal::ArcRwSignal},
    task::spawn_local,
};

use crate::{
    api::ApiError,
    browser::sleep,
    session::{self, Session},
    state::{AppState, Data, on},
    transfer::{self, TransferError},
};

/// So lange wartet die Seite nach einem Fehler, danach immer doppelt so lange.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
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
    pub data: web_sys::File,
    pub goal: ArcRwSignal<Goal>,
    pub status: ArcRwSignal<Status>,
    /// Berechnet, sobald sie zum ersten Mal an der Reihe war.
    content: ArcStoredValue<Option<FileContent>>,
    /// Was in einer geprüften GDTF-Datei steht.
    details: ArcStoredValue<Option<GdtfDetails>>,
}

impl Upload {
    pub fn size(&self) -> u64 {
        self.data.size() as u64
    }
}

#[derive(Clone, Copy)]
pub struct Uploads {
    // Dateien des Browsers sind an diesen Thread gebunden.
    pub all: RwSignal<Vec<Upload>, LocalStorage>,
    is_running: StoredValue<bool>,
    current: StoredValue<Option<(Id, AbortHandle)>>,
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
            TransferError::Unreadable => Self::Stop(Status::Failed(
                "Die Datei lässt sich nicht mehr lesen. Bitte wähl sie neu aus.".to_owned(),
            )),
            TransferError::Api(error @ ApiError::Refused(_)) => {
                Self::Stop(Status::Failed(error.text()))
            }
            TransferError::Api(_) => Self::Later,
        }
    }
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        Self::Stop(Status::Failed(error.to_string()))
    }
}

impl Uploads {
    pub fn new() -> Self {
        Self {
            all: RwSignal::new_local(Vec::new()),
            is_running: StoredValue::new(false),
            current: StoredValue::new(None),
        }
    }

    /// Macht weiter, sobald die Verbindung wieder steht, und fragt beim Schließen
    /// der Seite nach.
    pub fn start(self, state: AppState, session: Session) {
        Effect::new(move |_| {
            self.wait(session);
            self.go_on(state, session);
        });
        let warning = window_event_listener(ev::beforeunload, move |event| {
            // Nach dem Abmelden lädt die Seite neu, dann ist nichts mehr zu retten.
            if !self.all.read_untracked().is_empty() && session::remembered().is_some() {
                event.prevent_default();
                // Ältere Browser fragen nur hiermit nach.
                event.set_return_value("Dateien werden noch hochgeladen");
            }
        });
        on_cleanup(move || warning.remove());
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
        chosen: Vec<web_sys::File>,
    ) {
        for data in chosen {
            let same_name = files
                .in_folder(folder)
                .into_iter()
                .find(|node| node.kind != NodeKind::Folder && node.name == data.name().trim());
            let status = same_name.map_or(Status::Waiting, |node| {
                Status::NameTaken(Box::new(node.clone()))
            });
            self.push(state, Some(project), data, Goal::New(folder), status);
        }
        self.go_on(state, session);
    }

    pub fn add_version(
        self,
        state: AppState,
        session: Session,
        node: FileNode,
        data: web_sys::File,
    ) {
        let project = node.object.project;
        self.push(
            state,
            Some(project),
            data,
            Goal::Version(node),
            Status::Waiting,
        );
        self.go_on(state, session);
    }

    /// Nimmt Dateien für die GDTF-Ablage an.
    pub fn add_gdtf(self, state: AppState, session: Session, chosen: Vec<web_sys::File>) {
        for data in chosen {
            self.push(state, None, data, Goal::Gdtf, Status::Waiting);
        }
        self.go_on(state, session);
    }

    fn push(
        self,
        state: AppState,
        project: Option<Id>,
        data: web_sys::File,
        goal: Goal,
        status: Status,
    ) {
        // Der Name kommt vom Betriebssystem. Unter Linux darf darin ein Rückstrich
        // stehen, im Projekt nicht.
        let name = match FileName::new(&data.name().replace('\\', "_")) {
            Ok(name) => name,
            Err(problem) => {
                state
                    .alert
                    .set(Some(format!("Nicht hochgeladen. {problem}")));
                return;
            }
        };
        match new_id() {
            Ok(id) => self.all.update(|all| {
                all.push(Upload {
                    id,
                    project,
                    name,
                    data,
                    goal: ArcRwSignal::new(goal),
                    status: ArcRwSignal::new(status),
                    content: ArcStoredValue::new(None),
                    details: ArcStoredValue::new(None),
                });
            }),
            Err(error) => state.alert.set(Some(format!("Nicht hochgeladen. {error}"))),
        }
    }

    /// Setzt eine wartende Datei mit diesem Ziel fort.
    pub fn resume(self, state: AppState, session: Session, upload: &Upload, goal: Goal) {
        upload.goal.set(goal);
        upload.status.set(Status::Waiting);
        self.go_on(state, session);
    }

    pub fn pause(self, upload: &Upload) {
        upload.status.set(Status::Paused);
        self.interrupt(upload.id);
    }

    /// Hört ohne Verbindung sofort auf. Sonst hinge der angefangene Teil bis zum
    /// Ablauf seiner Frist, auch wenn der Server längst wieder da ist.
    fn wait(self, session: Session) {
        // Auch ohne Dateien soll der Aufrufer von jeder Änderung erfahren.
        session.can_send(0);
        let all = self.all.read_untracked();
        for upload in all.iter() {
            let is_running = matches!(upload.status.get_untracked(), Status::Running(_));
            if is_running && !session.can_send(upload.size()) {
                upload.status.set(Status::Waiting);
                self.interrupt(upload.id);
            }
        }
    }

    /// Nimmt eine Datei aus der Liste. Was schon beim Server ist, räumt er später
    /// selbst weg.
    pub fn remove(self, id: Id) {
        self.interrupt(id);
        self.all.update(|all| all.retain(|upload| upload.id != id));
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

    /// Die nächste Datei, die gerade gehen kann.
    fn next(self, session: Session) -> Option<Upload> {
        let all = self.all.read_untracked();
        let mut waiting = all.iter().filter(|upload| {
            upload.status.get_untracked() == Status::Waiting
                && untrack(|| session.can_send(upload.size()))
        });
        waiting.next().cloned()
    }

    fn go_on(self, state: AppState, session: Session) {
        if self.is_running.get_value() {
            return;
        }
        self.is_running.set_value(true);
        spawn_local(async move {
            let mut pause = FIRST_PAUSE;
            while let Some(upload) = self.next(session) {
                let (work, handle) = abortable(send(state, upload.clone()));
                self.current.set_value(Some((upload.id, handle)));
                let result = work.await;
                self.current.set_value(None);
                match result {
                    // Angehalten oder entfernt.
                    Err(_) => {}
                    Ok(Ok(())) => {
                        pause = FIRST_PAUSE;
                        self.remove(upload.id);
                        state.notify(format!("„{}“ ist hochgeladen.", upload.name.as_str()));
                    }
                    Ok(Err(Problem::Stop(status))) => {
                        upload.content.set_value(None);
                        upload.status.set(status);
                    }
                    Ok(Err(Problem::Later)) => {
                        upload.status.set(Status::Waiting);
                        sleep(pause).await;
                        pause = LONGEST_PAUSE.min(pause * 2);
                    }
                }
            }
            self.is_running.set_value(false);
        });
    }
}

async fn send(state: AppState, upload: Upload) -> Result<(), Problem> {
    let Some(project) = upload.project else {
        return send_gdtf(state, upload).await;
    };
    let Upload {
        status, content, ..
    } = upload;
    status.set(Status::Running(None));
    let content = match content.get_value() {
        Some(known) => known,
        None => {
            let new = transfer::content_of(&upload.data).await?;
            content.set_value(Some(new));
            new
        }
    };
    let report = |bytes| status.set(Status::Running(Some(bytes)));
    transfer::send(&upload.data, content, report).await?;
    let goal = upload.goal.get_untracked();
    let result = state
        .write(|history| enter(history, project, upload.id, &upload.name, &goal, content))
        .await?;
    result.map_err(Problem::Stop)
}

/// Prüft die Datei hier, bevor etwas zum Server geht. Verbindlich prüft er sie danach
/// noch einmal.
async fn send_gdtf(state: AppState, upload: Upload) -> Result<(), Problem> {
    let status = upload.status;
    status.set(Status::Running(None));
    let known = (upload.content.get_value()).zip(upload.details.get_value());
    let (content, details) = match known {
        Some(known) => known,
        None => {
            let size = upload.data.size() as u64;
            if size > ep_gdtf::MAX_FILE as u64 {
                let reason = GdtfError::TooLarge.to_string();
                return Err(Problem::Stop(Status::Invalid(reason)));
            }
            let bytes = transfer::read(&upload.data, 0, size).await?;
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
    transfer::send(&upload.data, content, report).await?;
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
        let text = "Das Projekt wurde inzwischen gelöscht.";
        return Err(Status::Failed(text.to_owned()));
    }
    match goal {
        Goal::New(folder) => Ok(on(
            FileNode::object(project, id),
            FileNode::create_file(name, *folder, content),
        )),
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
    use ep_core::{Change, ProjectField, Value, WallTime};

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
}
