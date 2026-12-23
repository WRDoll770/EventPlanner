//! Was nimmt der Hauptserver an, und was legt er dabei fest?
//!
//! Ein Gerät schickt [`Entry`]s. [`judge`] entscheidet über jeden einzeln und
//! liefert ihn mit den Angaben zurück, die nur der Server bestimmen darf: die
//! endgültige Zeit und ob die Person das Recht „Konflikte entscheiden“ hatte.
//! Danach steht beides für alle Geräte fest.

use std::{collections::BTreeSet, error::Error, fmt};

use crate::{
    ChangeContent, ChatMessage, Decision, Decisions, Denied, FileContent, History, Id, Object,
    ObjectRef, Permission, Person, ProjectModel, Rejected, Signature, Term, Timestamp,
    TimestampsExhausted, WallTime, chat::CHAT, chat::check_chat_change, is_file_change,
    stock::STOCK, wiki::WIKI,
};

/// Was Geräte und Server austauschen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Change(ChangeContent),
    /// Eine Antwort auf einen Konflikt.
    Decision(Decision),
}

impl Entry {
    pub const fn timestamp(&self) -> Timestamp {
        match self {
            Self::Change(change) => change.timestamp,
            Self::Decision(decision) => decision.timestamp,
        }
    }

    pub const fn author(&self) -> Id {
        match self {
            Self::Change(change) => change.author,
            Self::Decision(decision) => decision.author,
        }
    }

    pub const fn object(&self) -> ObjectRef {
        match self {
            Self::Change(change) => change.object,
            Self::Decision(decision) => decision.choice.object,
        }
    }

    #[must_use]
    pub fn with_timestamp(mut self, timestamp: Timestamp) -> Self {
        match &mut self {
            Self::Change(change) => change.timestamp = timestamp,
            Self::Decision(decision) => decision.timestamp = timestamp,
        }
        self
    }
}

/// Ein angenommener Eintrag mit allem, was der Hauptserver festgelegt hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accepted {
    /// Mit der endgültigen Zeit.
    pub entry: Entry,
    /// Der Zeitstempel, den das Gerät vergeben hatte. Nur damit passt die
    /// Unterschrift des Geräts zum Eintrag.
    pub written_at: Timestamp,
    /// Hatte die Person das Recht „Konflikte entscheiden“? Gebraucht wird das
    /// für [`crate::ConflictView::new`].
    pub may_resolve: bool,
}

impl Accepted {
    /// Der Eintrag, wie ihn das Gerät geschrieben und unterschrieben hat.
    pub fn original(&self) -> Entry {
        self.entry.clone().with_timestamp(self.written_at)
    }
}

/// Endgültige Bestätigung des Hauptservers für einen Eintrag.
///
/// Sie enthält alles, um sie ohne Verbindung zum Hauptserver zu prüfen und an
/// andere Geräte weiterzugeben.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub accepted: Accepted,
    /// Unterschrift des Geräts über [`Accepted::original`].
    pub device_signature: Signature,
    pub place: Place,
    /// Unterschrift des Hauptservers über alles Vorige.
    pub server_signature: Signature,
}

/// Platz eines Eintrags in der Reihenfolge des Hauptservers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    /// Nummer der Serverliste, die beim Bestätigen galt.
    pub term: Term,
    /// Zählt ohne Lücke ab 1.
    pub number: u64,
}

/// Was der Hauptserver schon endgültig gespeichert hat.
#[derive(Clone, Copy, Debug)]
pub struct Known<'a> {
    /// Alle Änderungen an dem Objekt, um das es geht.
    pub history: &'a History,
    /// Alle angenommenen Entscheidungen zu diesem Objekt.
    pub decisions: &'a Decisions,
    /// Die Änderungen daran, deren Verfasser entscheiden durften.
    pub may_resolve: &'a BTreeSet<Id>,
    /// Ist das Objekt für die Person freigegeben? Zählt nur, wenn es eine Datei
    /// oder ein Ordner ist, siehe [`crate::ProjectFiles::is_shared_with`].
    pub is_shared: bool,
    /// Gibt es das Konto nicht mehr, an das eine neue Direktnachricht geht? Zählt
    /// nur bei so einer Nachricht.
    pub is_recipient_deleted: bool,
    /// Woher die Person den Inhalt hat, den [`FileContent::of_change`] nennt.
    /// Bei einer Nachricht im Chat [`ContentOrigin::Own`] nur, wenn das für alle
    /// Anhänge gilt. Bei einem 3D-Modell geht es um [`ProjectModel::of_change`]. Zählt nur bei solchen Änderungen.
    pub content: ContentOrigin,
    /// Der größte Zeitstempel überhaupt.
    pub latest: Option<Timestamp>,
}

