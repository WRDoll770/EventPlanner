//! Schickt Nachrichten mit Dateien ab: erst die Dateien, dann die Nachricht.
//!
//! Solange nur der temporäre Server da ist, nimmt die Desktop-App die Dateien und bringt sie
//! ihm und später dem Hauptserver. Die Nachricht bleibt dann auch hier, bis er sie
//! bestätigt hat. Lehnt er sie ab, ist so noch alles da.
//!
//! Ohne Netz oder nach dem Schließen der Seite bleibt alles auf dem Gerät und geht
//! beim nächsten Mal weiter.

use std::{cell::Cell, collections::BTreeMap, time::Duration};

use ep_core::{Attachment, ChatMessage, ChatTarget, Id};
use ep_web_store::{OutgoingMessage, OutgoingStore, Snapshot, StoreError};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::{StreamExt, future::select};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::ApiError,
    browser::{TabLock, sleep},
    session::Session,
    state::{AppState, Data, on},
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
    /// Was noch nicht im Verlauf steht, das Älteste zuerst.
    pub messages: RwSignal<Vec<OutgoingMessage>, LocalStorage>,
    /// Was schon im Verlauf steht und nur noch auf den Hauptserver wartet.
    entered: RwSignal<Vec<Id>>,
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
            entered: RwSignal::default(),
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
        let all = self.store()?.all().await?;
        let (entered, messages): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|message| message.is_entered);
        let entered: Vec<_> = entered.iter().map(|message| message.id).collect();
        if entered != *self.entered.read_untracked() {
            self.entered.set(entered);
        }
        // Sonst baute die Seite alle 30 Sekunden die Vorschau neu auf.
        let ids = |messages: &[OutgoingMessage]| -> Vec<Id> {
            messages.iter().map(|message| message.id).collect()
        };
        if ids(&messages) != ids(&self.messages.read_untracked()) {
            self.messages.set(messages);
        }
        Ok(())
    }

    /// Steht die Nachricht im Verlauf, und liegen ihre Dateien trotzdem noch auf diesem
    /// Gerät?
    pub fn is_entered(self, id: Id) -> bool {
        self.entered.read().contains(&id)
    }

    /// Räumt weg, was der Hauptserver bestätigt hat. Was er abgelehnt hat, steht danach mit
    /// dem Grund wieder unter den ungesendeten.
    async fn settle(self, state: AppState) -> Result<(), StoreError> {
        for (id, answer) in untrack(|| self.answers(state)) {
            let store = self.store()?;
            match answer {
                Answer::Confirmed => store.remove(id).await?,
                Answer::Refused { reason, changes } => {
                    self.problems.update(|problems| {
                        problems.insert(id, reason);
                    });
                    store.set_entered(id, false).await?;
                    // Der Grund steht jetzt bei der Nachricht.
                    state.discard_refused(&changes).await?;
                    state.alert.set(Some(
                        "Der Server hat eine Nachricht mit Dateien abgelehnt. Im Chat steht, warum."
                            .to_owned(),
                    ));
                }
            }
        }
        self.reload().await
    }

    fn answers(self, state: AppState) -> Vec<(Id, Answer)> {
        let entered = self.entered.read();
        if entered.is_empty() {
            return Vec::new();
        }
        state.data.with(|data| {
            let Data::Ready(snapshot) = data else {
                return Vec::new();
            };
            let answers = entered.iter();
            answers
                .filter_map(|id| Some((*id, answer(snapshot, *id)?)))
                .collect()
        })
    }

    fn wake(self) {
        self.wake.with_value(|wake| {
            if let Some(wake) = wake {
                let _ = wake.unbounded_send(());
            }
        });
    }
}

