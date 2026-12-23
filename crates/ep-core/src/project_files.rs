//! Dateien und Ordner eines Projekts: wie sie im Verlauf stehen.
//!
//! Jede Datei und jeder Ordner ist ein eigenes Objekt. Arbeiten zwei Personen
//! an verschiedenen Dateien, stören sie sich deshalb nie. Der Inhalt selbst
//! liegt in der Dateiablage, im Verlauf stehen nur Prüfsumme und Größe.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    str::FromStr,
};

use crate::{
    AccessDenied, Action, ChangeContent, ConflictView, ContentPurpose, Displaced, Field, FileTree,
    History, Id, MergedEntry, Object, ObjectRef, ObjectState, Permission, Person, SharingDenied,
    Timestamp, TreeError, UpdateError, Value,
    edit::{Edit, changes},
};

// Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
// An ihnen erkennt man auch, ob ein Objekt eine Datei oder ein Ordner ist.
const FILE_NAME: &str = "file.name";
const FILE_FOLDER: &str = "file.folder";
const FILE_CONTENT: &str = "file.content";
const FOLDER_NAME: &str = "folder.name";
const FOLDER_FOLDER: &str = "folder.folder";

/// Macht diese Änderung ihr Objekt zu einer Datei oder einem Ordner?
///
/// Ein Projekt selbst ist nie eine Datei, egal was jemand daran schreibt.
pub fn is_file_change(change: &ChangeContent) -> bool {
    let ObjectRef { project, object } = change.object;
    let Action::Set { field, .. } = &change.action else {
        return false;
    };
    let is_file_field = ["file.", "folder."]
        .iter()
        .any(|start| field.as_str().starts_with(start));
    is_file_field && object != project
}

/// Eine Datei oder ein Ordner, wie er sich aus dem Verlauf ergibt.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileNode {
    pub object: ObjectRef,
    /// Leer nur, wenn der Verlauf unvollständig oder beschädigt ist.
    pub name: String,
    /// Der gewünschte Ordner. Wo der Eintrag wirklich liegt, sagt
    /// [`ProjectFiles::tree`].
    pub folder: Option<Id>,
    pub kind: NodeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Folder,
    /// Der Inhalt fehlt nur, wenn der Verlauf unvollständig oder beschädigt ist.
    File(Option<FileContent>),
}

/// Eine einzeln änderbare Angabe. Ordner haben keinen Inhalt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileField {
    Name,
    Folder,
    Content,
}

impl FileField {
    pub const ALL: [Self; 3] = [Self::Name, Self::Folder, Self::Content];

    /// Das Feld einer Datei, zum Beispiel um einen Konflikt zuzuordnen.
    pub fn of_file(self) -> Field {
        Field::new(match self {
            Self::Name => FILE_NAME,
            Self::Folder => FILE_FOLDER,
            Self::Content => FILE_CONTENT,
        })
    }

    /// Das Feld eines Ordners. `None` für den Inhalt.
    pub fn of_folder(self) -> Option<Field> {
        match self {
            Self::Name => Some(Field::new(FOLDER_NAME)),
            Self::Folder => Some(Field::new(FOLDER_FOLDER)),
            Self::Content => None,
        }
    }
}

impl FileNode {
    pub const fn object(project: Id, id: Id) -> ObjectRef {
        ObjectRef {
            project,
            object: id,
        }
    }

    /// `None`, wenn es den Eintrag nicht oder nicht mehr gibt.
    ///
    /// Damit Konflikte und Entscheidungen zählen, gehört hier der Verlauf aus
    /// [`ConflictView::current`] hinein.
    pub fn find(history: &History, object: ObjectRef) -> Option<Self> {
        let state = history.object_state(object)?;
        if state.is_deleted() {
            return None;
        }
        Self::from_state(object, &state).map(|(node, _)| node)
    }

    /// Wie [`Self::find`], findet aber auch gelöschte Einträge.
    pub fn find_with_deleted(history: &History, object: ObjectRef) -> Option<Self> {
        let state = history.object_state(object)?;
        Self::from_state(object, &state).map(|(node, _)| node)
    }

    /// Aktionen, die einen neuen Ordner anlegen.
    pub fn create_folder(name: &FileName, folder: Option<Id>) -> Vec<Action> {
        let mut actions = vec![set(FOLDER_NAME, name.value())];
        actions.extend(folder.map(|id| set(FOLDER_FOLDER, Value::Id(id))));
        actions
    }

