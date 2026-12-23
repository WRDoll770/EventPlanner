//! Benachrichtigt über neue Nachrichten im Chat, auch wenn die Website geschlossen
//! ist. Dafür weckt der Push-Dienst des Browsers das Gerät.
//!
//! Der Dienst erfährt nur, dass es etwas gibt. Die Anfrage an ihn hat gar keinen
//! Inhalt, den Text „Neue Nachricht“ kennt der Browser schon, siehe `sw.js`.

mod answer;
mod api;
mod key;
mod services;

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use ep_core::{ChatMessage, Id, WallTime};
use ep_store::{StoreError, TokenHash};
use futures_util::{StreamExt, stream};
use reqwest::{Url, redirect::Policy};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{debug, error, warn};

use self::{answer::Answer, key::PushKey};
pub use self::{api::endpoints, services::PushServices};
use crate::{
    auth::{now, person_of_session},
    server::AppState,
};

/// So lange sammelt der Server. Wer gerade auf einem anderen Gerät mitliest, hat die
/// Nachricht dann schon gelesen und wird nicht gestört.
const COLLECT: Duration = Duration::from_secs(3);
/// So lange hebt der Dienst es für ein ausgeschaltetes Gerät auf, in Sekunden.
const KEEP_SECONDS: u32 = 24 * 60 * 60;
/// Ein Test hilft nur, solange die Person darauf wartet.
const KEEP_TEST_SECONDS: u32 = 60;
/// So lange muss eine Anmeldung zwischen zwei Tests warten. Sonst könnte jemand den
/// Dienst so oft fragen lassen, dass er den Server für alle sperrt.
const TEST_PAUSE: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(10);
/// So viele Geräte weckt der Server gleichzeitig.
const AT_ONCE: usize = 8;

/// Weshalb der Server ein Gerät weckt.
#[derive(Clone, Copy)]
enum Cause {
    News,
    Test,
}

pub struct Push {
    services: PushServices,
    http: reqwest::Client,
    key: AsyncMutex<Option<PushKey>>,
    /// Nachrichten, über die gleich jemand Bescheid bekommt.
    pending: Mutex<Vec<ChatMessage>>,
    /// Wann welche Anmeldung zuletzt getestet hat.
    tests: Mutex<BTreeMap<TokenHash, Instant>>,
}

impl Push {
    pub fn new(services: PushServices) -> Self {
        let http = reqwest::Client::builder()
            // Sonst könnte ein Dienst den Server Adressen im eigenen Netz abrufen
            // lassen.
            .redirect(Policy::none())
            .timeout(TIMEOUT)
            .build()
            .expect("das Betriebssystem hat keine nutzbaren Zertifikate");
        Self {
            services,
            http,
            key: AsyncMutex::default(),
            pending: Mutex::default(),
            tests: Mutex::default(),
        }
    }

    /// Mit demselben Dienst, aber für einen anderen Stand der Daten.
    pub fn fresh(&self) -> Self {
        Self::new(self.services.clone())
    }

    /// Darf diese Anmeldung schon wieder testen? Wenn ja, zählt es als neuer Test.
    fn begin_test(&self, session: &TokenHash, now: Instant) -> bool {
        let mut tests = self.tests.lock().unwrap_or_else(PoisonError::into_inner);
        tests.retain(|_, last| now.saturating_duration_since(*last) < TEST_PAUSE);
        let is_allowed = !tests.contains_key(session);
        if is_allowed {
            tests.insert(*session, now);
        }
        is_allowed
    }

    /// Meldet neu gespeicherte Nachrichten. Verschickt wird es kurz danach im
    /// Hintergrund.
    pub fn announce(state: &AppState, news: Vec<ChatMessage>) {
        if news.is_empty() {
            return;
        }
        let mut pending = lock(&state.push.pending);
        let is_first = pending.is_empty();
        pending.extend(news);
        if is_first {
            let state = state.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = tokio::time::sleep(COLLECT) => {}
                    () = state.store.closed() => return,
                }
                let news = std::mem::take(&mut *lock(&state.push.pending));
                match wake_recipients(&state, &news).await {
                    Ok(()) | Err(StoreError::RolesChanged) => {}
                    Err(error) => error!(
                        error = &error as &dyn Error,
                        "Benachrichtigungen über den Push-Dienst"
                    ),
                }
            });
        }
    }
}

fn lock(pending: &Mutex<Vec<ChatMessage>>) -> std::sync::MutexGuard<'_, Vec<ChatMessage>> {
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Weckt jedes eingetragene Gerät, für dessen Person etwas dabei ist, genau einmal.
async fn wake_recipients(state: &AppState, news: &[ChatMessage]) -> Result<(), StoreError> {
    let subscriptions = state.store.push_subscriptions(now()).await?;
    let mut endpoints = Vec::new();
    for (session, endpoint) in subscriptions {
        // Rechte, Sperre und Rollen können sich seit dem Einschalten geändert haben.
        let Ok(person) = person_of_session(state, &session).await else {
            continue;
        };
        let account = person.account().id();
        let accesses = state.store.project_accesses(account).await?;
        let mut mine = state.store.chat_state(account).await?;
        // Ein ganz neues Gerät hat noch nicht gemeldet, ab wann es zählt.
        mine.read.since = mine.read.since.or(Some(WallTime::from_unix_millis(0)));
        let is_news = |message: &ChatMessage| {
            message.is_readable_by(accesses.person(person, message.project()))
                && mine.read.is_unread(message, account)
                && !mine.muted.contains(message.chat_for(account))
        };
        if news.iter().any(is_news) {
            endpoints.push(endpoint);
        }
    }
    if endpoints.is_empty() {
        return Ok(());
    }
    stream::iter(endpoints)
        .for_each_concurrent(AT_ONCE, async |endpoint| {
            wake(state, &endpoint, Cause::News).await;
        })
        .await;
    Ok(())
}

