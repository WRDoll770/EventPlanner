//! Was die Seite über den Chat weiß: Nachrichten, Gelesenes und Stummes. Bei
//! neuen Nachrichten benachrichtigt sie.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::Duration,
};

use ep_core::{ChatMessage, ChatTarget, Id, ReadMarks, Timestamp, WallTime};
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

/// Gelesenes und Stummes gilt je Konto und nur in diesem Browser.
#[derive(Clone, Copy)]
pub struct Chat {
    me: Option<Id>,
    /// Alle Nachrichten, die älteste zuerst.
    pub messages: Memo<Vec<ChatMessage>>,
    /// Anzahl der ungelesenen Nachrichten je Chat, auch in stummen.
    pub unread: Memo<BTreeMap<ChatTarget, usize>>,
    marks: RwSignal<ReadMarks>,
    pub muted: RwSignal<BTreeSet<ChatTarget>>,
    /// Angefangene Nachrichten, solange die Seite offen ist.
    drafts: StoredValue<BTreeMap<ChatTarget, String>>,
    draft_files: StoredValue<BTreeMap<ChatTarget, Vec<OutgoingFile>>, LocalStorage>,
}

impl Chat {
    pub fn start(session: Session, data: RwSignal<Data>) -> Self {
        let me = session.account_id();
        let messages = Memo::new(move |_| {
            data.with(|data| match data {
                Data::Ready(snapshot) if me.is_some() => ChatMessage::all(&snapshot.current),
                _ => Vec::new(),
            })
        });
        let marks = RwSignal::new(me.map_or_else(|| ReadMarks::new(local_time()), read_marks));
        let muted = RwSignal::new(me.map(read_muted).unwrap_or_default());
        let unread = Memo::new(move |_| {
            let mut unread = BTreeMap::new();
            if let Some(me) = me {
                let marks = marks.read();
                for message in messages
                    .read()
                    .iter()
                    .filter(|one| marks.is_unread(one, me))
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
                if key.as_deref() == Some(&marks_key(me)) {
                    marks.update(|marks| marks.merge(&read_marks(me)));
                } else if key.as_deref() == Some(&muted_key(me)) {
                    muted.set(read_muted(me));
                }
            });
        }
        Self {
            me,
            messages,
            unread,
            marks,
            muted,
            drafts: StoredValue::default(),
            draft_files: StoredValue::new_local(BTreeMap::new()),
        }
    }

    /// `None`, solange es keinen Server gibt. Dann gibt es auch keinen Chat.
    pub const fn me(self) -> Option<Id> {
        self.me
    }

    pub fn is_muted(self, chat: ChatTarget) -> bool {
        self.muted.read().contains(&chat)
    }

    pub fn set_muted(self, chat: ChatTarget, muted: bool) {
        self.muted.update(|all| {
            if muted {
                all.insert(chat);
            } else {
                all.remove(&chat);
            }
        });
        if let Some(me) = self.me {
            session::write(
                &muted_key(me),
                Some(&muted_text(&self.muted.read_untracked())),
            );
        }
    }

    /// Ungelesenes in allen Chats, die nicht stumm sind.
    pub fn unread_count(self) -> usize {
        let (unread, muted) = (self.unread.read(), self.muted.read());
        let loud = unread.iter().filter(|(chat, _)| !muted.contains(chat));
        loud.map(|(_, number)| number).sum()
    }

    /// Alles in diesem Chat ist jetzt gelesen.
    pub fn mark_read(self, chat: ChatTarget) {
        let Some(me) = self.me else { return };
        if !self.unread.read_untracked().contains_key(&chat) {
            return;
        }
        // Ein anderer Tab kann seitdem mehr gelesen haben.
        let mut marks = read_marks(me);
        marks.merge(&self.marks.read_untracked());
        for message in self.messages.read_untracked().iter() {
            if message.chat_for(me) == chat {
                marks.mark(message, me);
            }
        }
        session::write(&marks_key(me), Some(&marks_text(&marks)));
        self.marks.set(marks);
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
            .with_value(|drafts| drafts.get(&chat).cloned().unwrap_or_default())
    }

    pub fn keep_draft_files(self, chat: ChatTarget, files: Vec<OutgoingFile>) {
        self.draft_files.update_value(|drafts| {
            drafts.insert(chat, files);
        });
    }