    /// Aktionen, die eine neue Datei anlegen. Ihr Inhalt muss schon in der
    /// Dateiablage liegen.
    pub fn create_file(name: &FileName, folder: Option<Id>, content: FileContent) -> Vec<Action> {
        let mut actions = vec![
            set(FILE_CONTENT, content.value()),
            set(FILE_NAME, name.value()),
        ];
        actions.extend(folder.map(|id| set(FILE_FOLDER, Value::Id(id))));
        actions
    }

    /// Aktionen, die den Eintrag umbenennen. `self` ist der Stand, den die
    /// Person gesehen hat, sonst wie [`crate::ProjectDetails::update`].
    pub fn rename(
        &self,
        now: Option<&Self>,
        name: &FileName,
    ) -> Result<Vec<Action>, UpdateError<FileField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let field = match self.kind {
            NodeKind::Folder => FOLDER_NAME,
            NodeKind::File(_) => FILE_NAME,
        };
        let edit = Edit {
            field: FileField::Name,
            before: Value::Text(self.name.clone()),
            now: Value::Text(now.name.clone()),
            new: name.value(),
        };
        changes([edit], |_| Field::new(field)).map_err(UpdateError::ChangedMeanwhile)
    }

    /// Aktionen, die einer Datei eine neue Fassung geben. Die alte bleibt im
    /// Verlauf. `self` ist der Stand, auf dem die neue Fassung beruht.
    ///
    /// Bei einem Ordner entsteht nichts.
    pub fn replace_content(
        &self,
        now: Option<&Self>,
        content: FileContent,
    ) -> Result<Vec<Action>, UpdateError<FileField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let (NodeKind::File(before), NodeKind::File(now)) = (self.kind, now.kind) else {
            return Ok(Vec::new());
        };
        let value = |content: Option<FileContent>| content.map_or(Value::Empty, FileContent::value);
        let edit = Edit {
            field: FileField::Content,
            before: value(before),
            now: value(now),
            new: content.value(),
        };
        changes([edit], FileField::of_file).map_err(UpdateError::ChangedMeanwhile)
    }

    /// Auch für Gelöschtes. Dazu kommt, wann der Eintrag zuletzt einsortiert
    /// wurde.
    pub(crate) fn from_state(
        object: ObjectRef,
        state: &ObjectState<'_>,
    ) -> Option<(Self, Timestamp)> {
        if object.object == object.project {
            return None;
        }
        let find = |name: &str| {
            let change = state.fields.get(&Field::new(name))?.current;
            match &change.action {
                Action::Set { value, .. } => Some((value, change.timestamp)),
                _ => None,
            }
        };
        // Es reicht eine einzige Angabe, damit auch ein erst halb
        // angekommener Eintrag zu sehen ist.
        let content = find(FILE_CONTENT);
        let file = [content, find(FILE_NAME), find(FILE_FOLDER)];
        let folder = [find(FOLDER_NAME), find(FOLDER_FOLDER)];
        let (name, parent, kind) = if file.iter().any(Option::is_some) {
            let content = content.and_then(|(value, _)| FileContent::read(value));
            (file[1], file[2], NodeKind::File(content))
        } else {
            (folder[0], folder[1], NodeKind::Folder)
        };
        let any_time = file.into_iter().chain(folder).flatten().next()?.1;
        let node = Self {
            object,
            name: match name {
                Some((Value::Text(name), _)) => name.clone(),
                _ => String::new(),
            },
            folder: match parent {
                Some((Value::Id(id), _)) => Some(*id),
                _ => None,
            },
            kind,
        };
        Some((node, parent.map_or(any_time, |(_, time)| time)))
    }
}

/// Alle Dateien und Ordner eines Projekts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFiles {
    pub nodes: BTreeMap<Id, FileNode>,
    /// Wo jeder Eintrag liegt, noch ohne Freigaben.
    pub tree: FileTree,
    /// Einträge, die nicht im gewünschten Ordner liegen können.
    pub displaced: Vec<Displaced>,
    /// Gelöschte Einträge mit dem Ordner, in dem sie zuletzt lagen.
    deleted: BTreeMap<Id, Option<Id>>,
    /// Freigaben für alles, was nicht in `tree` steht.
    other_shares: BTreeSet<(Id, Id)>,
}

