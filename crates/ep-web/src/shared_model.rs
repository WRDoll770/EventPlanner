//! Das 3D-Modell für alle im Projekt: eigene Modelle hochladen und das gemeinsame
//! laden.
//!
//! Ein gewähltes Modell liegt sofort auf diesem Gerät. In den Verlauf kommt es
//! erst, wenn der Server den Inhalt hat. Ohne Netz oder nach dem Schließen der
//! Seite geht es beim nächsten Mal weiter.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use ep_core::{
    FileName, History, Id, ModelPlacement, ModelStart, Permission, ProjectModel, UpdateError,
};
use ep_web_store::{ModelStore, Start, StoreError, is_desktop_app};
use futures_util::future::{AbortHandle, abortable};
use js_sys::{ArrayBuffer, Uint8Array};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::{self, ApiError, files},
    browser::{TabLock, blob, sleep},
    session::Session,
    state::{AppState, Data},
    transfer::{self, TransferError},
};

/// Größere Modelle bringen Handys zum Absturz.
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// So viel lädt die Seite auf einmal. Bricht es ab, geht höchstens das verloren.
const PART: u64 = 4 * 1024 * 1024;
/// So oft versucht sie denselben Teil.
const TRIES: u32 = 4;
/// So lange wartet sie nach einem Fehler, danach immer doppelt so lange.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(15);

/// Welches Modell gerade zu sehen ist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Shared(ProjectModel),
    /// Nur auf diesem Gerät, wenigstens noch.
    Own,
}

#[derive(Clone, Copy)]
pub struct ModelUploads {
    /// Projekte, deren eigenes Modell noch zum Server soll.
    pub waiting: RwSignal<Vec<Id>>,
    /// Welches Modell gerade hochlädt und wie viele Bytes davon beim Server sind.
    pub progress: RwSignal<Option<(Id, u64)>>,
    /// Woran es gescheitert ist. Weiter geht es erst, wenn die Person es will.
    pub problems: RwSignal<BTreeMap<Id, String>>,
    /// Ändert sich, sobald sich an den gespeicherten Modellen etwas ändert.
    pub changed: RwSignal<u32>,
    is_running: StoredValue<bool>,
    current: StoredValue<Option<(Id, AbortHandle)>>,
}

/// Warum ein Modell nicht hochgeladen ist.
enum Problem {
    /// Später noch einmal versuchen.
    Later,
    /// Von selbst wird es nicht besser.
    Stop(String),
    /// Jemand anderes hat inzwischen ein Modell gewählt oder entfernt.
    Overtaken,
}

impl From<TransferError> for Problem {
    fn from(error: TransferError) -> Self {
        match error {
            TransferError::Unreadable => {
                Self::Stop("Das gespeicherte Modell lässt sich nicht lesen.".to_owned())
            }
            TransferError::Api(error) => error.into(),
        }
    }
}

impl From<ApiError> for Problem {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Refused(_) => Self::Stop(error.text()),
            _ => Self::Later,
        }
    }
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        Self::Stop(error.to_string())
    }
}

impl From<UpdateError<ep_core::ModelField>> for Problem {
    fn from(error: UpdateError<ep_core::ModelField>) -> Self {
        match error {
            UpdateError::Deleted => Self::Stop("Das Projekt wurde inzwischen gelöscht.".to_owned()),
            UpdateError::ChangedMeanwhile(_) => Self::Overtaken,
        }
    }
}

impl ModelUploads {
    pub fn new() -> Self {
        Self {
            waiting: RwSignal::default(),
            progress: RwSignal::new(None),
            problems: RwSignal::default(),
            changed: RwSignal::new(0),
            is_running: StoredValue::new(false),
            current: StoredValue::new(None),
        }
    }

    /// Macht weiter, sobald die Verbindung steht.
    pub fn start(self, state: AppState, session: Session) {
        Effect::new(move |_| {
            if session.can_upload() {
                self.go_on(state, session);
            } else {
                // Sonst hinge der angefangene Teil bis zum Ablauf seiner Frist.
                self.interrupt(None);
            }
        });
        spawn_local(self.reload(state));
    }

    /// Nach jeder Änderung an den gespeicherten Modellen aufzurufen.
    pub async fn reload(self, state: AppState) {
        if let Ok(store) = state.models()
            && let Ok(projects) = store.models_to_send().await
        {
            self.waiting.set(projects.into_iter().collect());
        }
        self.changed.update(|changed| *changed += 1);
    }

    /// Bricht das Hochladen ab, bei `None` für jedes Projekt.
    fn interrupt(self, project: Option<Id>) {
        self.current.with_value(|current| {
            if let Some((running, handle)) = current
                && project.is_none_or(|project| project == *running)
            {
                handle.abort();
            }
        });
    }

    fn forget_problem(self, project: Id) {
        self.problems.update(|problems| {
            problems.remove(&project);
        });
    }

    /// Das eigene Modell hat sich geändert oder ist weg.
    pub async fn restart(self, state: AppState, session: Session, project: Id) {
        self.interrupt(Some(project));
        self.forget_problem(project);
        self.reload(state).await;
        self.go_on(state, session);
    }

