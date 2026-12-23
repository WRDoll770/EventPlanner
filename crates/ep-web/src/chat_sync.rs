//! Gleicht mit den anderen Geräten der Person ab, was sie im Chat gelesen und
//! stummgeschaltet hat. Auf der Website und in der Desktop-App ist das gleich.

use std::time::Duration;

use ep_core::{ChatState, WallTime};
use ep_web_store::local_time;
use futures_channel::mpsc::{UnboundedReceiver, unbounded};
use futures_util::{
    StreamExt,
    future::{Either, select},
};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::{ApiError, chat_state},
    browser::sleep,
    chat::Chat,
    session::{self, Connection, Session},
};

/// So oft fragt die Seite nach, was auf anderen Geräten gelesen wurde.
const ASK_EVERY: Duration = Duration::from_secs(30);
/// Wer eine Liste von Chats durchgeht, soll nicht bei jedem eine Anfrage auslösen.
const COLLECT: Duration = Duration::from_millis(500);

/// Läuft, solange die Seite offen ist. Ohne Verbindung sammelt sich alles im
/// Speicher des Browsers, siehe [`Chat`].
pub fn start(chat: Chat, session: Session) {
    let (sender, nudges) = unbounded();
    let nudge = move || {
        let _ = sender.unbounded_send(());
    };
    let _ = window_event_listener(ev::focus, {
        let nudge = nudge.clone();
        move |_| nudge()
    });
    let is_online = Memo::new(move |_| session.connection.get() == Connection::Online);
    Effect::new(move || {
        chat.personal.track();
        if is_online.get() {
            nudge();
        }
    });
    let device = Device {
        chat,
        known: None,
        started: first_start(session),
    };
    spawn_local(device.run(is_online, nudges));
}

/// Wann dieser Browser den Chat des Kontos zum ersten Mal geöffnet hat.
///
/// Steht im Speicher des Browsers. War die Seite beim ersten Mal nur kurz offen und
/// der Server hat noch nicht geantwortet, zählte sonst alles bis zum zweiten Mal als
/// gelesen.
fn first_start(session: Session) -> WallTime {
    let now = local_time();
    let Some(me) = session.account_id() else {
        return now;
    };
    let key = format!("chat-since-{me}");
    let stored = session::read(&key).and_then(|text| text.parse().ok());
    if stored.is_none() {
        session::write(&key, Some(&now.as_unix_millis().to_string()));
    }
    stored.map_or(now, WallTime::from_unix_millis)
}

/// Was der Server zuletzt geantwortet hat.
struct Known {
    version: String,
    state: ChatState,
}

struct Device {
    chat: Chat,
    known: Option<Known>,
    started: WallTime,
}

impl Device {
    async fn run(mut self, is_online: Memo<bool>, mut nudges: UnboundedReceiver<()>) {
        loop {
            if is_online.get_untracked() {
                self.exchange().await;
            }
            match select(nudges.next(), Box::pin(sleep(ASK_EVERY))).await {
                Either::Left((None, _)) => return,
                Either::Left((Some(()), _)) => {
                    sleep(COLLECT).await;
                    while nudges.try_recv().is_ok() {}
                }
                Either::Right(_) => {}
            }
        }
    }

    /// Scheitert es, klappt es beim nächsten Mal.
    async fn exchange(&mut self) {
        let mine = self.chat.personal.get_untracked();
        // Ein neuer Browser fragt erst, was es schon gibt.
        let is_new = mine.read.since.is_none();
        let is_changed = self.known.as_ref().is_some_and(|known| known.state != mine);
        let news = (is_changed || self.known.is_none() && !is_new).then_some(&mine);
        // Auf Neues soll der Server immer mit dem ganzen Stand antworten.
        let known = self.known.as_ref().filter(|_| news.is_none());
        let known = known.map(|known| known.version.as_str());
        match chat_state::exchange(known, news).await {
            Ok((version, state)) => {
                if let Some(state) = state {
                    self.chat.take_over(&state, news);
                    self.known = Some(Known { version, state });
                }
                self.begin();
            }
            // Ein älterer Server kennt das noch nicht. Dann gilt jedes Gerät für sich.
            Err(ApiError::NoServer) => self.begin(),
            Err(_) => {}
        }
    }

    /// Auf dem ersten Gerät einer Person zählt alles Bisherige als gelesen. Sonst
    /// wäre dort der ganze alte Chat ungelesen.
    fn begin(&self) {
        if self.chat.personal.read_untracked().read.since.is_none() {
            let mut state = ChatState::default();
            state.read.since = Some(self.started);
            self.chat.add(&state);
        }
    }
}
