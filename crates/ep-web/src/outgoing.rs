//! Schickt Nachrichten mit Dateien ab: erst die Dateien, dann die Nachricht.
//!
//! Ohne Netz oder nach dem Schließen der Seite bleibt alles auf dem Gerät und geht
//! beim nächsten Mal weiter.

use std::{cell::Cell, collections::BTreeMap, time::Duration};

use ep_core::{Attachment, ChatMessage, Id};
use ep_web_store::{OutgoingMessage, OutgoingStore, StoreError};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::{StreamExt, future::select};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::ApiError,
    browser::{TabLock, sleep},
    session::Session,
    state::{AppState, on},
    transfer::{self, TransferError},
};

/// So oft sieht die Seite nach, ob ein anderer Tab etwas liegen gelassen hat.
const LOOK_EVERY: Duration = Duration::from_secs(30);
/// So lange wartet sie nach einem Fehler, danach immer doppelt so lange.
const FIRST_PAUSE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub struct Outgoing {
    // Dateien des Browsers sind an diesen Thread gebunden.
    store: StoredValue<Option<OutgoingStore>, LocalStorage>,
    /// Die älteste zuerst.
    pub messages: RwSignal<Vec<OutgoingMessage>, LocalStorage>,
    /// Welche Nachricht gerade hochlädt und wie viel davon fertig ist, von 0 bis 1.
    pub progress: RwSignal<Option<(Id, f64)>>,
    /// Woran Nachrichten gescheitert sind. Sie warten, bis die Person entscheidet.
    pub problems: RwSignal<BTreeMap<Id, String>>,
    wake: StoredValue<Option<UnboundedSender<()>>>,
}

/// Warum eine Nachricht nicht wegging.
enum Problem {
    /// Später noch einmal versuchen.
    Later,
    /// Von selbst wird es nicht besser.
    Refused(String),
}

impl From<TransferError> for Problem {
    fn from(error: TransferError) -> Self {
        match error {
            TransferError::Unreadable => {
                Self::Refused("Eine Datei lässt sich nicht mehr lesen.".to_owned())
            }
            TransferError::Api(error @ ApiError::Refused(_)) => Self::Refused(error.text()),
            TransferError::Api(_) => Self::Later,
        }
    }
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        Self::Refused(error.to_string())
    }
}

impl Outgoing {
    pub fn new() -> Self {
        Self {
            store: StoredValue::new_local(None),
            messages: RwSignal::new_local(Vec::new()),
            progress: RwSignal::new(None),
            problems: RwSignal::default(),
            wake: StoredValue::new(None),
        }
    }

    /// Legt eine Nachricht bereit und beginnt mit dem Senden.
    pub async fn add(self, message: &OutgoingMessage) -> Result<(), StoreError> {
        self.store()?.add(message).await?;
        self.reload().await?;
        self.wake();
        Ok(())
    }

    /// Verwirft eine Nachricht, die noch nicht weg ist.
    pub async fn discard(self, id: Id) -> Result<(), StoreError> {
        self.store()?.remove(id).await?;
        self.forget_problem(id);
        self.reload().await
    }

    pub fn retry(self, id: Id) {
        self.forget_problem(id);
        self.wake();
    }

    fn forget_problem(self, id: Id) {
        self.problems.update(|problems| {
            problems.remove(&id);
        });
    }

    fn store(self) -> Result<OutgoingStore, StoreError> {
        self.store.get_value().ok_or(StoreError::Unavailable)
    }

    async fn reload(self) -> Result<(), StoreError> {
        let messages = self.store()?.all().await?;
        // Sonst baute die Seite alle 30 Sekunden die Vorschau neu auf.
        let ids = |messages: &[OutgoingMessage]| -> Vec<Id> {
            messages.iter().map(|message| message.id).collect()
        };
        if ids(&messages) != ids(&self.messages.read_untracked()) {
            self.messages.set(messages);
        }
        Ok(())
    }

    fn wake(self) {
        self.wake.with_value(|wake| {
            if let Some(wake) = wake {
                let _ = wake.unbounded_send(());
            }
        });
    }
}

