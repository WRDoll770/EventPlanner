//! Lädt Tempshares anderer in einen Ordner und löscht sie auf Wunsch wieder.
//!
//! Das braucht kein Konto, nur den Link. Eine Datei bekommt ihren Namen erst, wenn sie
//! ganz da ist und ihre Prüfsummen mit dem Original übereinstimmen. Bis dahin heißt
//! sie `event-planner-….teil`. Nach einem Abbruch geht es von selbst weiter, auch nach
//! einem Neustart der App.

mod copies;
mod loading;
mod record;
mod source;

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ep_json::{
    ReceiveAnswer, ReceiveRequest, Received, ReceivedAction, ReceivedFile, ReceivedState,
};
use ep_sync::temp_share::{SharedPage, limits};
use tokio::{
    sync::{Notify, Semaphore, watch},
    task::JoinHandle,
    time::sleep,
};

use self::{
    record::{Phase, Record, Saved, new_id},
    source::Source,
};
use crate::{AppError, download::safe_name, workspace::local_time};

pub use source::Problem;

/// So viele Dateien lädt die App gleichzeitig. Der Server erlaubt je Absender nur
/// wenige, und andere Empfänger wollen auch laden.
const LOADS_AT_ONCE: usize = 2;

/// Alles, was diese App empfängt. Laden und Löschen enden, wenn dieser Wert
/// verschwindet. Beim nächsten Start geht beides weiter.
pub struct Receiver {
    shared: Arc<Shared>,
    copies: JoinHandle<()>,
}

struct Shared {
    /// Hier liegt die Liste, nicht die Dateien.
    data: PathBuf,
    state: Mutex<State>,
    version: watch::Sender<u64>,
    places: Semaphore,
    /// Weckt das Löschen, wenn sich eine Frist geändert hat.
    due_changed: Notify,
}

struct State {
    saved: Saved,
    live: HashMap<String, Live>,
}

/// Was nach einem Neustart neu entsteht.
struct Live {
    state: ReceivedState,
    loaded: u64,
    /// Weckt das Laden aus einer Pause.
    retry: Arc<Notify>,
    task: Option<JoinHandle<()>>,
}

impl Live {
    fn new(state: ReceivedState) -> Self {
        Self {
            state,
            loaded: 0,
            retry: Arc::default(),
            task: None,
        }
    }
}

impl Receiver {
    /// Macht mit dem weiter, was in `data` steht.
    pub fn start(data: &Path) -> Self {
        let saved = Saved::load(data);
        let shared = Arc::new(Shared {
            data: data.to_owned(),
            state: Mutex::new(State {
                saved,
                live: HashMap::new(),
            }),
            version: watch::Sender::new(1),
            places: Semaphore::new(LOADS_AT_ONCE),
            due_changed: Notify::new(),
        });
        {
            let mut state = shared.state();
            let State { saved, live } = &mut *state;
            for record in &saved.files {
                match record.phase {
                    Phase::Loading { .. } => shared.begin(live, &record.id),
                    Phase::Done { .. } => {
                        live.insert(record.id.clone(), Live::new(ReceivedState::Done));
                    }
                }
            }
        }
        Self {
            copies: tokio::spawn(copies::watch(Arc::clone(&shared))),
            shared,
        }
    }

    /// Wartet, bis sich seit `seen` etwas geändert hat. Bei 0 kommt die Antwort
    /// sofort. `downloads` gilt, solange die Person keinen Ordner gewählt hat.
    pub async fn overview(&self, seen: u64, downloads: &Path) -> Received {
        let mut versions = self.shared.version.subscribe();
        // Der Sender lebt so lange wie `self`, darum gelingt das Warten immer.
        let _ = versions.wait_for(|version| *version != seen).await;
        let state = self.shared.state();
        let version = *versions.borrow();
        let folder = state.saved.folder.as_deref().unwrap_or(downloads);
        Received {
            version,
            folder: folder.display().to_string(),
            files: state
                .saved
                .files
                .iter()
                .filter_map(|record| {
                    let live = state.live.get(&record.id)?;
                    Some(ReceivedFile {
                        id: record.id.clone(),
                        name: record.name.clone(),
                        sender: record.sender.clone(),
                        folder: record.folder.display().to_string(),
                        size: record.size,
                        loaded: live.loaded,
                        state: live.state.clone(),
                        delete_at: record.delete_at().map(|time| time.as_unix_millis()),
                    })
                })
                .collect(),
        }
    }

