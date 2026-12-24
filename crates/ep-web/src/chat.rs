//! Was die Seite über den Chat weiß: Nachrichten, Gelesenes und Stummes. Bei
//! neuen Nachrichten benachrichtigt sie.

use std::{
    collections::{BTreeMap, HashSet},
    str::FromStr,
    time::Duration,
};

use ep_core::{ChatMessage, ChatState, ChatTarget, Id, Permission};
use ep_web_store::{OutgoingFile, local_time};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    browser::sleep,
    format::count,
    labels::person_name,
    markdown::{parse, plain_text},
    media::summary,
    notification::{self, Notification},
    project_list::display_name,
    route::Route,
    session::{self, Session},
    state::{AppState, Data},
};

/// In dieser Zeit kann ein anderer Tab, in dem der Chat gerade offen ist, die
/// Nachricht als gelesen melden.
const NOTIFY_DELAY: Duration = Duration::from_millis(700);
/// So viele Zeichen einer Nachricht stehen in Listen und Benachrichtigungen.
const EXCERPT: usize = 120;

/// Gelesenes und Stummes gilt je Konto. `chat_sync` gleicht es mit dessen anderen
/// Geräten ab.
#[derive(Clone, Copy)]
pub struct Chat {
    me: Option<Id>,
    /// Alle Nachrichten, die älteste zuerst.
    pub messages: Memo<Vec<ChatMessage>>,
    /// Anzahl der ungelesenen Nachrichten je Chat, auch in stummen.
    pub unread: Memo<BTreeMap<ChatTarget, usize>>,
    /// Was die Person gelesen und stummgeschaltet hat.
    pub personal: RwSignal<ChatState>,
    /// Angefangene Nachrichten, solange die Seite offen ist.
    drafts: StoredValue<BTreeMap<ChatTarget, String>>,
    /// Gilt auch für den gerade offenen Chat. So kann noch etwas dazukommen, das erst
    /// nach dem Verlassen fertig wird, etwa eine Aufnahme.
    draft_files: RwSignal<BTreeMap<ChatTarget, Vec<OutgoingFile>>, LocalStorage>,
}

impl Chat {
    pub fn start(session: Session, data: RwSignal<Data>) -> Self {
        let me = session.account_id();
        let messages = Memo::new(move |_| {
            data.with(|data| match data {
                Data::Ready(snapshot) if me.is_some() => {
                    let mut messages = ChatMessage::all(&snapshot.current);
                    messages.retain(|one| {
                        is_for_me(one, me, |project| {
                            session.may_in(project, Permission::ReadChat)
                        })
                    });
                    messages
                }
                _ => Vec::new(),
            })
        });
        let personal = RwSignal::new(me.map(stored).unwrap_or_default());
        let unread = Memo::new(move |_| {
            let mut unread = BTreeMap::new();
            if let Some(me) = me {
                let personal = personal.read();
                for message in messages
                    .read()
                    .iter()
                    .filter(|one| personal.read.is_unread(one, me))
                {
                    *unread.entry(message.chat_for(me)).or_default() += 1;
                }
            }
            unread
        });
        if let Some(me) = me {
            // Ein anderer Tab hat etwas gelesen oder stummgeschaltet.
            let _ = window_event_listener(ev::storage, move |event| {
                let key = event.key();
                if [marks_key(me), muted_key(me)].map(Some).contains(&key) {
                    merge_into(personal, &stored(me));
                }
            });
        }
        Self {
            me,
            messages,
            unread,
            personal,
            drafts: StoredValue::default(),
            draft_files: RwSignal::new_local(BTreeMap::new()),
        }
    }

    /// `None`, solange es keinen Server gibt. Dann gibt es auch keinen Chat.
    pub const fn me(self) -> Option<Id> {
        self.me
    }

    pub fn is_muted(self, chat: ChatTarget) -> bool {
        self.personal.read().muted.contains(chat)
    }

    pub fn set_muted(self, chat: ChatTarget, muted: bool) {
        self.change(|state| state.muted.set(chat, muted, local_time()));
    }

    /// Ergänzt, was auf einem anderen Gerät oder in einem anderen Tab geschah.
    pub fn add(self, other: &ChatState) {
        self.change(|state| state.merge(other));
    }

