//! Chat: Nachrichten in Projekten und zwischen zwei Personen.
//!
//! Eine Nachricht ist ein Objekt mit einem einzigen Feld, das sich nie ändert.
//! Darum gibt es im Chat keine Konflikte. Löschen lässt sie sich.

mod attachment;
mod personal;

use std::{error::Error, fmt, str::FromStr};

use crate::{
    AccessDenied, Action, Area, ChangeContent, ContentPurpose, Field, History, Id, ObjectRef,
    Permission, Person, Refusal, SharingDenied, Timestamp, Value,
};

pub use attachment::{Attachment, ParseAttachmentError};
pub use personal::{ChatState, Mutes, ParseChatStateError, ReadMarks};

/// Der Chat steht im Verlauf unter dieser Kennung, so wie das Wiki unter seiner.
pub(crate) const CHAT: Id = Id::from_u128(2);

// Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
const MESSAGE: &str = "message";
const PROJECT: &str = "project";
const PERSON: &str = "person";

/// Wohin eine Nachricht geht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChatTarget {
    /// Alle mit dem Recht „Projekt-Chat lesen“ sehen sie.
    Project(Id),
    /// Nur diese Person und der Verfasser sehen sie, die Person nur mit dem Recht
    /// „Direktnachrichten lesen“.
    Person(Id),
}

impl fmt::Display for ChatTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(id) => write!(f, "{PROJECT} {id}"),
            Self::Person(id) => write!(f, "{PERSON} {id}"),
        }
    }
}

/// Der Text nennt keinen Chat in der Form, die [`ChatTarget`] schreibt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseChatTargetError;

impl fmt::Display for ParseChatTargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Das ist kein Chat")
    }
}

impl Error for ParseChatTargetError {}