    /// Merkt sich den Ordner für die nächsten Dateien.
    pub fn use_folder(&self, folder: PathBuf) -> Result<(), AppError> {
        check_folder(&folder)?;
        self.shared.change(|state| {
            state.saved.folder = Some(folder);
        })
    }

    /// Beginnt, alles hinter einem Link zu laden.
    ///
    /// Was davon schon angefangen ist, geht damit weiter, etwa über eine neue Adresse
    /// des Absenders.
    pub async fn receive(
        &self,
        request: ReceiveRequest,
        downloads: &Path,
    ) -> Result<ReceiveAnswer, AppError> {
        let ReceiveRequest {
            link,
            password,
            keep_ms,
            may_be_unencrypted,
        } = request;
        let mut source = Source::parse(&link).map_err(AppError::Receive)?;
        let page = match source.look(password.as_deref(), may_be_unencrypted).await {
            Ok(page) => page,
            Err(Problem::NeedsPassword) => return Ok(ReceiveAnswer::NeedsPassword),
            Err(Problem::WrongPassword) => return Ok(ReceiveAnswer::WrongPassword),
            Err(Problem::Unencrypted) => return Ok(ReceiveAnswer::Unencrypted),
            Err(problem) => return Err(AppError::Receive(problem)),
        };
        let chosen = self.shared.state().saved.folder.clone();
        let folder = match chosen {
            Some(folder) => folder,
            None => {
                fs::create_dir_all(downloads).map_err(AppError::Download)?;
                downloads.to_owned()
            }
        };
        check_folder(&folder)?;
        self.add(&source, page, &folder, keep_ms)?;
        Ok(ReceiveAnswer::Started)
    }

    fn add(
        &self,
        source: &Source,
        page: SharedPage,
        folder: &Path,
        keep_ms: Option<u64>,
    ) -> Result<(), AppError> {
        let mut new = Vec::new();
        for (number, file) in page.files.into_iter().enumerate().take(limits::FILES) {
            new.push(Record {
                id: new_id()?,
                sender: page.sender.clone(),
                name: safe_name(&file.name),
                folder: folder.to_owned(),
                size: file.size,
                keep_ms,
                checksums: Vec::new(),
                phase: Phase::Loading {
                    source: source.clone(),
                    number,
                    tag: None,
                    final_name: None,
                },
            });
        }
        self.shared.change(|state| {
            let State { saved, live } = state;
            new.retain(|new| !continues(saved, live, new));
            for record in new.iter().rev() {
                saved.files.insert(0, record.clone());
            }
            for record in &new {
                self.shared.begin(live, &record.id);
            }
        })
    }

    /// Wirkt nur, wenn es zum Stand der Datei passt. Zwischen dem Bild auf dem
    /// Schirm und dem Klick kann sie zum Beispiel fertig geworden sein.
    pub async fn act(&self, id: &str, action: ReceivedAction) -> Result<(), AppError> {
        let shared = &self.shared;
        match action {
            ReceivedAction::Cancel => self.cancel(id).await,
            ReceivedAction::Retry => {
                if let Some(live) = shared.state().live.get(id) {
                    live.retry.notify_one();
                }
                Ok(())
            }
            ReceivedAction::Keep => shared.change(|state| {
                if let Some(Phase::Done { delete_at }) = state.phase(id) {
                    *delete_at = None;
                    state.show(id, ReceivedState::Done);
                }
            }),
            ReceivedAction::Delete | ReceivedAction::DeleteChanged => {
                // Ab jetzt ist sie fällig. Klappt es nicht gleich, versucht es die App
                // weiter.
                shared.change(|state| {
                    if let Some(Phase::Done { delete_at }) = state.phase(id) {
                        *delete_at = Some(local_time().as_unix_millis());
                    }
                })?;
                let may_delete_changed = action == ReceivedAction::DeleteChanged;
                copies::delete(shared, id, may_delete_changed).await
            }
            ReceivedAction::Forget => shared.change(|state| {
                if matches!(state.phase(id), Some(Phase::Done { .. })) {
                    state.remove(id);
                }
            }),
        }
    }

