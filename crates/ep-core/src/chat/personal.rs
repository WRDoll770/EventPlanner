//! Was eine Person gelesen und stummgeschaltet hat, zum Abgleich zwischen ihren
//! Geräten. Andere erfahren davon nichts.
//!
//! Als Text steht beides im Speicher des Browsers, in den Anfragen an den Server
//! und in dessen Datenbank.

use std::{collections::BTreeMap, error::Error, fmt, str::FromStr};

use super::{ChatMessage, ChatTarget};
use crate::{Id, Timestamp, WallTime};

/// So viele Einträge merkt sich eine Person höchstens, damit niemand den
/// Speicher des Servers füllt.
const LIMIT: usize = 2000;

const MUTED: &str = "muted";
const LOUD: &str = "loud";

/// Was jemand schon gelesen hat.
///
/// Gemerkt wird je Chat und Gerät der Verfasser die letzte gelesene Nachricht.
/// Ein Zeitpunkt für alle zusammen reicht nicht: Eine Nachricht, die ohne Netz
/// entstand, kommt später an als neuere von anderen und wäre dann nie ungelesen.
/// Vom selben Gerät kommen Nachrichten dagegen immer in ihrer Reihenfolge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadMarks {
    /// Alles bis dahin zählt als gelesen. So ist beim ersten Gerät einer Person
    /// nicht der ganze alte Chat ungelesen. Fehlt, solange das noch niemand
    /// festgelegt hat. Dann ist nichts ungelesen.
    pub since: Option<WallTime>,
    /// Chat und Gerät mit der letzten gelesenen Nachricht.
    pub seen: BTreeMap<(ChatTarget, Id), Timestamp>,
}

impl ReadMarks {
    pub const fn new(since: WallTime) -> Self {
        Self {
            since: Some(since),
            seen: BTreeMap::new(),
        }
    }

    /// Hat `me` die Nachricht noch nicht gelesen? Eigene sind immer gelesen.
    pub fn is_unread(&self, message: &ChatMessage, me: Id) -> bool {
        let key = (message.chat_for(me), message.sent.device());
        let is_seen = self
            .seen
            .get(&key)
            .is_some_and(|last| *last >= message.sent);
        let is_newer = self.since.is_some_and(|since| message.sent.time() > since);
        message.author != me && is_newer && !is_seen
    }

    /// Merkt sich die Nachricht als gelesen und meldet, ob das etwas ändert.
    pub fn mark(&mut self, message: &ChatMessage, me: Id) -> bool {
        let is_unread = self.is_unread(message, me);
        if is_unread {
            let key = (message.chat_for(me), message.sent.device());
            self.seen.insert(key, message.sent);
        }
        is_unread
    }

    /// Übernimmt, was an anderer Stelle gelesen wurde. Gelesenes bleibt gelesen.
    pub fn merge(&mut self, other: &Self) {
        self.since = self.since.max(other.since);
        for (key, sent) in &other.seen {
            let last = self.seen.entry(*key).or_insert(*sent);
            *last = (*last).max(*sent);
        }
        self.tidy();
    }

    /// Lässt weg, was [`Self::since`] schon sagt. Sind es danach noch zu viele
    /// Einträge, zählt auch alles bis zum ältesten davon als gelesen.
    fn tidy(&mut self) {
        if let Some(excess) = self.seen.len().checked_sub(LIMIT + 1) {
            let mut times: Vec<_> = self.seen.values().map(|sent| sent.time()).collect();
            let (_, last_dropped, _) = times.select_nth_unstable(excess);
            self.since = self.since.max(Some(*last_dropped));
        }
        let since = self.since;
        self.seen.retain(|_, sent| Some(sent.time()) > since);
    }
}

/// Welche Chats stumm sind.
///
/// Auch wieder laut gestellte stehen darin. Sonst machte ein Gerät, das davon noch
/// nichts weiß, sie beim Abgleich wieder stumm.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mutes {
    /// Wann die Person den Chat zuletzt umgestellt hat, und ob er seitdem stumm ist.
    pub changes: BTreeMap<ChatTarget, (WallTime, bool)>,
}

impl Mutes {
    pub fn contains(&self, chat: ChatTarget) -> bool {
        self.changes.get(&chat).is_some_and(|(_, muted)| *muted)
    }

    /// Gilt auch dann, wenn die letzte Umstellung von einer Uhr stammt, die vorgeht.
    pub fn set(&mut self, chat: ChatTarget, muted: bool, now: WallTime) {
        let after_last = self.changes.get(&chat).map(|(last, _)| {
            let millis = last.as_unix_millis().saturating_add(1);
            WallTime::from_unix_millis(millis)
        });
        let changed = after_last.map_or(now, |earliest| now.max(earliest));
        self.changes.insert(chat, (changed, muted));
    }