/// Was der Hauptserver zu einer Nachricht sagt, die schon im Verlauf steht.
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
fn answer(snapshot: &Snapshot, id: Id) -> Option<Answer> {
    let object = ChatMessage::object(id);
    if snapshot.waiting.contains(&object) {
        return None;
    }
    let refused = snapshot.refused.iter();
    let own: Vec<_> = refused
        .filter(|(change, _)| change.object == object)
        .collect();
    let creates = |change| ChatMessage::from_change(change).is_some();
    let Some((_, refusal)) = own.iter().find(|(change, _)| creates(change)) else {
        return Some(Answer::Confirmed);
    };
    Some(Answer::Refused {
        reason: format!("{refusal}."),
        changes: own.iter().map(|(change, _)| change.id).collect(),
    })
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
        let has_pc = session
            .temp_server
            .with(|temp_server| !temp_server.chat_files.is_empty());
        // Steht zuerst da, damit jede Antwort des Hauptservers sofort zählt.
        let has_answer = !outgoing.answers(state).is_empty();
        if has_answer || session.can_send(0) || has_pc {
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
        // Klappt es nicht, kommt es beim nächsten Mal dran.
        let _ = outgoing.settle(state).await;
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

/// Kommen gerade alle Dateien dieser Nachricht zum Hauptserver oder zum temporären Server?
fn can_go(session: Session, message: &OutgoingMessage) -> bool {
    let largest = largest_file(message);
    untrack(|| session.can_send(largest)) || is_kept(session, message)
}

/// Nimmt gerade die App die Dateien dieser Nachricht, damit sie über den temporären Server
/// gehen?
fn is_kept(session: Session, message: &OutgoingMessage) -> bool {
    let project = project_of(message.target);
    untrack(|| session.sends_chat_to_pc(project, largest_file(message)))
}

pub const fn project_of(target: ChatTarget) -> Option<Id> {
    match target {
        ChatTarget::Project(project) => Some(project),
        ChatTarget::Person(_) => None,
    }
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
        let result = send(state, session, &message).await;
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

async fn send(state: AppState, session: Session, message: &OutgoingMessage) -> Result<(), Problem> {
    let outgoing = state.outgoing;
    let is_kept = is_kept(session, message);
    let total: f64 = message.files.iter().map(|file| file.data.size()).sum();
    let done = Cell::new(0.0);
    let mut attachments = Vec::new();
    for file in &message.files {
        let report = |bytes: u64| {
            let share = (done.get() + bytes as f64) / total.max(1.0);
            outgoing.progress.set(Some((message.id, share)));
        };
        report(0);
        let content = if is_kept {
            let content = transfer::content_of(&file.data).await?;
            transfer::store_here::<Problem>(&file.data, content, report).await?;
            content
        } else {
            transfer::upload(&file.data, report).await?
        };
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
        if is_kept {
            store.set_entered(message.id, true).await?;
        } else {
            store.remove(message.id).await?;
        }
    }
    outgoing.reload().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ep_core::{History, Refusal, WallTime};

    use super::*;

    /// Erst wenn der Hauptserver geantwortet hat, dürfen die Dateien hier weg. Nach einer
    /// Ablehnung braucht die Person sie noch.
    #[test]
    fn a_message_stays_here_until_the_main_server_has_answered() {
        let (me, id) = (Id::from_u128(1), Id::from_u128(50));
        let object = ChatMessage::object(id);
        let action = ChatMessage::create(ChatTarget::Project(Id::from_u128(3)), "Hallo", &[]);
        let now = WallTime::from_unix_millis(5);
        let change = History::default()
            .next_change(Id::from_u128(4), now, me, me, object, action.unwrap())
            .unwrap();
        let mut snapshot = Snapshot::default();
        assert_eq!(answer(&snapshot, id), Some(Answer::Confirmed));
        snapshot.waiting.insert(object);
        assert_eq!(answer(&snapshot, id), None);
        snapshot.waiting.clear();
        snapshot.refused.push((change, Refusal::ContentMissing));
        let Some(Answer::Refused { changes, .. }) = answer(&snapshot, id) else {
            panic!("ist abgelehnt");
        };
        assert_eq!(changes, [Id::from_u128(4)]);
    }
}