/// Was der Hauptserver über einen Inhalt weiß, den eine Person verwenden will.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContentOrigin {
    /// Die Person hat ihn nicht hochgeladen, und keine Datei verwendet ihn.
    #[default]
    Unknown,
    /// Nur Dateien, die nicht für die Person freigegeben sind, verwenden ihn.
    HiddenFile,
    /// Die Person hat ihn selbst hochgeladen, oder eine Datei verwendet ihn, die
    /// für sie freigegeben ist, oder er ist oder war das 3D-Modell eines Projekts.
    Own,
}

impl ContentOrigin {
    /// Darf die Person den Inhalt für eine Datei verwenden?
    ///
    /// Sonst bekäme jeder, der eine Prüfsumme kennt, mit einer eigenen neuen
    /// Datei Zugriff auf den Inhalt einer fremden. Beide Gründe für ein Nein
    /// sehen von außen gleich aus.
    pub fn allows(self, person: Person, file: Id) -> bool {
        match self {
            Self::Unknown => false,
            Self::HiddenFile => person
                .check(Permission::ViewAllFiles, Object::File(file))
                .is_ok(),
            Self::Own => true,
        }
    }
}

/// Prüft einen neuen Eintrag, der von `person` stammt.
///
/// Die Unterschrift muss vorher geprüft sein. Ob der Eintrag schon gespeichert
/// ist, muss der Aufrufer ebenfalls vorher nachsehen: Eine Wiederholung wird
/// einfach noch einmal bestätigt, auch wenn das Recht inzwischen fehlt.
pub fn judge(
    person: Person,
    entry: Entry,
    now: WallTime,
    known: Known<'_>,
) -> Result<Accepted, NotAccepted> {
    if entry.author() != person.account().id() {
        return Err(NotAccepted::WrongAuthor);
    }
    let changes = || known.history.object_changes(entry.object());
    let (object, permission) = match &entry {
        Entry::Change(change) if change.object.project == STOCK => (
            Object::Material(change.object.object),
            Permission::EditMaterial,
        ),
        Entry::Change(change) if change.object.project == WIKI => {
            (Object::WikiPage(change.object.object), Permission::EditWiki)
        }
        Entry::Change(change) if change.object.project == CHAT => (
            Object::ChatMessage(change.object.object),
            Permission::WriteChat,
        ),
        Entry::Change(change) => (
            Object::Project(change.object.project),
            Permission::EditProjects,
        ),
        Entry::Decision(decision) => (
            Object::Conflict(decision.choice.conflict),
            Permission::ResolveConflicts,
        ),
    };
    person
        .check(permission, object)
        .map_err(|_| Refusal::MissingPermission(permission))?;

    if let Entry::Change(change) = &entry
        && change.object.project == CHAT
    {
        check_chat_change(
            known.history,
            change,
            person.is_admin(),
            known.is_recipient_deleted,
        )?;
        // Den Inhalt einer Datei, die nicht freigegeben ist, darf auch jemand mit
        // Zugriff auf alle nicht so weitergeben.
        let has_attachments =
            ChatMessage::from_change(change).is_some_and(|message| !message.attachments.is_empty());
        if has_attachments && known.content != ContentOrigin::Own {
            return Err(Refusal::ContentMissing.into());
        }
    }

    if changes().any(is_file_change) {
        let sees_all_files = person
            .check(
                Permission::ViewAllFiles,
                Object::File(entry.object().object),
            )
            .is_ok();
        if !known.is_shared && !sees_all_files {
            return Err(Refusal::FileNotShared.into());
        }
    } else if let Entry::Change(change) = &entry
        && is_file_change(change)
        && changes().next().is_some()
    {
        // Sonst ließe sich zum Beispiel eine Aufgabe vor allen anderen verstecken.
        return Err(Refusal::DuplicateId.into());
    }
    if let Entry::Change(change) = &entry
        && FileContent::of_change(change).is_some()
        && !known.content.allows(person, change.object.object)
    {
        return Err(Refusal::ContentMissing.into());
    }

    // Das Modell sehen danach alle. Wer eine nicht freigegebene Datei nur wegen
    // eines Rechts sieht, darf sie nicht so weitergeben.
    if let Entry::Change(change) = &entry
        && ProjectModel::of_change(change).is_some()
        && known.content != ContentOrigin::Own
    {
        return Err(Refusal::ContentMissing.into());
    }

    let refers_to = match &entry {
        Entry::Change(change) => &change.seen,
        Entry::Decision(decision) => &decision.choice.contenders,
    };
    let newest_known = changes()
        .filter(|change| refers_to.contains(&change.id))
        .map(|change| change.timestamp)
        .max();
    let written_at = entry.timestamp();
    let timestamp = written_at.settle(now, newest_known, known.latest)?;
    let entry = entry.with_timestamp(timestamp);

    if let Entry::Decision(decision) = &entry {
        let may_resolve = |change: &ChangeContent| known.may_resolve.contains(&change.id);
        known
            .decisions
            .clone()
            .accept(known.history, &may_resolve, person, decision.clone())
            .map_err(|rejected| match rejected {
                Rejected::AlreadyDecided(_) => Refusal::AlreadyDecided.into(),
                Rejected::Outdated => Refusal::Outdated.into(),
                Rejected::Denied(_) => Refusal::MissingPermission(permission).into(),
                Rejected::WrongAuthor => NotAccepted::WrongAuthor,
            })?;
    }
    let conflict = Object::Conflict(entry.object().object);
    Ok(Accepted {
        entry,
        written_at,
        may_resolve: person.check(Permission::ResolveConflicts, conflict).is_ok(),
    })
}

