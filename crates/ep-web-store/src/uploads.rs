//! Dateien für Projekte, die noch zum Server müssen.
//!
//! Wie Nachrichten mit Dateien kommen sie erst in den Verlauf, wenn ihr Inhalt beim
//! Server ist. Bis dahin liegen sie hier, auch in der Desktop-App. Angaben und Inhalt
//! stehen getrennt, damit die Liste nie den Inhalt liest.

use ep_core::{FileContent, FileName, FileNode, Id, NodeKind, ObjectRef};
use js_sys::{Array, Date};
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BroadcastChannel, IdbDatabase, IdbTransaction, StorageEstimate};

use crate::{StoreError, database, outgoing::read_data};

const VERSION: u32 = 1;
const ENTRIES: &str = "entries";
const CONTENTS: &str = "contents";

/// Eine wartende Datei ohne ihren Inhalt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingFile {
    /// Kennung, die eine neue Datei bekommt.
    pub id: Id,
    pub project: Id,
    pub name: FileName,
    pub size: u64,
    pub goal: FileGoal,
    pub state: WaitingState,
}

/// Was aus einer Datei werden soll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileGoal {
    /// Eine neue Datei in diesem Ordner.
    New(Option<Id>),
    /// Eine neue Fassung dieser Datei, so wie die Person sie gesehen hat.
    Version(FileNode),
}

/// Wie es um eine Datei steht. Was gerade hochlädt, weiß nur der Tab, der es tut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitingState {
    Waiting,
    Paused,
    /// Im Ordner liegt schon diese Datei mit demselben Namen.
    NameTaken(FileNode),
    /// Inzwischen gibt es diese neue Fassung von jemand anderem.
    Changed(FileNode),
    /// Die Datei, die eine neue Fassung bekommen sollte, ist gelöscht.
    Gone,
    Failed(String),
    /// Der Inhalt ist beim Server, und die Datei steht im Verlauf. Hier bleibt sie,
    /// bis der Server auch das bestätigt.
    Entered(FileContent),
}

/// Der Speicher eines Kontos. Alle Tabs teilen ihn sich.
#[derive(Clone, Debug)]
pub struct WaitingFileStore {
    database: IdbDatabase,
    /// Meldet anderen Tabs, dass sich etwas geändert hat.
    channel: BroadcastChannel,
}

impl WaitingFileStore {
    pub async fn open(account: Id) -> Result<Self, StoreError> {
        let name = format!("event-planner-uploads-{account}");
        let database = database::open_with(&name, VERSION, |database| {
            for name in [ENTRIES, CONTENTS] {
                database.create_object_store(name)?;
            }
            Ok(())
        });
        Ok(Self {
            database: database.await?,
            channel: BroadcastChannel::new(&name)?,
        })
    }

    /// Alle Dateien, die älteste zuerst.
    pub async fn all(&self) -> Result<Vec<WaitingFile>, StoreError> {
        let entries = self
            .database
            .transaction_with_str(ENTRIES)?
            .object_store(ENTRIES)?;
        let stored: Array = database::finished(&entries.get_all()?)
            .await?
            .unchecked_into();
        let mut found = Vec::new();
        for (index, entry) in stored.iter().enumerate() {
            let damaged = StoreError::Damaged { number: index + 1 };
            found.push(read(&entry).ok_or(damaged)?);
        }
        found.sort_by(|(one, _), (other, _)| one.total_cmp(other));
        Ok(found.into_iter().map(|(_, file)| file).collect())
    }

    /// Der Inhalt. `None`, wenn die Datei inzwischen weg ist.
    pub async fn data(&self, id: Id) -> Result<Option<Blob>, StoreError> {
        let contents = self
            .database
            .transaction_with_str(CONTENTS)?
            .object_store(CONTENTS)?;
        let stored = database::finished(&contents.get(&key(id))?).await?;
        if stored.is_undefined() {
            return Ok(None);
        }
        let damaged = || StoreError::Browser("Die gespeicherte Datei ist beschädigt".to_owned());
        read_data(stored, None).ok_or_else(damaged).map(Some)
    }

    /// Kommt erst zurück, wenn auch der Inhalt sicher gespeichert ist. Reicht der
    /// Platz nicht, sagt es das möglichst, bevor es etwas kopiert.
    pub async fn add(&self, file: &WaitingFile, data: &Blob) -> Result<(), StoreError> {
        if free_space().await.is_some_and(|free| data.size() > free) {
            return Err(StoreError::Full);
        }
        let entry = write(Date::now(), file);
        let result = self.put(file.id, &entry, data).await;
        if !matches!(result, Err(StoreError::Browser(_))) {
            return result;
        }
        // Für Browser, die keine Dateien speichern, siehe `OutgoingStore::add`.
        let bytes = JsFuture::from(data.array_buffer()).await?;
        self.put(file.id, &entry, &bytes).await
    }

