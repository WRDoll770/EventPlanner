//! Wer darf welche Datei sehen?
//!
//! Eine Freigabe hängt an einer Datei oder einem Ordner. Bei jeder Anfrage wird
//! der Weg vom gewünschten Eintrag nach oben geprüft. Eine Ordnerfreigabe gilt
//! deshalb immer für den Inhalt, der gerade im Ordner liegt: Neues ist sofort
//! dabei, Herausgeschobenes sofort nicht mehr.
//!
//! Annahme: Einzelne Dateien lassen sich nicht von einer Ordnerfreigabe
//! ausnehmen.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map},
    error::Error,
    fmt, iter,
};

use crate::{ContentPurpose, Denied, Id, Object, Permission, Person, WallTime};

mod merged;

pub use merged::{Displaced, DisplacedReason, MergedEntry};

/// Ordner und Dateien eines Projekts mit ihren Freigaben.
///
/// Einen Ordner in sich selbst gibt es nie, weil jede Änderung das prüft.
/// Geladen wird mit [`FileTree::from_merged`].
///
/// Wer einen Baum ändern darf, prüft der Aufrufer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileTree {
    entries: BTreeMap<Id, Entry>,
    /// Paare aus Eintrag und Konto.
    person_shares: BTreeSet<(Id, Id)>,
    links: BTreeMap<Id, ShareLink>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    kind: EntryKind,
    /// `None` ist die oberste Ebene des Projekts.
    parent: Option<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    Folder,
    File,
}

impl FileTree {
    /// Legt einen Ordner an. Ohne `parent` liegt er auf der obersten Ebene.
    pub fn add_folder(&mut self, id: Id, parent: Option<Id>) -> Result<(), TreeError> {
        self.add(id, parent, EntryKind::Folder)
    }

    /// Fügt eine Datei hinzu. Ohne `parent` liegt sie auf der obersten Ebene.
    pub fn add_file(&mut self, id: Id, parent: Option<Id>) -> Result<(), TreeError> {
        self.add(id, parent, EntryKind::File)
    }