    /// Übernimmt die Antwort des Servers auf `sent`.
    ///
    /// Hat sich hier seitdem nichts geändert, gilt sie ganz. Nur so verschwinden
    /// auch Zeiten in der Zukunft, die der Server nicht annimmt.
    pub fn take_over(self, answer: &ChatState, sent: Option<&ChatState>) {
        let Some(me) = self.me else { return };
        let is_unchanged = sent
            .is_some_and(|sent| *sent == stored(me) && *sent == *self.personal.read_untracked());
        if is_unchanged {
            store(me, answer);
            self.personal.set(answer.clone());
        } else {
            self.add(answer);
        }
    }

    /// Ein anderer Tab kann seit dem letzten Mal etwas gespeichert haben.
    fn change(self, change: impl FnOnce(&mut ChatState)) {
        let Some(me) = self.me else { return };
        let mut state = stored(me);
        state.merge(&self.personal.read_untracked());
        change(&mut state);
        store(me, &state);
        if state != *self.personal.read_untracked() {
            self.personal.set(state);
        }
    }

    /// Ungelesenes in allen Chats, die nicht stumm sind.
    pub fn unread_count(self) -> usize {
        let (unread, personal) = (self.unread.read(), self.personal.read());
        let loud = unread
            .iter()
            .filter(|(chat, _)| !personal.muted.contains(**chat));
        loud.map(|(_, number)| number).sum()
    }

    /// Alles in diesem Chat ist jetzt gelesen.
    pub fn mark_read(self, chat: ChatTarget) {
        let Some(me) = self.me else { return };
        if !self.unread.read_untracked().contains_key(&chat) {
            return;
        }
        self.change(|state| {
            for message in self.messages.read_untracked().iter() {
                if message.chat_for(me) == chat {
                    state.read.mark(message, me);
                }
            }
        });
    }

    pub fn draft(self, chat: ChatTarget) -> String {
        self.drafts
            .with_value(|drafts| drafts.get(&chat).cloned().unwrap_or_default())
    }

    pub fn keep_draft(self, chat: ChatTarget, text: String) {
        self.drafts.update_value(|drafts| {
            drafts.insert(chat, text);
        });
    }

    /// Dateien, die in diesem Chat angehängt, aber noch nicht abgeschickt sind.
    pub fn draft_files(self, chat: ChatTarget) -> Vec<OutgoingFile> {
        self.draft_files
            .with(|drafts| drafts.get(&chat).cloned().unwrap_or_default())
    }

    /// Bewirkt nichts mehr, wenn sich die Person inzwischen abgemeldet hat.
    pub fn change_draft_files(self, chat: ChatTarget, change: impl FnOnce(&mut Vec<OutgoingFile>)) {
        self.draft_files
            .try_update(|drafts| change(drafts.entry(chat).or_default()));
    }

    /// Alles, worüber noch niemand Bescheid weiß, sofern es noch da ist.
    fn still_news(self, ids: &HashSet<Id>) -> Vec<ChatMessage> {
        let Some(me) = self.me else { return Vec::new() };
        let personal = self.personal.read_untracked();
        let messages = self.messages.read_untracked();
        let news = messages.iter().filter(|message| {
            ids.contains(&message.id)
                && personal.read.is_unread(message, me)
                && !personal.muted.contains(message.chat_for(me))
        });
        news.cloned().collect()
    }
}

/// Am temporären Server speichert der PC auch Nachrichten, die seine Person nicht lesen
/// darf, denn er gibt sie an andere weiter. Eigene bleiben zu sehen, bis der Hauptserver
/// sie hat.
fn is_for_me(message: &ChatMessage, me: Option<Id>, reads: impl Fn(Id) -> bool) -> bool {
    Some(message.author) == me || message.project().is_none_or(reads)
}

fn merge_into(personal: RwSignal<ChatState>, other: &ChatState) {
    let mut state = personal.get_untracked();
    state.merge(other);
    if state != *personal.read_untracked() {
        personal.set(state);
    }
}

/// Meldet neue Nachrichten, solange die Seite offen ist.
pub fn notify_of_news(state: AppState) {
    let chat = state.chat;
    // Ohne Nachrichten ändert sich `messages` nach dem Laden nicht.
    let is_ready = Memo::new(move |_| state.data.with(|data| matches!(data, Data::Ready(_))));
    Effect::new(move |known: Option<Option<HashSet<Id>>>| {
        let messages = chat.messages.read();
        if !is_ready.get() {
            return known.flatten();
        }
        let all: HashSet<Id> = messages.iter().map(|message| message.id).collect();
        // Beim Öffnen der Seite zeigt schon die Zahl im Menü, was ungelesen ist.
        if let Some(known) = known.flatten() {
            let new: HashSet<Id> = all.difference(&known).copied().collect();
            if !new.is_empty() {
                spawn_local(async move {
                    sleep(NOTIFY_DELAY).await;
                    announce(state, &chat.still_news(&new));
                });
            }
        }
        Some(all)
    });
}