    /// Je Chat gilt die letzte Umstellung, bei gleicher Zeit „stumm“.
    pub fn merge(&mut self, other: &Self) {
        for (chat, change) in &other.changes {
            let last = self.changes.entry(*chat).or_insert(*change);
            *last = (*last).max(*change);
        }
        if self.changes.len() > LIMIT {
            let mut all: Vec<_> = std::mem::take(&mut self.changes).into_iter().collect();
            all.sort_unstable_by_key(|(chat, change)| (*change, *chat));
            self.changes = all.split_off(all.len() - LIMIT).into_iter().collect();
        }
    }
}

/// Der Text ist beschädigt oder stammt nicht von [`ReadMarks`] oder [`Mutes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseChatStateError;

impl fmt::Display for ParseChatStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Die Angaben zu gelesenen oder stummen Chats sind nicht lesbar")
    }
}

impl Error for ParseChatStateError {}

/// Erste Zeile: [`ReadMarks::since`], leer, wenn es fehlt. Danach je Zeile Zeit,
/// Zähler, Gerät und Chat.
impl fmt::Display for ReadMarks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(since) = self.since {
            write!(f, "{}", since.as_unix_millis())?;
        }
        for ((chat, device), sent) in &self.seen {
            let (time, counter) = (sent.time().as_unix_millis(), sent.counter());
            write!(f, "\n{time} {counter} {device} {chat}")?;
        }
        Ok(())
    }
}

impl FromStr for ReadMarks {
    type Err = ParseChatStateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut lines = text.split('\n');
        let since = match lines.next() {
            None | Some("") => None,
            Some(since) => Some(parse_time(since)?),
        };
        let seen = lines.map(parse_seen).collect::<Result<_, _>>()?;
        Ok(Self { since, seen })
    }
}

fn parse_seen(line: &str) -> Result<((ChatTarget, Id), Timestamp), ParseChatStateError> {
    let parts: Vec<&str> = line.splitn(4, ' ').collect();
    let [time, counter, device, chat] = parts[..] else {
        return Err(ParseChatStateError);
    };
    let counter = counter.parse().map_err(|_| ParseChatStateError)?;
    let device = device.parse().map_err(|_| ParseChatStateError)?;
    let chat = chat.parse().map_err(|_| ParseChatStateError)?;
    let sent = Timestamp::from_parts(parse_time(time)?, counter, device);
    Ok(((chat, device), sent))
}

fn parse_time(text: &str) -> Result<WallTime, ParseChatStateError> {
    let millis = text.parse().map_err(|_| ParseChatStateError)?;
    Ok(WallTime::from_unix_millis(millis))
}

/// Je Zeile die Zeit der Umstellung, `muted` oder `loud` und der Chat.
impl fmt::Display for Mutes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (number, (chat, (changed, muted))) in self.changes.iter().enumerate() {
            let (line_break, state) = (
                if number == 0 { "" } else { "\n" },
                if *muted { MUTED } else { LOUD },
            );
            let time = changed.as_unix_millis();
            write!(f, "{line_break}{time} {state} {chat}")?;
        }
        Ok(())
    }
}

/// Browser merkten sich früher nur die stummen Chats, ohne Zeit. Die zählen als
/// älteste Umstellung.
impl FromStr for Mutes {
    type Err = ParseChatStateError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let changes = text.lines().map(|line| {
            if let Ok(chat) = line.parse() {
                return Ok((chat, (WallTime::from_unix_millis(0), true)));
            }
            let parts: Vec<&str> = line.splitn(3, ' ').collect();
            let [time, state, chat] = parts[..] else {
                return Err(ParseChatStateError);
            };
            let muted = match state {
                MUTED => true,
                LOUD => false,
                _ => return Err(ParseChatStateError),
            };
            let chat = chat.parse().map_err(|_| ParseChatStateError)?;
            Ok((chat, (parse_time(time)?, muted)))
        });
        Ok(Self {
            changes: changes.collect::<Result<_, _>>()?,
        })
    }
}

/// Alles, was eine Person zu ihren Chats zwischen ihren Geräten abgleicht.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatState {
    pub read: ReadMarks,
    pub muted: Mutes,
}

impl ChatState {
    /// Die Reihenfolge ist egal, am Ende steht auf jedem Gerät dasselbe.
    pub fn merge(&mut self, other: &Self) {
        self.read.merge(&other.read);
        self.muted.merge(&other.muted);
    }

    /// Ersetzt Zeiten in der Zukunft durch `now`. Sonst wäre nach einem Gerät mit
    /// falscher Uhr lange alles gelesen, oder ein Chat bliebe stumm.
    pub fn limit_to(&mut self, now: WallTime) {
        self.read.since = self.read.since.min(Some(now));
        for (changed, _) in self.muted.changes.values_mut() {
            *changed = (*changed).min(now);
        }
    }
}

#[cfg(test)]
mod tests;
