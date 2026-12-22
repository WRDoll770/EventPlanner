use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use ep_core::{Action, Change, History, ObjectRef, WallTime};
use ep_json::{Answer, Entry, SyncState, WriteRequest, encode};
use ep_store::Store;

use crate::{
    AppError,
    identity::{Identity, new_id},
};

const DATABASE: &str = "event-planner.db";

/// Speichert und lädt für die Oberfläche.
#[derive(Clone, Debug)]
pub struct Backend {
    store: Store,
    identity: Identity,
}

/// Warum [`Store::save_planned`] nichts gespeichert hat.
enum NotWritten {
    Outdated,
    Failed(AppError),
}

impl Backend {
    /// Öffnet die Daten in `folder` und legt ihn an, falls es ihn nicht gibt.
    pub async fn open(folder: &Path) -> Result<Self, AppError> {
        fs::create_dir_all(folder)?;
        let store = Store::open(folder.join(DATABASE)).await?;
        let identity = Identity::load_or_create(folder)?;
        Ok(Self { store, identity })
    }

    pub async fn load(&self) -> Result<Answer, AppError> {
        self.answer(true).await
    }

    /// Speichert alles aus `request` oder nichts.
    ///
    /// Kannte die Oberfläche nicht den neuesten Stand, bekommt sie ihn und muss
    /// neu entscheiden. Sonst überschriebe sie, was sie nie gesehen hat.
    pub async fn write(&self, request: WriteRequest) -> Result<Answer, AppError> {
        let written = self
            .store
            .save_planned(|history| {
                if !request.has_seen(history) {
                    return Err(NotWritten::Outdated);
                }
                let actions = request.into_actions().ok_or(AppError::InvalidRequest);
                actions
                    .and_then(|actions| self.changes(history, actions))
                    .map_err(NotWritten::Failed)
            })
            .await?;
        match written {
            Ok(()) => self.answer(true).await,
            Err(NotWritten::Outdated) => self.answer(false).await,
            Err(NotWritten::Failed(error)) => Err(error),
        }
    }

    fn changes(
        &self,
        history: &History,
        actions: Vec<(ObjectRef, Action)>,
    ) -> Result<Vec<Change>, AppError> {
        let Identity { device, author } = self.identity;
        let mut history = history.clone();
        let mut changes = Vec::with_capacity(actions.len());
        for (object, action) in actions {
            let content = history.next_change(new_id()?, now(), device, author, object, action)?;
            let change = Change {
                content,
                signature: None,
            };
            history.insert(change.clone());
            changes.push(change);
        }
        Ok(changes)
    }

    async fn answer(&self, done: bool) -> Result<Answer, AppError> {
        // In dieser Reihenfolge zählt eine Änderung nur dann als bestätigt, wenn
        // sie es auch ist, selbst wenn dazwischen etwas dazukommt.
        let history = self.store.load().await?;
        let outbox = self.store.outbox().await?;
        let waiting: BTreeSet<_> = outbox.iter().map(|change| &change.content).collect();
        let entries = history
            .iter()
            .map(|(content, signature)| {
                encode(&Entry {
                    confirmed: !waiting.contains(content),
                    may_resolve: false,
                    // Mit einem Server gleicht die App noch nicht ab.
                    state: SyncState::default(),
                    receipt: None,
                    change: Change {
                        content: content.clone(),
                        signature: signature.cloned(),
                    },
                })
            })
            .collect();
        let Identity { device, author } = self.identity;
        Ok(Answer {
            done,
            entries,
            device: device.to_string(),
            author: author.to_string(),
        })
    }
}

/// Eine Uhr vor 1970 zählt als 1970. Die Reihenfolge der Änderungen stimmt
/// trotzdem, darum kümmert sich [`History::next_change`].
fn now() -> WallTime {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    WallTime::from_unix_millis(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}