    /// Verschiebt eine Datei oder einen Ordner samt Inhalt.
    ///
    /// Freigaben am Eintrag selbst wandern mit. Freigaben der Ordner darüber
    /// gelten nur, solange der Eintrag darin liegt.
    pub fn move_entry(&mut self, id: Id, new_parent: Option<Id>) -> Result<(), TreeError> {
        self.require_entry(id)?;
        self.require_folder(new_parent)?;
        if new_parent.is_some_and(|parent| self.is_within(parent, id)) {
            return Err(TreeError::FolderIntoItself);
        }
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.parent = new_parent;
        }
        Ok(())
    }

    /// Gibt eine Datei oder einen Ordner für ein Konto frei.
    pub fn share_with(&mut self, id: Id, account: Id) -> Result<(), TreeError> {
        self.require_entry(id)?;
        self.person_shares.insert((id, account));
        Ok(())
    }

    /// Nimmt die Freigabe für ein Konto zurück.
    ///
    /// Ist ein Ordner darüber ebenfalls freigegeben, sieht die Person den
    /// Eintrag weiterhin.
    pub fn stop_sharing_with(&mut self, id: Id, account: Id) -> Result<(), TreeError> {
        if self.person_shares.remove(&(id, account)) {
            Ok(())
        } else {
            Err(TreeError::UnknownShare)
        }
    }

    /// Fügt einen Link hinzu.
    ///
    /// Eine Kennung gilt nur für einen Link. So lebt ein zurückgenommener Link
    /// nicht wieder auf.
    pub fn add_link(&mut self, link_id: Id, link: ShareLink) -> Result<(), TreeError> {
        self.require_entry(link.target)?;
        match self.links.entry(link_id) {
            btree_map::Entry::Occupied(_) => Err(TreeError::IdInUse),
            btree_map::Entry::Vacant(slot) => {
                slot.insert(link);
                Ok(())
            }
        }
    }

    /// Nimmt einen Link endgültig zurück.
    pub fn revoke_link(&mut self, link_id: Id) -> Result<(), TreeError> {
        let link = self
            .links
            .get_mut(&link_id)
            .ok_or(TreeError::UnknownShare)?;
        link.revoked = true;
        Ok(())
    }

    /// Darf die angemeldete Person den Eintrag sehen?
    pub fn check_person(&self, person: Person, id: Id) -> Result<(), AccessDenied> {
        let is_shared = self.is_shared_with(id, person.account().id());
        let allowed = self.entries.contains_key(&id) && person.reads_file(id, is_shared);
        allowed.then_some(()).ok_or(AccessDenied::NotShared)
    }

    /// Ist der Eintrag oder ein Ordner darüber für das Konto freigegeben?
    pub fn is_shared_with(&self, id: Id, account: Id) -> bool {
        self.path_up(id)
            .any(|(entry, _)| self.person_shares.contains(&(entry, account)))
    }

    /// Darf die Person den Eintrag freigeben und Freigaben zurücknehmen?
    ///
    /// Dafür braucht sie das Recht „Dateien schreiben“ und muss den Eintrag
    /// selbst sehen. Das Sehen zählt zuerst, sonst verriete die Antwort, dass es
    /// den Eintrag gibt.
    pub fn check_sharing(&self, person: Person, id: Id) -> Result<(), SharingDenied> {
        self.check_person(person, id)
            .map_err(SharingDenied::NotVisible)?;
        person
            .check(Permission::WriteFiles, Object::File(id))
            .map_err(SharingDenied::Denied)
    }

    /// Darf die Person den Inhalt als Datei herunterladen? Dafür muss sie ihn auch
    /// sehen, und das zählt wieder zuerst.
    pub fn check_download(&self, person: Person, id: Id) -> Result<(), SharingDenied> {
        self.check_person(person, id)
            .map_err(SharingDenied::NotVisible)?;
        person
            .check(Permission::DownloadFiles, Object::File(id))
            .map_err(SharingDenied::Denied)
    }

    /// Darf die Person den Inhalt haben? Zum Ansehen genügt es, dass sie die Datei
    /// sieht. Zum Speichern und für alles, was die App nicht zeigen kann, muss sie
    /// auch Dateien herunterladen dürfen, siehe [`crate::Preview`].
    pub fn check_content(
        &self,
        person: Person,
        id: Id,
        purpose: ContentPurpose,
        can_be_shown: bool,
    ) -> Result<(), SharingDenied> {
        if purpose == ContentPurpose::Show && can_be_shown {
            self.check_person(person, id)
                .map_err(SharingDenied::NotVisible)
        } else {
            self.check_download(person, id)
        }
    }

    /// Darf die Person Links nach außen zu dem Eintrag anlegen, ihre Adresse sehen
    /// und sie zurücknehmen?
    ///
    /// Sie muss ihn auch selbst herunterladen dürfen. Sonst käme sie über den
    /// eigenen Link doch an den Inhalt.
    pub fn check_link_sharing(&self, person: Person, id: Id) -> Result<(), SharingDenied> {
        self.check_sharing(person, id)?;
        self.check_download(person, id)
    }

    /// Alle Freigaben für Personen, durch die der Eintrag sichtbar ist: erst am
    /// Eintrag selbst, dann an den Ordnern darüber.
    ///
    /// Admins und Personen mit dem Recht „Alle Dateien lesen“ sehen ihn auch
    /// ohne Freigabe und stehen deshalb nicht unbedingt hier.
    pub fn person_shares(&self, id: Id) -> Vec<PersonShare> {
        self.path_up(id)
            .flat_map(|(entry, _)| {
                let all = (entry, Id::from_u128(0))..=(entry, Id::from_u128(u128::MAX));
                self.person_shares
                    .range(all)
                    .map(|&(entry, account)| PersonShare { entry, account })
            })
            .collect()
    }

    /// Darf jemand den Eintrag über diesen Link sehen?
    ///
    /// Passwort und Anmeldung werden vor dem Eintrag geprüft. Sonst ließe sich
    /// ohne Passwort herausfinden, was im Ordner liegt.
    pub fn check_link(&self, link_id: Id, access: LinkAccess, id: Id) -> Result<(), AccessDenied> {
        let link = self.links.get(&link_id).ok_or(AccessDenied::NotShared)?;
        link.check(access)?;
        self.is_within(id, link.target)
            .then_some(())
            .ok_or(AccessDenied::NotShared)
    }

    fn add(&mut self, id: Id, parent: Option<Id>, kind: EntryKind) -> Result<(), TreeError> {
        self.require_folder(parent)?;
        match self.entries.entry(id) {
            btree_map::Entry::Occupied(_) => Err(TreeError::IdInUse),
            btree_map::Entry::Vacant(slot) => {
                slot.insert(Entry { kind, parent });
                Ok(())
            }
        }
    }

    fn require_entry(&self, id: Id) -> Result<Entry, TreeError> {
        self.entries
            .get(&id)
            .copied()
            .ok_or(TreeError::UnknownEntry)
    }

    fn require_folder(&self, folder: Option<Id>) -> Result<(), TreeError> {
        match folder {
            Some(id) if self.require_entry(id)?.kind == EntryKind::File => {
                Err(TreeError::NotAFolder)
            }
            _ => Ok(()),
        }
    }

    /// Der Eintrag selbst, dann jeder Ordner darüber. Leer, wenn es ihn nicht gibt.
    fn path_up(&self, id: Id) -> impl Iterator<Item = (Id, Entry)> {
        let find = |id: Id| self.entries.get(&id).map(|entry| (id, *entry));
        iter::successors(find(id), move |(_, entry)| entry.parent.and_then(find))
    }

    /// Der Ordner, in dem der Eintrag liegt. `None` auf der obersten Ebene und
    /// für unbekannte Einträge.
    pub fn parent_of(&self, id: Id) -> Option<Id> {
        self.entries.get(&id)?.parent
    }

    /// Ist `id` der Eintrag `top` oder liegt es irgendwo darin?
    pub fn is_within(&self, id: Id, top: Id) -> bool {
        self.path_up(id).any(|(entry, _)| entry == top)
    }
}