fn announce(state: AppState, news: &[ChatMessage]) {
    let Some((me, newest)) = state.chat.me.zip(news.last()) else {
        return;
    };
    let chat = newest.chat_for(me);
    let from = match chat {
        ChatTarget::Project(_) => {
            let author = person_name(&state.account.read_untracked(), newest.author);
            format!("{author} in {}", chat_name(state, chat))
        }
        ChatTarget::Person(_) => chat_name(state, chat),
    };
    let title = match news.len() {
        1 => from,
        many => count(many as i64, "neue Nachricht", "neue Nachrichten"),
    };
    let text = excerpt(&summary(newest));
    if notification::is_page_in_use() {
        state.notify(format!("{title}: {text}"));
    } else {
        notification::show(Notification {
            title,
            text,
            // Mehrere Tabs melden dieselbe Nachricht. Der Browser zeigt sie so
            // nur einmal.
            tag: newest.id.to_string(),
            route: chat_route(chat),
        });
    }
}

/// Name des Projekts oder der Person.
pub fn chat_name(state: AppState, chat: ChatTarget) -> String {
    match chat {
        ChatTarget::Person(person) => person_name(&state.account.read(), person),
        ChatTarget::Project(id) => {
            let projects = state.projects.read();
            let project = projects.iter().find(|project| project.id == id);
            project.map_or_else(|| "Gelöschtes Projekt".to_owned(), display_name)
        }
    }
}

pub const fn chat_route(chat: ChatTarget) -> Route {
    match chat {
        ChatTarget::Project(id) => Route::ProjectChat(id),
        ChatTarget::Person(id) => Route::DirectChat(id),
    }
}

/// Der Anfang einer Nachricht in einer Zeile, ohne Formatierung.
pub fn excerpt(text: &str) -> String {
    let mut line = plain_text(&parse(text));
    if let Some((end, _)) = line.char_indices().nth(EXCERPT) {
        line.truncate(end);
        line.push('…');
    }
    line
}

fn marks_key(me: Id) -> String {
    format!("chat-read-{me}")
}

fn muted_key(me: Id) -> String {
    format!("chat-muted-{me}")
}

/// Was hier zuletzt gespeichert wurde. Fehlt es oder ist es beschädigt, bleibt es
/// leer, bis der Server antwortet, siehe `chat_sync`.
fn stored(me: Id) -> ChatState {
    fn parse<T: FromStr + Default>(key: &str) -> T {
        let text = session::read(key).and_then(|text| text.parse().ok());
        text.unwrap_or_default()
    }
    ChatState {
        read: parse(&marks_key(me)),
        muted: parse(&muted_key(me)),
    }
}

/// Schreibt nur, was sich geändert hat. Sonst wecken sich zwei Tabs gegenseitig.
fn store(me: Id, state: &ChatState) {
    let before = stored(me);
    if before.read != state.read {
        session::write(&marks_key(me), Some(&state.read.to_string()));
    }
    if before.muted != state.muted {
        session::write(&muted_key(me), Some(&state.muted.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Timestamp, WallTime};

    use super::*;

    #[test]
    fn foreign_messages_need_the_right_to_read() {
        let [me, other, open, closed] = [1, 2, 10, 11].map(Id::from_u128);
        let shows = |author, target| {
            let message = ChatMessage {
                id: Id::from_u128(5),
                target,
                author,
                sent: Timestamp::from_parts(WallTime::from_unix_millis(1), 0, author),
                text: "Hallo".to_owned(),
                attachments: Vec::new(),
            };
            is_for_me(&message, Some(me), |project| project == open)
        };
        assert!(shows(other, ChatTarget::Project(open)));
        assert!(!shows(other, ChatTarget::Project(closed)));
        assert!(shows(me, ChatTarget::Project(closed)));
        assert!(shows(other, ChatTarget::Person(me)));
    }

    #[test]
    fn excerpts_fit_in_one_line() {
        assert_eq!(excerpt("Hallo\n\n  du"), "Hallo du");
        assert_eq!(excerpt("**Um 8** am `Tor`\n- Kabel"), "Um 8 am Tor Kabel");
        let long = excerpt(&"ä".repeat(500));
        assert_eq!(long.chars().count(), EXCERPT + 1);
        assert!(long.ends_with('…'));
    }
}