    fn next(self) -> Option<Id> {
        let problems = self.problems.read_untracked();
        let waiting = self.waiting.read_untracked();
        let mut possible = waiting.iter().filter(|id| !problems.contains_key(id));
        possible.next().copied()
    }

    fn go_on(self, state: AppState, session: Session) {
        if self.is_running.get_value() {
            return;
        }
        self.is_running.set_value(true);
        spawn_local(async move {
            let mut pause = FIRST_PAUSE;
            // Ein anderer Tab kann etwas erledigt haben oder nach dem Schließen
            // etwas liegen gelassen haben.
            self.reload(state).await;
            while untrack(|| session.can_upload())
                && let Some(project) = self.next()
            {
                let (work, handle) = abortable(send(state, session, project));
                self.current.set_value(Some((project, handle)));
                let result = work.await;
                self.current.set_value(None);
                self.progress.set(None);
                match result {
                    // Unterbrochen. Ob es weitergeht, steht oben in der Bedingung.
                    Err(_) | Ok(Ok(())) => pause = FIRST_PAUSE,
                    Ok(Err(Problem::Later)) => {
                        sleep(pause).await;
                        pause = LONGEST_PAUSE.min(pause * 2);
                    }
                    Ok(Err(Problem::Stop(reason))) => self.stop(project, reason),
                    Ok(Err(Problem::Overtaken)) => {
                        // Es bleibt auf diesem Gerät. Die Seite fragt, was gelten soll.
                        let kept = match state.models() {
                            Ok(store) => store.set_model_sending(project, None).await,
                            Err(error) => Err(error),
                        };
                        match kept {
                            Ok(()) => state.alert.set(Some(
                                "Dein 3D-Modell ist nicht hochgeladen, weil inzwischen jemand \
                                 anderes das Modell geändert hat. Im Projekt unter „3D“ kannst du \
                                 entscheiden, welches gilt."
                                    .to_owned(),
                            )),
                            Err(error) => self.stop(project, error.to_string()),
                        }
                    }
                }
                self.reload(state).await;
            }
            self.is_running.set_value(false);
        });
    }

    fn stop(self, project: Id, reason: String) {
        self.problems.update(|problems| {
            problems.insert(project, reason);
        });
    }
}

/// Nimmt die Modelle von Projekten mit, die eben vom Arbeiten ohne Server ins Konto
/// gekommen sind.
pub async fn take_over(
    state: AppState,
    session: Session,
    projects: &BTreeSet<Id>,
) -> Result<(), StoreError> {
    let local = ModelStore::open_in_app(None).await?;
    let own = state.models()?;
    for project in projects {
        if own.take_over(&local, *project).await? {
            state.model_uploads.restart(state, session, *project).await;
        }
    }
    Ok(())
}

/// Bringt das eigene Modell zum Server und trägt es für alle ein.
async fn send(state: AppState, session: Session, project: Id) -> Result<(), Problem> {
    let uploads = state.model_uploads;
    let store = state.models()?;
    let account = session.account_id().map(|id| id.to_string());
    let lock = format!("event-planner-models-{}", account.unwrap_or_default());
    let _lock = TabLock::acquire(&lock).await;
    let Some(sending) = store.model_sending(project).await? else {
        return Ok(()); // Ein anderer Tab war schneller.
    };
    let own = store.model(project).await?;
    let own = own.ok_or(Problem::Stop("Das Modell ist nicht mehr da.".to_owned()))?;
    // Lehnte der Server erst den Eintrag ab, läge das Modell nicht mehr hier.
    let info = api::session().await?;
    let right = Permission::EditProjects;
    let access = info.projects.accesses().get(project);
    if !info.is_admin && !access.permissions(info.permissions).contains(right) {
        return Err(Problem::Stop(format!("Dir fehlt das Recht „{right}“.")));
    }
    uploads.progress.set(Some((project, 0)));
    let data = blob(&own.data, "model/gltf-binary")
        .map_err(|_| Problem::from(TransferError::Unreadable))?;
    let content = transfer::content_of(&data).await?;
    let model = ProjectModel {
        // Der Name kommt vom Betriebssystem und ist dort freier als im Projekt.
        name: FileName::new(&own.file_name.replace(['\\', '/'], "_"))
            .map_err(|error| Problem::Stop(error.to_string()))?,
        content,
    };
    let replaces = sending.replaces();
    // Schon vorher nachsehen, damit niemand umsonst wartet.
    let check = state.data.with_untracked(|data| match data {
        Data::Ready(snapshot) => {
            let current = &snapshot.current;
            ProjectModel::replace(current, project, replaces.as_ref(), Some(&model)).map(drop)
        }
        _ => Ok(()),
    });
    check?;
    let report = |bytes| uploads.progress.set(Some((project, bytes)));
    transfer::send(&data, content, report).await?;

    // Hat die Person es inzwischen verworfen, darf es nicht mehr ankommen.
    if store.model_sending(project).await?.as_ref() != Some(&sending) {
        return Ok(());
    }
    let start = store.model_start(project).await?.map(to_shared);
    let placement = store.model_placement(project).await?;
    let placement = placement.map(|one| ModelPlacement {
        x: one.x,
        y: one.y,
        z: one.z,
        turn: one.turn,
    });
    state
        .write(|history| ProjectModel::replace(history, project, replaces.as_ref(), Some(&model)))
        .await??;
    // Eigene Stellen zählen nur, wenn für dieses Modell noch keine gemerkt sind.
    let result = state
        .write(|history| {
            let mut actions = Vec::new();
            if let Some(start) = &start
                && ModelStart::find(history, project).is_none()
            {
                actions.extend(start.save(history, project, content));
            }
            if let Some(placement) = &placement
                && ModelPlacement::find(history, project).is_none()
            {
                actions.extend(placement.save(history, project, content));
            }
            Ok::<_, std::convert::Infallible>(actions)
        })
        .await?;
    let Ok(()) = result;
    store
        .turn_into_shared_model(project, &sending, &model)
        .await?;
    state.notify(format!(
        "Alle im Projekt sehen jetzt „{}“.",
        model.name.as_str()
    ));
    Ok(())
}