/// Ein Link nach außen zu genau einer Datei oder einem Ordner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareLink {
    target: Id,
    protection: LinkProtection,
    expires_at: Option<WallTime>,
    revoked: bool,
}

impl ShareLink {
    /// Ein neuer Link ohne Ablaufdatum.
    pub const fn new(target: Id, protection: LinkProtection) -> Self {
        Self {
            target,
            protection,
            expires_at: None,
            revoked: false,
        }
    }

    /// Ab diesem Zeitpunkt gilt der Link nicht mehr.
    #[must_use]
    pub const fn expiring_at(mut self, end: WallTime) -> Self {
        self.expires_at = Some(end);
        self
    }

    fn check(self, access: LinkAccess) -> Result<(), AccessDenied> {
        if self.revoked {
            return Err(AccessDenied::LinkRevoked);
        }
        if self.expires_at.is_some_and(|end| access.now >= end) {
            return Err(AccessDenied::LinkExpired);
        }
        match self.protection {
            LinkProtection::Open => Ok(()),
            LinkProtection::Password => match access.password {
                PasswordCheck::Correct => Ok(()),
                PasswordCheck::Wrong => Err(AccessDenied::WrongPassword),
                PasswordCheck::Missing => Err(AccessDenied::PasswordRequired),
            },
            LinkProtection::SignIn if access.signed_in => Ok(()),
            LinkProtection::SignIn => Err(AccessDenied::SignInRequired),
        }
    }
}

/// Was ein Link zusätzlich verlangt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkProtection {
    /// Wer den Link kennt, hat Zugriff.
    Open,
    Password,
    /// Jedes angemeldete Konto hat Zugriff.
    SignIn,
}

/// Was beim Aufruf eines Links bekannt ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkAccess {
    pub now: WallTime,
    pub password: PasswordCheck,
    pub signed_in: bool,
}

/// Ergebnis der Passwortprüfung, die der Server vorher erledigt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordCheck {
    Missing,
    Wrong,
    Correct,
}

/// Warum jemand einen Eintrag nicht sehen darf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessDenied {
    /// Nicht freigegeben oder nicht vorhanden. Beides sieht gleich aus, damit
    /// niemand fremde Dateien erraten kann.
    NotShared,
    LinkRevoked,
    LinkExpired,
    PasswordRequired,
    WrongPassword,
    SignInRequired,
}

impl fmt::Display for AccessDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotShared => "Nicht gefunden oder nicht freigegeben",
            Self::LinkRevoked => "Dieser Link wurde zurückgenommen",
            Self::LinkExpired => "Dieser Link ist abgelaufen",
            Self::PasswordRequired => "Für diesen Link brauchst du ein Passwort",
            Self::WrongPassword => "Das Passwort ist falsch",
            Self::SignInRequired => "Für diesen Link musst du dich anmelden",
        })
    }
}

impl Error for AccessDenied {}

/// Eine Freigabe für ein Konto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersonShare {
    /// Die Datei oder der Ordner, an dem die Freigabe hängt.
    pub entry: Id,
    pub account: Id,
}

/// Warum jemand an den Freigaben eines Eintrags nichts ändern darf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharingDenied {
    NotVisible(AccessDenied),
    Denied(Denied),
}

impl fmt::Display for SharingDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotVisible(error) => error.fmt(f),
            Self::Denied(error) => error.fmt(f),
        }
    }
}

impl Error for SharingDenied {}

/// Warum eine Änderung an Ordnern oder Freigaben nicht geht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeError {
    IdInUse,
    UnknownEntry,
    NotAFolder,
    FolderIntoItself,
    UnknownShare,
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IdInUse => "Diese Kennung ist schon vergeben",
            Self::UnknownEntry => "Diese Datei oder diesen Ordner gibt es nicht",
            Self::NotAFolder => "Das Ziel ist kein Ordner",
            Self::FolderIntoItself => "Ein Ordner kann nicht in sich selbst liegen",
            Self::UnknownShare => "Diese Freigabe gibt es nicht",
        })
    }
}

impl Error for TreeError {}

#[cfg(test)]
mod merged_tests;
#[cfg(test)]
mod tests;