/// Prüft einen Eintrag, den der Hauptserver schon einmal bestätigt hatte und nach
/// dem Einspielen eines Backups nicht mehr kennt.
///
/// Dass die Bestätigung echt ist, muss vorher geprüft sein. Sie belegt auch, dass
/// der Verfasser das nötige Recht hatte. Es zählt also nicht, ob er es heute noch
/// hat, genau wie bei allem, was im Backup steht. Zeit und `may_resolve` bleiben,
/// wie sie damals festgelegt wurden.
pub fn readmit(accepted: Accepted, known: Known<'_>) -> Result<Accepted, NotAccepted> {
    if let Entry::Decision(decision) = &accepted.entry {
        known
            .decisions
            .check_returned(&decision.choice)
            .map_err(|_| Refusal::AlreadyDecided)?;
    }
    Ok(accepted)
}

/// Warum der Hauptserver einen Eintrag endgültig ablehnt.
///
/// Das Gerät erfährt den Grund und zeigt den Eintrag weiter an. In den
/// gemeinsamen Stand kommt er nicht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    MissingPermission(Permission),
    /// Unter dieser Kennung ist schon etwas anderes gespeichert.
    DuplicateId,
    /// Jemand anderes hat den Konflikt zuerst entschieden.
    AlreadyDecided,
    /// Der Konflikt besteht so nicht mehr.
    Outdated,
    /// Der Eintrag ist zu groß zum Übertragen.
    TooLarge,
    /// Die Person hat keinen Zugriff auf die Datei oder den Ordner.
    FileNotShared,
    /// Im Chat lässt sich nur Neues schreiben oder etwas löschen.
    InvalidMessage,
    /// Das Konto, an das die Direktnachricht geht, gibt es nicht mehr.
    RecipientDeleted,
    /// Die Nachricht im Chat stammt von jemand anderem.
    ForeignMessage,
    /// Die Person hat den Inhalt der Datei nicht hochgeladen und sieht ihn auch
    /// nicht in einer anderen Datei.
    ContentMissing,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPermission(permission) => Denied::MissingPermission(*permission).fmt(f),
            Self::DuplicateId => {
                f.write_str("Unter derselben Kennung ist schon etwas anderes gespeichert")
            }
            Self::AlreadyDecided => f.write_str("Jemand anderes hat zuerst entschieden"),
            Self::Outdated => Rejected::Outdated.fmt(f),
            Self::TooLarge => f.write_str("Der Inhalt ist zu groß"),
            Self::FileNotShared => {
                f.write_str("Du hast keinen Zugriff auf diese Datei oder diesen Ordner")
            }
            Self::InvalidMessage => f.write_str("Das ist keine gültige Nachricht für den Chat"),
            Self::RecipientDeleted => {
                f.write_str("Die Person hat kein Konto mehr und bekommt die Nachricht nicht")
            }
            Self::ForeignMessage => f.write_str("Diese Nachricht im Chat darfst du nicht löschen"),
            Self::ContentMissing => f.write_str(
                "Der Inhalt der Datei ist nicht hochgeladen. Bitte lade sie noch einmal hoch",
            ),
        }
    }
}

impl Error for Refusal {}

/// [`judge`] nimmt den Eintrag nicht an.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotAccepted {
    /// Endgültig, das Gerät darf ihn aus dem Postausgang nehmen.
    Refused(Refusal),
    /// Der Eintrag nennt eine andere Person als die angemeldete. Er bleibt im
    /// Postausgang, bis sich diese Person anmeldet.
    WrongAuthor,
    TimestampsExhausted,
}

impl fmt::Display for NotAccepted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => refusal.fmt(f),
            Self::WrongAuthor => f.write_str("Der Eintrag stammt von einer anderen Person"),
            Self::TimestampsExhausted => TimestampsExhausted.fmt(f),
        }
    }
}

impl Error for NotAccepted {}

impl From<Refusal> for NotAccepted {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<TimestampsExhausted> for NotAccepted {
    fn from(_: TimestampsExhausted) -> Self {
        Self::TimestampsExhausted
    }
}

#[cfg(test)]
mod tests;