    async fn put(&self, id: Id, entry: &JsValue, data: &JsValue) -> Result<(), StoreError> {
        self.write(async |transaction| {
            let entries = transaction.object_store(ENTRIES)?;
            entries.put_with_key(entry, &key(id))?;
            let contents = transaction.object_store(CONTENTS)?;
            contents.put_with_key(data, &key(id))?;
            Ok(())
        })
        .await
    }

    /// Ändert Ziel und Zustand. `false`, wenn die Datei inzwischen weg ist.
    pub async fn change(
        &self,
        id: Id,
        goal: FileGoal,
        state: WaitingState,
    ) -> Result<bool, StoreError> {
        self.write(async |transaction| {
            let entries = transaction.object_store(ENTRIES)?;
            let stored = database::finished(&entries.get(&key(id))?).await?;
            let Some((created, mut file)) = read(&stored) else {
                return Ok(false);
            };
            (file.goal, file.state) = (goal, state);
            entries.put_with_key(&write(created, &file), &key(id))?;
            Ok(true)
        })
        .await
    }

    pub async fn contains(&self, id: Id) -> Result<bool, StoreError> {
        let transaction = self.database.transaction_with_str(ENTRIES)?;
        is_there(&transaction, id).await
    }

    /// `false`, wenn sie schon weg war.
    pub async fn remove(&self, id: Id) -> Result<bool, StoreError> {
        self.write(async |transaction| {
            let was_there = is_there(transaction, id).await?;
            for name in [ENTRIES, CONTENTS] {
                transaction.object_store(name)?.delete(&key(id))?;
            }
            Ok(was_there)
        })
        .await
    }

    /// Führt `work` ganz aus oder gar nicht und sagt danach den anderen Tabs
    /// Bescheid.
    async fn write<T>(
        &self,
        work: impl AsyncFnOnce(&IdbTransaction) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let stores = Array::of2(&ENTRIES.into(), &CONTENTS.into());
        let transaction = database::begin_write_in(&self.database, &stores)?;
        let committed = database::committed(&transaction);
        let result = work(&transaction).await;
        if result.is_err() {
            // Nach einem Fehler hat der Browser oft schon selbst abgebrochen.
            let _ = transaction.abort();
            return result;
        }
        committed.await?;
        let _ = self.channel.post_message(&JsValue::NULL);
        result
    }

    /// Ruft `callback` auf, sobald ein anderer Tab etwas gespeichert hat.
    pub fn on_change_elsewhere(&self, callback: impl FnMut() + 'static) {
        let callback = Closure::<dyn FnMut()>::new(callback).into_js_value();
        self.channel.set_onmessage(Some(callback.unchecked_ref()));
    }
}

fn key(id: Id) -> JsValue {
    id.to_string().into()
}

async fn is_there(transaction: &IdbTransaction, id: Id) -> Result<bool, StoreError> {
    let request = transaction
        .object_store(ENTRIES)?
        .count_with_key(&key(id))?;
    let count = database::finished(&request).await?;
    Ok(count.as_f64().is_some_and(|count| count > 0.0))
}

/// So viele Bytes passen hier ungefähr noch hin. `None`, wenn der Browser es nicht
/// verrät, etwa ohne HTTPS.
async fn free_space() -> Option<f64> {
    let window = web_sys::window().filter(web_sys::Window::is_secure_context)?;
    let estimate = window.navigator().storage().estimate().ok()?;
    let estimate: StorageEstimate = JsFuture::from(estimate).await.ok()?.unchecked_into();
    Some(estimate.get_quota()? - estimate.get_usage()?)
}