pub fn to_shared(start: Start) -> ModelStart {
    let Start {
        x,
        y,
        z,
        yaw,
        pitch,
        mode,
    } = start;
    ModelStart {
        x,
        y,
        z,
        yaw,
        pitch,
        mode,
    }
}

pub fn to_own(start: ModelStart) -> Start {
    let ModelStart {
        x,
        y,
        z,
        yaw,
        pitch,
        mode,
    } = start;
    Start {
        x,
        y,
        z,
        yaw,
        pitch,
        mode,
    }
}

/// Liest etwas aus dem geltenden Stand. `None`, solange er noch lädt.
pub fn from_current<T>(state: AppState, read: impl FnOnce(&History) -> Option<T>) -> Option<T> {
    state.data.with(|data| match data {
        Data::Ready(snapshot) => read(&snapshot.current),
        _ => None,
    })
}

/// Welches Modell das Projekt hier zeigt. Ein eigenes geht nur vor, solange es zum
/// Server unterwegs ist oder es kein gemeinsames gibt.
pub async fn source(
    store: &ModelStore,
    project: Id,
    shared: Option<ProjectModel>,
) -> Result<Option<Source>, StoreError> {
    let is_on_its_way = store.model_sending(project).await?.is_some();
    Ok(match shared {
        Some(shared) if !is_on_its_way => Some(Source::Shared(shared)),
        _ => store.has_model(project).await?.then_some(Source::Own),
    })
}

/// Der Inhalt eines gemeinsamen Modells, möglichst ohne Netz. `report` erfährt beim
/// Laden, wie viele Bytes schon da sind.
pub async fn open(
    state: AppState,
    project: Id,
    model: &ProjectModel,
    report: impl Fn(u64),
) -> Result<ArrayBuffer, String> {
    let store = state.models().map_err(|error| error.to_string())?;
    let kept = store.shared_model_data(project, model).await;
    if let Some(data) = kept.map_err(|error| error.to_string())? {
        return Ok(data);
    }
    if model.content.size > MAX_BYTES {
        return Err("Das Modell ist zu groß, um es hier zu öffnen.".to_owned());
    }
    let data = download(project, model, report)
        .await
        .map_err(|error| format!("Das Modell ließ sich nicht laden. {}", error.text()))?;
    // Zum Ansehen reicht es auch ohne Kopie, zum Beispiel wenn der Platz fehlt.
    if let Err(error) = store.keep_shared_model(project, model, &data).await {
        state.alert.set(Some(format!(
            "Das Modell lässt sich ohne Netz nicht öffnen, denn es ist hier nicht gespeichert. {error}"
        )));
    }
    state.model_uploads.reload(state).await;
    Ok(data)
}

async fn download(
    project: Id,
    model: &ProjectModel,
    report: impl Fn(u64),
) -> Result<ArrayBuffer, ApiError> {
    let content = model.content;
    // Passt, denn die Größe ist oben begrenzt.
    let whole = Uint8Array::new_with_length(content.size as u32);
    let mut hasher = blake3::Hasher::new();
    let mut start = 0;
    while start < content.size {
        report(start);
        let end = content.size.min(start + PART);
        let mut tries = 1;
        let mut pause = FIRST_PAUSE;
        let part = loop {
            match files::model_part(project, content, start, end).await {
                // Die Desktop-App sagt nur mit Worten, woran es lag.
                Err(error)
                    if tries < TRIES
                        && (is_desktop_app() || matches!(error, ApiError::Unreachable)) =>
                {
                    tries += 1;
                    sleep(pause).await;
                    pause *= 2;
                }
                result => break result?,
            }
        };
        hasher.update(&part.to_vec());
        whole.set(&part, start as u32);
        start = end;
    }
    if *hasher.finalize().as_bytes() == content.hash {
        Ok(whole.buffer())
    } else {
        Err(ApiError::Refused(
            "Es kam beschädigt an. Bitte versuch es noch einmal".to_owned(),
        ))
    }
}