    /// Alles, worüber noch niemand Bescheid weiß, sofern es noch da ist.
    fn still_news(self, ids: &HashSet<Id>) -> Vec<ChatMessage> {
        let Some(me) = self.me else { return Vec::new() };
        let (marks, muted) = (self.marks.read_untracked(), self.muted.read_untracked());
        let messages = self.messages.read_untracked();
        let news = messages.iter().filter(|message| {
            ids.contains(&message.id)
                && marks.is_unread(message, me)
                && !muted.contains(&message.chat_for(me))
        });
        news.cloned().collect()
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

/// Beim ersten Mal zählt alles Bisherige als gelesen, sonst wäre in einem neuen
/// Browser der ganze alte Chat ungelesen.
fn read_marks(me: Id) -> ReadMarks {
    let stored = session::read(&marks_key(me)).and_then(|text| parse_marks(&text));
    stored.unwrap_or_else(|| {
        let marks = ReadMarks::new(local_time());
        session::write(&marks_key(me), Some(&marks_text(&marks)));
        marks
    })
}

fn read_muted(me: Id) -> BTreeSet<ChatTarget> {
    let text = session::read(&muted_key(me)).unwrap_or_default();
    text.lines().filter_map(parse_chat).collect()
}

fn chat_text(chat: ChatTarget) -> String {
    match chat {
        ChatTarget::Project(id) => format!("project {id}"),
        ChatTarget::Person(id) => format!("person {id}"),
    }
}

fn parse_chat(text: &str) -> Option<ChatTarget> {
    match text.split_once(' ')? {
        ("project", id) => id.parse().ok().map(ChatTarget::Project),
        ("person", id) => id.parse().ok().map(ChatTarget::Person),
        _ => None,
    }
}

fn muted_text(muted: &BTreeSet<ChatTarget>) -> String {
    let lines: Vec<String> = muted.iter().copied().map(chat_text).collect();
    lines.join("\n")
}

/// Erste Zeile: ab wann gezählt wird. Danach je Zeile Zeit, Zähler, Gerät und Chat.
fn marks_text(marks: &ReadMarks) -> String {
    let mut text = marks.since.as_unix_millis().to_string();
    for ((chat, device), sent) in &marks.seen {
        let (time, counter) = (sent.time().as_unix_millis(), sent.counter());
        text.push_str(&format!("\n{time} {counter} {device} {}", chat_text(*chat)));
    }
    text
}

fn parse_marks(text: &str) -> Option<ReadMarks> {
    let mut lines = text.lines();
    let since = WallTime::from_unix_millis(lines.next()?.parse().ok()?);
    let mut marks = ReadMarks::new(since);
    for line in lines {
        let mut parts = line.splitn(4, ' ');
        let time = WallTime::from_unix_millis(parts.next()?.parse().ok()?);
        let counter = parts.next()?.parse().ok()?;
        let device: Id = parts.next()?.parse().ok()?;
        let chat = parse_chat(parts.next()?)?;
        let sent = Timestamp::from_parts(time, counter, device);
        marks.seen.insert((chat, device), sent);
    }
    Some(marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GALA: ChatTarget = ChatTarget::Project(Id::from_u128(9));
    const ALEX: ChatTarget = ChatTarget::Person(Id::from_u128(0x20));

    #[test]
    fn stored_marks_come_back() {
        let mut marks = ReadMarks::new(WallTime::from_unix_millis(5));
        assert_eq!(parse_marks(&marks_text(&marks)), Some(marks.clone()));
        for (chat, device) in [(GALA, 1), (GALA, 2), (ALEX, 1)] {
            let device = Id::from_u128(device);
            let sent = Timestamp::from_parts(WallTime::from_unix_millis(77), 3, device);
            marks.seen.insert((chat, device), sent);
        }
        assert_eq!(parse_marks(&marks_text(&marks)), Some(marks));
        for damaged in ["", "x", "5\n7", "5\n7 1 2 team 3"] {
            assert_eq!(parse_marks(damaged), None, "{damaged}");
        }
    }

    #[test]
    fn stored_chats_come_back() {
        for chat in [GALA, ALEX] {
            assert_eq!(parse_chat(&chat_text(chat)), Some(chat));
        }
        let muted = BTreeSet::from([GALA, ALEX]);
        assert_eq!(muted_text(&muted).lines().count(), 2);
        assert_eq!(parse_chat("team 7"), None);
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
