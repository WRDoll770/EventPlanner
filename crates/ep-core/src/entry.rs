//! Was nimmt der Hauptserver an, und was legt er dabei fest?
//!
//! Ein Gerät schickt [`Entry`]s. [`judge`] entscheidet über jeden einzeln und
//! liefert ihn mit den Angaben zurück, die nur der Server bestimmen darf: die
//! endgültige Zeit und ob die Person das Recht „Konflikte entscheiden“ hatte.
//! Danach steht beides für alle Geräte fest.

use std::{collections::BTreeSet, error::Error, fmt};

use crate::{
    Action, Area, ChangeContent, ChatMessage, Decision, Decisions, Denied, FileContent, History,
    Id, Object, ObjectRef, Permission, Person, ProjectModel, Rejected, Signature, Term, Timestamp,
    TimestampsExhausted, WallTime,
    chat::{CHAT, check_chat_change, is_direct_message},
    gdtf::{GDTF, check_gdtf_change},
    is_file_change,
    plugin::{AddVersionError, PLUGINS, check_plugin_change, is_plugin_deletion},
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

    /// Woran die Oberfläche den Eintrag erkennt: die Kennung der Änderung, bei einer
    /// Entscheidung die des Konflikts.
    pub const fn key(&self) -> Id {
        match self {
            Self::Change(change) => change.id,
            Self::Decision(decision) => decision.choice.conflict,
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
    /// Bei einer Nachricht im Chat und bei einem Plugin zählt der Inhalt, für den am
    /// meisten nötig ist. Was in einem Plugin schon einmal vorkam, gilt dort als
    /// eigenes, siehe [`crate::plugin_contents`]. Bei einem 3D-Modell geht es um
    /// [`ProjectModel::of_change`]. Zählt nur bei solchen Änderungen.
    pub content: ContentOrigin,
    /// Passt der Inhalt zu den Angaben in der Änderung? Zählt nur bei zwei Arten:
    ///
    /// - Bringt sie eine Datei in die GDTF-Ablage, muss diese gültig sein, und die
    ///   Angaben aus [`crate::GdtfFile`] müssen wirklich darin stehen.
    /// - Nennt sie Bilder eines Plugins, muss jedes das Format haben, das dabei steht.
    pub is_genuine: bool,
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
    /// für sie freigegeben ist.
    Own,
    /// Er ist oder war das 3D-Modell dieses Projekts. Das sehen alle, die Projekte
    /// lesen dürfen.
    Model(Id),
}

impl ContentOrigin {
    /// Hat die Person den Inhalt selbst, oder bekommt sie ihn ohnehin?
    ///
    /// Eine Datei, die sie nur wegen des Rechts auf alle Dateien sieht, zählt nicht.
    pub fn is_open_to(self, person: Person) -> bool {
        match self {
            Self::Unknown | Self::HiddenFile => false,
            Self::Own => true,
            Self::Model(project) => person
                .check(Permission::ReadProjects, Object::Project(project))
                .is_ok(),
        }
    }

    /// Darf die Person den Inhalt für eine Datei verwenden?
    ///
    /// Sonst bekäme jeder, der eine Prüfsumme kennt, mit einer eigenen neuen
    /// Datei Zugriff auf den Inhalt einer fremden. Beide Gründe für ein Nein
    /// sehen von außen gleich aus.
    pub fn allows(self, person: Person, file: Id) -> bool {
        match self {
            Self::HiddenFile => person.reads_file(file, false),
            Self::Unknown | Self::Own | Self::Model(_) => self.is_open_to(person),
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
    let area = area_of(&entry, known.history);
    let (object, permission) = match &entry {
        Entry::Change(change) => {
            let permission = match area {
                Area::Gdtf if change.action == Action::Delete => Permission::DeleteGdtf,
                Area::Plugins if is_plugin_deletion(change) => Permission::DeletePlugins,
                area => area.write(),
            };
            (area.object(change.object), permission)
        }
        Entry::Decision(decision) => (
            Object::Conflict(decision.choice.conflict),
            Permission::ResolveConflicts,
        ),
    };
    person
        .check(permission, object)
        .map_err(|_| Refusal::MissingPermission(permission))?;
    // Zwischen Fassungen wählen kann nur, wer sie sehen darf. Bei Dateien zählen
    // auch Freigaben, das kommt weiter unten.
    if let Entry::Decision(_) = &entry
        && area != Area::Files
    {
        person
            .check_reading(area, entry.object())
            .map_err(|_| Refusal::MissingPermission(area.read()))?;
    }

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
        if has_attachments && !known.content.is_open_to(person) {
            return Err(Refusal::ContentMissing.into());
        }
    }

    if let Entry::Change(change) = &entry
        && change.object.project == GDTF
    {
        check_gdtf_change(change, known.content, known.is_genuine)?;
    }
    if let Entry::Change(change) = &entry
        && change.object.project == PLUGINS
    {
        check_plugin_change(known.history, change, known.content, known.is_genuine)?;
    }

    if changes().any(is_file_change) {
        let is_visible = person.reads_file(entry.object().object, known.is_shared);
        if !is_visible && !completes_new_file(&entry, known.history) {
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

    // Das Modell sehen danach alle, die Projekte lesen dürfen. Wer eine nicht freigegebene Datei nur wegen
    // eines Rechts sieht, darf sie nicht so weitergeben.
    if let Entry::Change(change) = &entry
        && ProjectModel::of_change(change).is_some()
        && !known.content.is_open_to(person)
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

/// Gehört der Eintrag noch zum Anlegen einer Datei oder eines Ordners?
///
/// Inhalt, Name und Ordner kommen als einzelne Änderungen an. Wer nur schreiben
/// darf, sieht die Datei schon nach der ersten nicht mehr. Die übrigen Angaben darf
/// er trotzdem noch machen, solange dort nichts steht.
fn completes_new_file(entry: &Entry, history: &History) -> bool {
    let Entry::Change(change) = entry else {
        return false;
    };
    let Action::Set { field, .. } = &change.action else {
        return false;
    };
    let changes = || history.object_changes(change.object);
    let is_set = changes()
        .any(|known| matches!(&known.action, Action::Set { field: known, .. } if known == field));
    let is_deleted = changes().any(|known| known.action == Action::Delete);
    let creator = changes()
        .min_by_key(|known| known.timestamp)
        .map(|known| known.author);
    is_file_change(change) && !is_set && !is_deleted && creator == Some(change.author)
}

/// In welchem Bereich der Eintrag etwas ändert.
fn area_of(entry: &Entry, history: &History) -> Area {
    let object = entry.object();
    let area = Area::of(object);
    let new = match entry {
        Entry::Change(change) => Some(change),
        Entry::Decision(_) => None,
    };
    let is_file = || {
        let mut changes = history.object_changes(object).chain(new);
        changes.any(is_file_change)
    };
    match area {
        Area::ProjectChat if is_direct_message(history, object, new) => Area::DirectMessages,
        Area::Projects if is_file() => Area::Files,
        area => area,
    }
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
    /// Die Datei ist keine gültige GDTF-Datei, oder die Angaben passen nicht dazu.
    InvalidGdtf,
    /// Eine Angabe zum Plugin ist nicht erlaubt, oder ein Bild ist keins.
    InvalidPlugin,
    /// Die Versionsnummer gab es bei diesem Plugin schon.
    PluginNumberTaken,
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
            Self::InvalidGdtf => {
                f.write_str("Das ist keine gültige GDTF-Datei, oder die Angaben passen nicht dazu")
            }
            Self::InvalidPlugin => {
                f.write_str("Eine Angabe oder ein Bild ist bei Plugins nicht erlaubt")
            }
            Self::PluginNumberTaken => AddVersionError::NumberTaken.fmt(f),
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