impl FromStr for ChatTarget {
    type Err = ParseChatTargetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (kind, id) = text.split_once(' ').ok_or(ParseChatTargetError)?;
        let id = id.parse().map_err(|_| ParseChatTargetError)?;
        match kind {
            PROJECT => Ok(Self::Project(id)),
            PERSON => Ok(Self::Person(id)),
            _ => Err(ParseChatTargetError),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: Id,
    pub target: ChatTarget,
    pub author: Id,
    pub sent: Timestamp,
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl ChatMessage {
    /// Höchstlänge in Zeichen.
    pub const MAX_LENGTH: usize = 4000;
    pub const MAX_ATTACHMENTS: usize = 10;

    pub const fn object(id: Id) -> ObjectRef {
        ObjectRef {
            project: CHAT,
            object: id,
        }
    }

    /// Steht unter dieser Kennung eine Nachricht?
    pub fn is_message(object: ObjectRef) -> bool {
        object.project == CHAT
    }

    /// Das Feld, in dem Ziel und Text stehen.
    pub fn field() -> Field {
        Field::new(MESSAGE)
    }

    /// Prüft die Eingabe und liefert die Aktion, die eine neue Nachricht anlegt.
    /// Mit Anhang darf der Text leer sein.
    ///
    /// Ziel, Anhänge und Text stehen zusammen in einem Feld. So kommt nie eine
    /// halbe Nachricht an, und der Server weiß sofort, für wen sie ist.
    pub fn create(
        target: ChatTarget,
        text: &str,
        attachments: &[Attachment],
    ) -> Result<Action, ChatError> {
        let text = text.trim();
        check(text, attachments)?;
        let mut content = target.to_string();
        if !attachments.is_empty() {
            content.push_str(&format!(" {}", attachments.len()));
        }
        for attachment in attachments {
            content.push_str(&format!("\n{attachment}"));
        }
        Ok(Action::Set {
            field: Self::field(),
            value: Value::Text(format!("{content}\n{text}")),
        })
    }

    /// Die Nachricht, die diese Änderung anlegt. `None`, wenn sie keine gültige
    /// Nachricht enthält.
    pub fn from_change(change: &ChangeContent) -> Option<Self> {
        let Action::Set {
            field,
            value: Value::Text(content),
        } = &change.action
        else {
            return None;
        };
        if change.object.project != CHAT || change.object.object == CHAT || *field != Self::field()
        {
            return None;
        }
        let (head, mut text) = content.split_once('\n')?;
        let mut head = head.split(' ');
        let (kind, id) = (head.next()?, head.next()?.parse().ok()?);
        let number = match head.next() {
            None => 0,
            // Nur eine Schreibweise, damit jede Nachricht eindeutig ist.
            Some(number) => (1..=Self::MAX_ATTACHMENTS).find(|one| one.to_string() == number)?,
        };
        if head.next().is_some() {
            return None;
        }
        let target = match kind {
            PROJECT => ChatTarget::Project(id),
            // Sonst zeigte jeder Browser ein Gespräch mit sich selbst.
            PERSON if id != change.author => ChatTarget::Person(id),
            _ => return None,
        };
        let mut attachments = Vec::new();
        for _ in 0..number {
            let (line, rest) = text.split_once('\n')?;
            attachments.push(line.parse().ok()?);
            text = rest;
        }
        check(text, &attachments).ok()?;
        Some(Self {
            id: change.object.object,
            target,
            author: change.author,
            sent: change.timestamp,
            text: text.to_owned(),
            attachments,
        })
    }

    /// `None`, wenn sie unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        let object = Self::object(id);
        if history.object_state(object)?.is_deleted() {
            return None;
        }
        Self::created(history, object)
    }

    /// Alle nicht gelöschten Nachrichten, die älteste zuerst.
    pub fn all(history: &History) -> Vec<Self> {
        let mut messages: Vec<Self> = history
            .objects()
            .filter(|object| object.project == CHAT)
            .filter_map(|object| Self::find(history, object.object))
            .collect();
        messages.sort_by_key(|message| (message.sent, message.id));
        messages
    }

    /// Die Nachricht, wie sie angelegt wurde, auch wenn sie inzwischen gelöscht ist.
    fn created(history: &History, object: ObjectRef) -> Option<Self> {
        history.object_changes(object).find_map(Self::from_change)
    }

    /// Die beiden, die eine Direktnachricht sehen dürfen. `None` bei Nachrichten
    /// in einem Projekt.
    pub const fn only_for(&self) -> Option<[Id; 2]> {
        match self.target {
            ChatTarget::Project(_) => None,
            ChatTarget::Person(person) => Some([self.author, person]),
        }
    }

    /// Das Projekt, in dessen Chat sie steht. `None` bei Direktnachrichten.
    pub const fn project(&self) -> Option<Id> {
        match self.target {
            ChatTarget::Project(project) => Some(project),
            ChatTarget::Person(_) => None,
        }
    }

    /// In welchem Bereich sie steht.
    const fn area(&self) -> Area {
        match self.target {
            ChatTarget::Project(_) => Area::ProjectChat,
            ChatTarget::Person(_) => Area::DirectMessages,
        }
    }

    /// Darf die Person sie lesen? `person` hat die Rechte aus dem Projekt der
    /// Nachricht, siehe [`Person::within`]. Direktnachrichten sehen nur die beiden, auch kein
    /// Admin.
    pub fn is_readable_by(&self, person: Person) -> bool {
        let is_for_them = self
            .only_for()
            .is_none_or(|people| people.contains(&person.account().id()));
        is_for_them
            && person
                .check_reading(self.area(), Self::object(self.id))
                .is_ok()
    }

    /// Darf die Person einen Anhang der Nachricht haben? Zum Anzeigen genügt, dass
    /// sie die Nachricht lesen darf. Zum Speichern und für alles, was sich nicht
    /// anzeigen lässt, muss sie auch Dateien herunterladen dürfen.
    ///
    /// `can_be_shown` sagt, ob Endung und Inhalt zu etwas gehören, das die App selbst
    /// zeigt, siehe [`crate::Preview::fits`].
    pub fn check_attachment(
        &self,
        person: Person,
        purpose: ContentPurpose,
        can_be_shown: bool,
    ) -> Result<(), SharingDenied> {
        if !self.is_readable_by(person) {
            return Err(SharingDenied::NotVisible(AccessDenied::NotShared));
        }
        if purpose == ContentPurpose::Show && can_be_shown {
            return Ok(());
        }
        person
            .check(
                Permission::DownloadFiles,
                self.area().object(Self::object(self.id)),
            )
            .map_err(SharingDenied::Denied)
    }

    /// In welchem Chat `me` die Nachricht sieht. Eine Direktnachricht steht bei
    /// beiden im Chat mit der jeweils anderen Person.
    pub fn chat_for(&self, me: Id) -> ChatTarget {
        match self.target {
            ChatTarget::Person(person) if person == me => ChatTarget::Person(self.author),
            target => target,
        }
    }

    /// Löschen darf der Verfasser, in Projekten auch ein Admin. Direktnachrichten
    /// gehen Admins nichts an.
    pub fn may_delete(&self, person: Id, is_admin: bool) -> bool {
        self.author == person || (is_admin && self.only_for().is_none())
    }
}

fn check(text: &str, attachments: &[Attachment]) -> Result<(), ChatError> {
    if attachments.len() > ChatMessage::MAX_ATTACHMENTS {
        Err(ChatError::TooManyAttachments)
    } else if text.trim().is_empty() && attachments.is_empty() {
        Err(ChatError::Empty)
    } else if text.chars().count() > ChatMessage::MAX_LENGTH {
        Err(ChatError::TooLong)
    } else {
        Ok(())
    }
}

/// Das Projekt, in dessen Chat die Nachricht steht. `None` bei Direktnachrichten.
/// `new` wie bei [`is_direct_message`].
pub(crate) fn project_of_message(
    history: &History,
    object: ObjectRef,
    new: Option<&ChangeContent>,
) -> Option<Id> {
    ChatMessage::created(history, object)
        .or_else(|| ChatMessage::from_change(new?))?
        .project()
}

/// Das Projekt, in dessen Chat diese Änderung etwas schreibt oder löscht. `None` bei
/// Direktnachrichten und immer, wenn es sich nicht sicher sagen lässt.
pub(crate) fn project_of_chat_change(history: &History, change: &ChangeContent) -> Option<Id> {
    let project = project_of_message(history, change.object, Some(change))?;
    // Unter der Kennung einer Nachricht kann noch eine Änderung mit anderem Ziel stehen.
    let fits = change.action == Action::Delete
        || ChatMessage::from_change(change).is_some_and(|new| new.project() == Some(project));
    fits.then_some(project)
}

/// Geht es um eine Direktnachricht? `new` ist die Änderung, um die es geht, falls
/// die Nachricht noch nicht bestätigt ist.
pub(crate) fn is_direct_message(
    history: &History,
    object: ObjectRef,
    new: Option<&ChangeContent>,
) -> bool {
    ChatMessage::created(history, object)
        .or_else(|| ChatMessage::from_change(new?))
        .is_some_and(|message| message.only_for().is_some())
}

/// Die Direktnachricht, die diese Änderung schreibt oder löscht. `None` bei allem
/// anderen und immer, wenn es sich nicht sicher sagen lässt.
///
/// `history` enthält alles, was zu diesem Objekt bekannt ist.
pub fn direct_message_of(history: &History, change: &ChangeContent) -> Option<ChatMessage> {
    let new = ChatMessage::from_change(change);
    let message = if change.action == Action::Delete {
        ChatMessage::created(history, change.object)?
    } else {
        let new = new?;
        // Unter derselben Kennung kann schon eine andere Nachricht stehen.
        ChatMessage::created(history, change.object)
            .is_none_or(|known| known == new)
            .then_some(new)?
    };
    message.only_for().is_some().then_some(message)
}

/// Darf ein Gerät von `me` diese Direktnachricht oder Löschung übernehmen, die ohne
/// Hauptserver ankam?
///
/// `author` ist das Konto, zu dem das Gerät des Verfassers nachweislich gehört, und `to`
/// das Konto, an das sie laut Umschlag geht. `history` wie bei [`direct_message_of`].
pub fn accepts_direct_message(
    history: &History,
    change: &ChangeContent,
    me: Id,
    author: Id,
    to: Id,
) -> bool {
    let Some(message) = direct_message_of(history, change) else {
        return false;
    };
    let is_known = || {
        let mut known = history.object_changes(change.object);
        known.any(|known| known.id == change.id)
    };
    change.author == author
        && message.target == ChatTarget::Person(to)
        && message.author == author
        && [author, to].contains(&me)
        && (is_known() || check_chat_change(history, change, false, false).is_ok())
}

/// Prüft eine Änderung im Chat. `history` enthält alles Bestätigte zu diesem
/// Objekt. Das Recht zum Schreiben ist schon geprüft. `is_recipient_deleted` sagt,
/// ob es das Konto nicht mehr gibt, an das eine Direktnachricht geht.
pub(crate) fn check_chat_change(
    history: &History,
    change: &ChangeContent,
    is_admin: bool,
    is_recipient_deleted: bool,
) -> Result<(), Refusal> {
    let is_new = history.object_changes(change.object).next().is_none();
    if is_new {
        let message = ChatMessage::from_change(change).ok_or(Refusal::InvalidMessage)?;
        // Sonst bliebe sie liegen, ohne dass der Verfasser es erfährt.
        if message.only_for().is_some() && is_recipient_deleted {
            return Err(Refusal::RecipientDeleted);
        }
        return Ok(());
    }
    // Eine Nachricht ändern oder zurückholen geht nicht.
    if change.action != Action::Delete {
        return Err(Refusal::InvalidMessage);
    }
    match ChatMessage::created(history, change.object) {
        Some(message) if message.may_delete(change.author, is_admin) => Ok(()),
        _ => Err(Refusal::ForeignMessage),
    }
}

/// Was an der Eingabe nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatError {
    Empty,
    TooLong,
    TooManyAttachments,
}

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Bitte schreib erst eine Nachricht."),
            Self::TooLong => write!(
                f,
                "Das ist zu lang. Erlaubt sind {} Zeichen.",
                ChatMessage::MAX_LENGTH
            ),
            Self::TooManyAttachments => write!(
                f,
                "Das sind zu viele Dateien. Erlaubt sind {} je Nachricht.",
                ChatMessage::MAX_ATTACHMENTS
            ),
        }
    }
}

impl Error for ChatError {}

#[cfg(test)]
mod tests;