/// Weckt ein Gerät und schreibt ins Protokoll, wenn es nicht klappt. `None` heißt, der
/// Server kann es gar nicht erst versuchen.
///
/// Scheitert es, zeigt die Website beim nächsten Öffnen trotzdem, was neu ist.
async fn wake(state: &AppState, endpoint: &str, cause: Cause) -> Option<Answer> {
    // Auch hier, falls eine neuere Version des Servers weniger Dienste zulässt.
    let url = state.push.services.parse(endpoint)?;
    let authorization = match authorization(state, &url).await {
        Ok(authorization) => authorization,
        Err(error) => {
            error!(
                error = &*error as &dyn Error,
                "Der Server kann sich beim Push-Dienst nicht ausweisen"
            );
            return None;
        }
    };
    let answer = request(state, url, authorization, cause).await;
    match &answer {
        Answer::Accepted => debug!("Ein Gerät ist geweckt"),
        answer if answer.is_gone() => {
            if let Err(error) = state.store.forget_push_endpoint(endpoint).await {
                error!(
                    error = &error as &dyn Error,
                    "Eine ungültige Adresse beim Push-Dienst lässt sich nicht löschen"
                );
            }
        }
        Answer::Refused { status, reason } => {
            warn!(%status, reason, "Der Push-Dienst lehnt eine Benachrichtigung ab");
        }
        // Steht schon im Protokoll, dort mit der Ursache.
        Answer::Unreachable => {}
    }
    Some(answer)
}

async fn request(state: &AppState, url: Url, authorization: String, cause: Cause) -> Answer {
    let (topic, keep_seconds) = match cause {
        Cause::News => ("chat", KEEP_SECONDS),
        Cause::Test => ("test", KEEP_TEST_SECONDS),
    };
    let answer = state
        .push
        .http
        .post(url.clone())
        .header("authorization", authorization)
        .header("ttl", keep_seconds)
        .header("urgency", "high")
        // Hebt der Dienst mehrere auf, reicht die letzte.
        .header("topic", topic)
        .header("content-length", 0)
        .send()
        .await;
    match answer {
        Ok(response) => Answer::read(response, &url).await,
        Err(error) => {
            // Die Adresse ist geheim und gehört nicht ins Protokoll.
            let error = error.without_url();
            warn!(
                error = &error as &dyn Error,
                "Der Push-Dienst ist nicht erreichbar"
            );
            Answer::Unreachable
        }
    }
}

async fn authorization(
    state: &AppState,
    url: &Url,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    let mut key = state.push.key.lock().await;
    let secret = state.store.push_secret().await?.ok_or(key::Unusable)?;
    let key = match &mut *key {
        // Nach dem Einspielen einer Kopie von Server 1 kann es ein anderer sein.
        Some(key) if key.is_from(&secret) => key,
        key => key.insert(PushKey::read(secret)?),
    };
    Ok(key.authorization(&url.origin().ascii_serialization(), now())?)
}

/// Der öffentliche Schlüssel für den Browser. Beim ersten Mal entsteht ein neuer.
/// `None`, solange Server 2 einspringt und Server 1 noch keinen hat.
async fn public_key(state: &AppState) -> Result<Option<String>, Box<dyn Error + Send + Sync>> {
    let secret = match state.store.push_secret().await? {
        Some(secret) => secret,
        None if state.provisional_after.is_some() => return Ok(None),
        None => state.store.own_push_secret(&PushKey::generate()?).await?,
    };
    Ok(Some(PushKey::read(secret)?.public()))
}

/// Alle neuen Nachrichten aus gerade gespeicherten Einträgen. `newest` ist die Nummer
/// der letzten Bestätigung davor: Was ein Gerät noch einmal schickt, ist nicht neu.
pub fn new_messages<'a>(
    saved: impl IntoIterator<Item = &'a ep_core::Confirmation>,
    newest: u64,
) -> Vec<ChatMessage> {
    let mut seen = BTreeSet::<Id>::new();
    saved
        .into_iter()
        .filter(|confirmation| confirmation.place.number > newest)
        .filter_map(|confirmation| match &confirmation.accepted.entry {
            ep_core::Entry::Change(change) => ChatMessage::from_change(change),
            ep_core::Entry::Decision(_) => None,
        })
        .filter(|message| seen.insert(message.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_session_waits_between_two_tests() {
        let push = Push::new(PushServices::default());
        let (one, other) = ([1; 32], [2; 32]);
        let start = Instant::now();
        assert!(push.begin_test(&one, start));
        assert!(push.begin_test(&other, start));
        let early = start + TEST_PAUSE - Duration::from_millis(1);
        assert!(!push.begin_test(&one, early));
        // Ein zu früher Versuch verlängert die Pause nicht.
        assert!(push.begin_test(&one, start + TEST_PAUSE));
        assert_eq!(push.tests.lock().unwrap().len(), 1);
    }
}