/// So steht eine Datei in der Datenbank.
#[derive(Serialize, Deserialize)]
struct Entry {
    /// Wann sie dazukam.
    created: f64,
    id: String,
    project: String,
    name: String,
    size: u64,
    goal: StoredGoal,
    state: StoredState,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredGoal {
    New { folder: Option<String> },
    Version(StoredNode),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredState {
    Waiting,
    Paused,
    NameTaken(StoredNode),
    Changed(StoredNode),
    Gone,
    Failed(String),
    Entered(String),
}

/// Eine Datei im Projekt.
#[derive(Serialize, Deserialize)]
struct StoredNode {
    project: String,
    file: String,
    name: String,
    folder: Option<String>,
    content: Option<String>,
}

impl StoredNode {
    fn new(node: &FileNode) -> Self {
        Self {
            project: node.object.project.to_string(),
            file: node.object.object.to_string(),
            name: node.name.clone(),
            folder: node.folder.map(|id| id.to_string()),
            content: match node.kind {
                NodeKind::File(content) => content.map(|content| content.to_string()),
                NodeKind::Folder => None,
            },
        }
    }

    fn read(self) -> Option<FileNode> {
        Some(FileNode {
            object: ObjectRef {
                project: self.project.parse().ok()?,
                object: self.file.parse().ok()?,
            },
            name: self.name,
            folder: read_optional(self.folder)?,
            kind: NodeKind::File(match self.content {
                Some(content) => Some(content.parse().ok()?),
                None => None,
            }),
        })
    }
}

/// Außen `None`, wenn der Text keine Kennung ist.
fn read_optional(id: Option<String>) -> Option<Option<Id>> {
    id.map(|id| id.parse().ok())
        .map_or(Some(None), |id| id.map(Some))
}

fn write(created: f64, file: &WaitingFile) -> JsValue {
    to_text(created, file).into()
}

fn read(stored: &JsValue) -> Option<(f64, WaitingFile)> {
    from_text(&stored.as_string()?)
}

fn to_text(created: f64, file: &WaitingFile) -> String {
    let entry = Entry {
        created,
        id: file.id.to_string(),
        project: file.project.to_string(),
        name: file.name.as_str().to_owned(),
        size: file.size,
        goal: match &file.goal {
            FileGoal::New(folder) => StoredGoal::New {
                folder: folder.map(|id| id.to_string()),
            },
            FileGoal::Version(node) => StoredGoal::Version(StoredNode::new(node)),
        },
        state: match &file.state {
            WaitingState::Waiting => StoredState::Waiting,
            WaitingState::Paused => StoredState::Paused,
            WaitingState::NameTaken(node) => StoredState::NameTaken(StoredNode::new(node)),
            WaitingState::Changed(node) => StoredState::Changed(StoredNode::new(node)),
            WaitingState::Gone => StoredState::Gone,
            WaitingState::Failed(reason) => StoredState::Failed(reason.clone()),
            WaitingState::Entered(content) => StoredState::Entered(content.to_string()),
        },
    };
    serde_json::to_string(&entry).expect("Texte und Zahlen lassen sich immer schreiben")
}

/// Die Datei und wann sie dazukam. `None`, wenn etwas nicht stimmt.
fn from_text(text: &str) -> Option<(f64, WaitingFile)> {
    let entry: Entry = serde_json::from_str(text).ok()?;
    let file = WaitingFile {
        id: entry.id.parse().ok()?,
        project: entry.project.parse().ok()?,
        name: FileName::new(&entry.name).ok()?,
        size: entry.size,
        goal: match entry.goal {
            StoredGoal::New { folder } => FileGoal::New(read_optional(folder)?),
            StoredGoal::Version(node) => FileGoal::Version(node.read()?),
        },
        state: match entry.state {
            StoredState::Waiting => WaitingState::Waiting,
            StoredState::Paused => WaitingState::Paused,
            StoredState::NameTaken(node) => WaitingState::NameTaken(node.read()?),
            StoredState::Changed(node) => WaitingState::Changed(node.read()?),
            StoredState::Gone => WaitingState::Gone,
            StoredState::Failed(reason) => WaitingState::Failed(reason),
            StoredState::Entered(content) => WaitingState::Entered(content.parse().ok()?),
        },
    };
    Some((entry.created, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GALA: Id = Id::from_u128(1);

    fn node(folder: Option<Id>, content: Option<FileContent>) -> FileNode {
        FileNode {
            object: FileNode::object(GALA, Id::from_u128(5)),
            name: "Plan „neu“.pdf".to_owned(),
            folder,
            kind: NodeKind::File(content),
        }
    }

    #[test]
    fn every_state_survives_saving() {
        let content = FileContent {
            hash: [7; 32],
            size: u64::from(u32::MAX) + 1,
        };
        let folder = Some(Id::from_u128(3));
        let goals = [
            FileGoal::New(None),
            FileGoal::New(folder),
            FileGoal::Version(node(None, None)),
            FileGoal::Version(node(folder, Some(content))),
        ];
        let states = [
            WaitingState::Waiting,
            WaitingState::Paused,
            WaitingState::NameTaken(node(folder, Some(content))),
            WaitingState::Changed(node(None, Some(content))),
            WaitingState::Gone,
            WaitingState::Failed("Dafür fehlt das Recht.".to_owned()),
            WaitingState::Entered(content),
        ];
        for goal in &goals {
            for state in &states {
                let file = WaitingFile {
                    id: Id::from_u128(9),
                    project: GALA,
                    name: FileName::new("Plan.pdf").unwrap(),
                    size: content.size,
                    goal: goal.clone(),
                    state: state.clone(),
                };
                let text = to_text(12.5, &file);
                assert_eq!(from_text(&text), Some((12.5, file)));
            }
        }
    }

    #[test]
    fn damaged_entries_are_noticed() {
        let file = WaitingFile {
            id: Id::from_u128(9),
            project: GALA,
            name: FileName::new("Plan.pdf").unwrap(),
            size: 1,
            goal: FileGoal::New(Some(Id::from_u128(3))),
            state: WaitingState::Waiting,
        };
        let text = to_text(1.0, &file);
        let folder = Id::from_u128(3).to_string();
        for (part, damaged) in [
            (folder.as_str(), "x"),
            ("Plan.pdf", ""),
            ("\"waiting\"", "\"unknown\""),
        ] {
            assert!(text.contains(part));
            assert_eq!(from_text(&text.replace(part, damaged)), None);
        }
        assert_eq!(from_text(""), None);
    }
}