impl ProjectFiles {
    /// Damit Konflikte und Entscheidungen zählen, gehört hier der Verlauf aus
    /// [`ConflictView::current`] hinein.
    pub fn from_history(history: &History, project: Id) -> Self {
        let mut nodes = BTreeMap::new();
        let mut entries = BTreeMap::new();
        let mut deleted = BTreeMap::new();
        for object in history.objects().filter(|o| o.project == project) {
            let Some(state) = history.object_state(object) else {
                continue;
            };
            let Some((node, placed_at)) = FileNode::from_state(object, &state) else {
                continue;
            };
            if state.is_deleted() {
                deleted.insert(object.object, node.folder);
                continue;
            }
            let entry = MergedEntry {
                is_folder: node.kind == NodeKind::Folder,
                parent: node.folder,
                placed_at,
            };
            entries.insert(object.object, entry);
            nodes.insert(object.object, node);
        }
        let (tree, displaced) = FileTree::from_merged(&entries);
        Self {
            nodes,
            tree,
            displaced,
            deleted,
            other_shares: BTreeSet::new(),
        }
    }

    /// Fügt eine gespeicherte Freigabe hinzu, auch für einen gelöschten Eintrag.
    pub fn add_share(&mut self, id: Id, account: Id) {
        if self.tree.share_with(id, account).is_err() {
            self.other_shares.insert((id, account));
        }
    }

    /// Ist der Eintrag für das Konto freigegeben, direkt oder über einen Ordner?
    ///
    /// Gelöschte Einträge bleiben für alle sichtbar, die sie zuletzt sahen.
    /// Sonst erführen deren Geräte nie, dass sie gelöscht sind.
    pub fn is_shared_with(&self, id: Id, account: Id) -> bool {
        let mut checked = BTreeSet::new();
        let mut next = Some(id);
        while let Some(id) = next
            && checked.insert(id)
        {
            if self.tree.is_shared_with(id, account) || self.other_shares.contains(&(id, account)) {
                return true;
            }
            // Bei vorhandenen Einträgen hat der Baum schon alle Ordner geprüft.
            next = self.deleted.get(&id).copied().flatten();
        }
        false
    }

    /// Darf die Person jede Fassung der Datei haben? Sonst wie
    /// [`FileTree::check_content`].
    ///
    /// Eine Datei ist immer mit allen Fassungen sichtbar oder gar nicht. Auch
    /// eine gelöschte zählt, denn wer über eine Löschung entscheidet, muss die
    /// Fassungen vorher prüfen können.
    pub fn check_versions(
        &self,
        person: Person,
        id: Id,
        purpose: ContentPurpose,
        can_be_shown: bool,
    ) -> Result<(), SharingDenied> {
        if !self.deleted.contains_key(&id) {
            return self.tree.check_content(person, id, purpose, can_be_shown);
        }
        if !person.reads_file(id, self.is_shared_with(id, person.account().id())) {
            return Err(SharingDenied::NotVisible(AccessDenied::NotShared));
        }
        if purpose == ContentPurpose::Show && can_be_shown {
            return Ok(());
        }
        person
            .check(Permission::DownloadFiles, Object::File(id))
            .map_err(SharingDenied::Denied)
    }

    /// Was direkt in einem Ordner liegt: erst Ordner, dann Dateien, jeweils
    /// nach Name. `None` ist die oberste Ebene.
    ///
    /// Gleiche Namen kommen vor, wenn zwei Personen gleichzeitig etwas anlegen.
    pub fn in_folder(&self, folder: Option<Id>) -> Vec<&FileNode> {
        let mut found: Vec<&FileNode> = self
            .nodes
            .iter()
            .filter(|(id, _)| self.tree.parent_of(**id) == folder)
            .map(|(_, node)| node)
            .collect();
        found.sort_by_cached_key(|node| {
            let is_file = node.kind != NodeKind::Folder;
            (is_file, node.name.to_lowercase(), node.object)
        });
        found
    }