    async fn cancel(&self, id: &str) -> Result<(), AppError> {
        let (record, task) = {
            let mut state = self.shared.state();
            let record = state.record(id).cloned();
            let Some(record) = record.filter(|record| !matches!(record.phase, Phase::Done { .. }))
            else {
                return Ok(());
            };
            let live = state.live.get_mut(id);
            (record, live.and_then(|live| live.task.take()))
        };
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        // Vielleicht wurde sie genau dabei noch fertig. Dann bleibt sie.
        let mut was_loading = false;
        self.shared.change(|state| {
            was_loading = matches!(state.phase(id), Some(Phase::Loading { .. }));
            if was_loading {
                state.remove(id);
            }
        })?;
        if was_loading {
            remove_part(&record.part()).await;
        }
        Ok(())
    }

    /// Kommt gerade etwas an?
    pub fn is_loading(&self) -> bool {
        self.shared
            .state()
            .live
            .values()
            .any(|live| matches!(live.state, ReceivedState::Loading | ReceivedState::Checking))
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.copies.abort();
        for live in self.shared.state().live.values() {
            if let Some(task) = &live.task {
                task.abort();
            }
        }
    }
}

/// Die Liste ist JSON und kann nur Text speichern. Ein anderer Pfad darin würde jedes
/// weitere Speichern verhindern.
fn check_folder(folder: &Path) -> Result<(), AppError> {
    match folder.to_str() {
        Some(_) => Ok(()),
        None => Err(AppError::Receive(Problem::UnreadableFolder)),
    }
}

/// Das Betriebssystem schreibt vielleicht noch den letzten Teil. Unter Windows geht
/// das Löschen erst danach.
async fn remove_part(path: &Path) {
    for _ in 0..20 {
        match tokio::fs::remove_file(path).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                sleep(Duration::from_millis(100)).await;
            }
            _ => return,
        }
    }
}

/// Gehört `new` zu einer angefangenen Datei, geht diese mit der neuen Adresse weiter.
fn continues(saved: &mut Saved, live: &HashMap<String, Live>, new: &Record) -> bool {
    let Phase::Loading {
        source: new_source,
        number: new_number,
        ..
    } = &new.phase
    else {
        return false;
    };
    for record in &mut saved.files {
        if let Phase::Loading { source, number, .. } = &mut record.phase
            && source.link == new_source.link
            && number == new_number
        {
            source.clone_from(new_source);
            record.keep_ms = new.keep_ms;
            if let Some(live) = live.get(&record.id) {
                live.retry.notify_one();
            }
            return true;
        }
    }
    false
}

impl State {
    fn record(&self, id: &str) -> Option<&Record> {
        self.saved.files.iter().find(|record| record.id == id)
    }

    fn record_mut(&mut self, id: &str) -> Option<&mut Record> {
        self.saved.files.iter_mut().find(|record| record.id == id)
    }

    fn phase(&mut self, id: &str) -> Option<&mut Phase> {
        self.record_mut(id).map(|record| &mut record.phase)
    }

    fn show(&mut self, id: &str, new: ReceivedState) {
        if let Some(live) = self.live.get_mut(id) {
            live.state = new;
        }
    }

    fn remove(&mut self, id: &str) {
        self.saved.files.retain(|record| record.id != id);
        self.live.remove(id);
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ändert die Liste und speichert sie.
    fn change(&self, change: impl FnOnce(&mut State)) -> Result<(), AppError> {
        let result = {
            let mut state = self.state();
            change(&mut state);
            state.saved.save(&self.data)
        };
        self.announce();
        result
    }

    /// Ändert nur, was die Oberfläche zeigt.
    fn show(&self, id: &str, state: ReceivedState) {
        self.state().show(id, state);
        self.announce();
    }

    fn show_loaded(&self, id: &str, loaded: u64) {
        if let Some(live) = self.state().live.get_mut(id) {
            live.loaded = loaded;
        }
        self.announce();
    }

    fn announce(&self) {
        self.version.send_modify(|version| *version += 1);
    }

    fn begin(self: &Arc<Self>, live: &mut HashMap<String, Live>, id: &str) {
        let mut new = Live::new(ReceivedState::Waiting);
        let running = loading::run(Arc::clone(self), id.to_owned(), Arc::clone(&new.retry));
        new.task = Some(tokio::spawn(running));
        live.insert(id.to_owned(), new);
    }
}