/// Beginnt mit dem Senden. Es läuft, solange die Seite offen ist.
pub fn start(state: AppState, session: Session) {
    let Some(account) = session.account_id() else {
        return;
    };
    let outgoing = state.outgoing;
    let (wake, wakes) = unbounded();
    outgoing.wake.set_value(Some(wake));
    Effect::new(move |_| {
        // Bei jeder Änderung. Vielleicht geht jetzt auch eine größere Datei.
        if session.can_send(0) {
            outgoing.wake();
        }
    });
    spawn_local(async move {
        // Klappt es nicht, sagt es der Versuch, etwas zu senden.
        if let Ok(store) = OutgoingStore::open(account).await {
            outgoing.store.set_value(Some(store));
            run(state, session, account, wakes).await;
        }
    });
}

async fn run(state: AppState, session: Session, account: Id, mut wakes: UnboundedReceiver<()>) {
    let outgoing = state.outgoing;
    let mut next_pause = FIRST_PAUSE;
    loop {
        let has_work = || {
            let problems = outgoing.problems.read_untracked();
            let messages = outgoing.messages.read_untracked();
            messages
                .iter()
                .any(|message| !problems.contains_key(&message.id) && can_go(session, message))
        };
        let mut pause = LOOK_EVERY;
        if outgoing.reload().await.is_ok() && has_work() {
            let _lock = TabLock::acquire(&format!("event-planner-outgoing-{account}")).await;
            if send_all(state, session).await {
                next_pause = FIRST_PAUSE;
            } else {
                pause = next_pause;
                next_pause = LOOK_EVERY.min(next_pause * 2);
            }
        }
        let timeout = std::pin::pin!(sleep(pause));
        select(wakes.next(), timeout).await;
        // Mehrere Anstöße auf einmal brauchen nur einen Durchgang.
        while wakes.try_recv().is_ok() {}
    }
}

/// Kommen gerade alle Dateien dieser Nachricht zum Server?
fn can_go(session: Session, message: &OutgoingMessage) -> bool {
    untrack(|| session.can_send(largest_file(message)))
}

pub fn largest_file(message: &OutgoingMessage) -> u64 {
    let sizes = message.files.iter().map(|file| file.data.size() as u64);
    sizes.max().unwrap_or_default()
}

/// Sendet, was da ist. `false`, wenn es später weitergehen muss.
async fn send_all(state: AppState, session: Session) -> bool {
    let outgoing = state.outgoing;
    // Ein anderer Tab kann inzwischen etwas erledigt haben.
    if outgoing.reload().await.is_err() {
        return false;
    }
    for message in outgoing.messages.get_untracked() {
        let has_problem = outgoing.problems.read_untracked().contains_key(&message.id);
        if has_problem || !can_go(session, &message) {
            continue;
        }
        let result = send(state, &message).await;
        outgoing.progress.set(None);
        match result {
            Ok(()) => {}
            Err(Problem::Later) => return false,
            Err(Problem::Refused(reason)) => outgoing.problems.update(|problems| {
                problems.insert(message.id, reason);
            }),
        }
    }
    true
}

async fn send(state: AppState, message: &OutgoingMessage) -> Result<(), Problem> {
    let outgoing = state.outgoing;
    let total: f64 = message.files.iter().map(|file| file.data.size()).sum();
    let done = Cell::new(0.0);
    let mut attachments = Vec::new();
    for file in &message.files {
        let report = |bytes: u64| {
            let share = (done.get() + bytes as f64) / total.max(1.0);
            outgoing.progress.set(Some((message.id, share)));
        };
        report(0);
        let content = transfer::upload(&file.data, report).await?;
        done.set(done.get() + content.size as f64);
        attachments.push(Attachment {
            name: file.name.clone(),
            content,
            voice: file.voice,
        });
    }
    let store = outgoing.store()?;
    // Hat die Person sie inzwischen verworfen, darf sie nicht mehr ankommen.
    if store.contains(message.id).await? {
        let object = ChatMessage::object(message.id);
        let action = ChatMessage::create(message.target, &message.text, &attachments)
            .map_err(|error| Problem::Refused(error.to_string()))?;
        let result = state
            .write(|history| {
                // Steht sie schon da, ging nur das Aufräumen danach schief.
                Ok::<_, std::convert::Infallible>(match history.object_state(object) {
                    Some(_) => Vec::new(),
                    None => on(object, vec![action.clone()]),
                })
            })
            .await?;
        let Ok(()) = result;
        store.remove(message.id).await?;
    }
    outgoing.reload().await?;
    Ok(())
}