    /// Aktionen, die einen Eintrag in einen anderen Ordner legen.
    pub fn move_to(&self, id: Id, folder: Option<Id>) -> Result<Vec<Action>, TreeError> {
        self.tree.clone().move_entry(id, folder)?;
        let node = self.nodes.get(&id).ok_or(TreeError::UnknownEntry)?;
        // Verglichen wird mit dem gewünschten Ordner. Wer einen Eintrag nach
        // oben legt, der nur ersatzweise dort liegt, meint das ernst.
        if node.folder == folder {
            return Ok(Vec::new());
        }
        let field = match node.kind {
            NodeKind::Folder => FOLDER_FOLDER,
            NodeKind::File(_) => FILE_FOLDER,
        };
        Ok(vec![set(field, folder.map_or(Value::Empty, Value::Id))])
    }

    /// Aktionen, die einen Eintrag löschen, bei einem Ordner samt Inhalt.
    ///
    /// Gelöscht wird nur, was hier darin liegt. Was jemand gleichzeitig neu
    /// hineinlegt, bleibt erhalten und erscheint auf der obersten Ebene.
    pub fn delete(&self, id: Id) -> Vec<(ObjectRef, Action)> {
        self.nodes
            .iter()
            .filter(|(entry, _)| self.tree.is_within(**entry, id))
            .map(|(_, node)| (node.object, Action::Delete))
            .collect()
    }
}

/// Prüfsumme und Größe eines Inhalts. Zusammen sind sie eine Angabe, sonst
/// könnten nach dem Abgleich beide zu verschiedenen Fassungen gehören.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileContent {
    /// BLAKE3-Prüfsumme, unter der der Inhalt in der Dateiablage liegt.
    pub hash: [u8; 32],
    /// Größe in Bytes.
    pub size: u64,
}

impl FileContent {
    /// Liest den gespeicherten Wert von [`FileField::Content`].
    pub fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Text(text) => text.parse().ok(),
            _ => None,
        }
    }

    /// Der Inhalt, den eine Änderung einer Datei gibt.
    pub fn of_change(change: &ChangeContent) -> Option<Self> {
        match &change.action {
            Action::Set { field, value } if field.as_str() == FILE_CONTENT => Self::read(value),
            _ => None,
        }
    }

    fn value(self) -> Value {
        Value::Text(self.to_string())
    }
}

/// Prüfsumme als 64 kleine Hexadezimalziffern, ein Leerzeichen, dann die Größe.
impl fmt::Display for FileContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.hash
            .iter()
            .try_for_each(|byte| write!(f, "{byte:02x}"))?;
        write!(f, " {}", self.size)
    }
}

impl FromStr for FileContent {
    type Err = ParseFileContentError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let read = || {
            let (digits, size) = text.split_once(' ')?;
            let mut hash = [0; 32];
            if digits.len() != 2 * hash.len() || !digits.is_ascii() {
                return None;
            }
            for (byte, start) in hash.iter_mut().zip((0..).step_by(2)) {
                *byte = u8::from_str_radix(&digits[start..start + 2], 16).ok()?;
            }
            let size = size.parse().ok()?;
            Some(Self { hash, size })
        };
        // Jeder Inhalt hat genau eine Schreibweise. Sonst sähen zwei gleiche
        // Fassungen verschieden aus und lösten eine Frage aus.
        read()
            .filter(|content| content.to_string() == text)
            .ok_or(ParseFileContentError)
    }
}

/// Der Text nennt keinen gültigen Inhalt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseFileContentError;

impl fmt::Display for ParseFileContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Prüfsumme und Größe der Datei sind nicht lesbar")
    }
}

impl Error for ParseFileContentError {}

/// Eine frühere oder die geltende Fassung einer Datei.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileVersion {
    /// Kennung der Änderung, aus der sie stammt.
    pub change: Id,
    pub author: Id,
    pub timestamp: Timestamp,
    pub content: FileContent,
    /// Ist das der Inhalt, der gerade gilt, auch vorläufig?
    pub is_current: bool,
}

impl FileVersion {
    /// Alle Fassungen einer Datei, die neueste zuerst. Auch bei einer
    /// gelöschten Datei, samt Fassungen, die nach der Löschung entstanden.
    pub fn all(view: &ConflictView<'_>, object: ObjectRef) -> Vec<Self> {
        let field = FileField::Content.of_file();
        let content_of = |action: &Action| match action {
            Action::Set { value, .. } => FileContent::read(value),
            _ => None,
        };
        let state = view.object(object);
        let current = state
            .as_ref()
            .and_then(|state| state.fields.get(&field))
            .and_then(|field| content_of(&field.current.action));
        let mut versions: Vec<Self> = view
            .history()
            .field_changes(object, &field)
            .filter_map(|change| {
                let content = content_of(&change.action)?;
                Some(Self {
                    change: change.id,
                    author: change.author,
                    timestamp: change.timestamp,
                    content,
                    is_current: current == Some(content),
                })
            })
            .collect();
        versions.sort_by_key(|version| Reverse((version.timestamp, version.change)));
        versions
    }
}

/// Geprüfter Name einer Datei oder eines Ordners.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileName(String);

impl FileName {
    /// Höchstlänge in Bytes. Mehr kann kaum ein Dateisystem speichern.
    pub const MAX_BYTES: usize = 255;

    /// Prüft einen Namen und entfernt Leerraum am Rand.
    ///
    /// Verboten ist, was als Pfad gelesen werden könnte. Zeichen, die nur
    /// einzelne Betriebssysteme nicht mögen, bleiben erlaubt und werden erst
    /// beim Herunterladen ersetzt.
    pub fn new(text: &str) -> Result<Self, FileNameError> {
        let name = text.trim();
        if name.is_empty() {
            Err(FileNameError::Missing)
        } else if name.len() > Self::MAX_BYTES {
            Err(FileNameError::TooLong)
        } else if name == "." || name == ".." || name.contains(is_forbidden) {
            Err(FileNameError::Forbidden)
        } else {
            Ok(Self(name.to_owned()))
        }
    }

    /// Macht aus einem beliebigen Text einen Namen, den jedes Betriebssystem
    /// speichern kann. Zu lange Texte werden gekürzt. `ending` darf nur erlaubte
    /// Zeichen enthalten und beginnt mit einem Punkt.
    pub(crate) fn for_download(text: &str, ending: &str) -> Self {
        // Die übrigen Zeichen verbietet Windows.
        let is_bad = |c| is_forbidden(c) || "<>:\"|?*".contains(c);
        let mut name = text.replace(is_bad, "_");
        let mut end = name.len().min(Self::MAX_BYTES - ending.len());
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
        let name = name.trim_end_matches(['@', ' ', '.']);
        Self::new(&format!("{name}{ending}")).expect("enthält nur erlaubte Zeichen")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Setzt einen Zusatz in Klammern vor die Endung, zum Beispiel
    /// `Plan (Kim).pdf`. Zu lange Namen werden vorn gekürzt, damit die Endung
    /// bleibt.
    pub fn with_addition(name: &str, addition: &str) -> String {
        let addition = format!(" ({addition})");
        // Ein Punkt am Anfang gehört zum Namen und trennt keine Endung ab.
        let (stem, ending) = match name.rfind('.') {
            Some(dot) if dot > 0 => name.split_at(dot),
            _ => (name, ""),
        };
        let room = Self::MAX_BYTES.saturating_sub(addition.len());
        let ending = &ending[..ending.floor_char_boundary(room)];
        let stem = &stem[..stem.floor_char_boundary(room - ending.len())];
        format!("{stem}{addition}{ending}")
    }

    /// Die Endung in Kleinbuchstaben, ohne Punkt. Leer, wenn es keine gibt.
    pub fn extension(&self) -> String {
        let extension = self.0.rsplit_once('.');
        extension.map_or_else(String::new, |(_, extension)| extension.to_lowercase())
    }

    /// Die Art eines Bildes nach seiner Endung. Nur Formate, die nichts ausführen
    /// können, also kein SVG.
    pub fn image_type(&self) -> Option<&'static str> {
        Some(match self.extension().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" | "jfif" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "bmp" => "image/bmp",
            _ => return None,
        })
    }

    fn value(&self) -> Value {
        Value::Text(self.0.clone())
    }
}

pub(crate) fn is_forbidden(c: char) -> bool {
    matches!(c, '/' | '\\') || c.is_control()
}

/// Was an einem Namen nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileNameError {
    Missing,
    TooLong,
    Forbidden,
}

impl fmt::Display for FileNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "Bitte gib einen Namen ein.",
            Self::TooLong => "Der Name ist zu lang.",
            Self::Forbidden => "Schrägstriche und unsichtbare Zeichen sind im Namen nicht erlaubt.",
        })
    }
}

impl Error for FileNameError {}

fn set(field: &str, value: Value) -> Action {
    Action::Set {
        field: Field::new(field),
        value,
    }
}

#[cfg(test)]
mod tests;
