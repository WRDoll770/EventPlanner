use super::*;

/// Davor steht der feste Teil, danach die Nummer. So hat jede Nummer genau ein
/// Feld. Der Name steht in gespeicherten Änderungen und darf sich nicht ändern.
pub(super) const VERSION: &str = "plugin.version.";

/// Eine Nummer wie `1.2.0` oder `2.0-beta`.
///
/// Groß- und Kleinschreibung unterscheiden zwei Nummern nicht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginNumber(String);

impl PluginNumber {
    pub const MAX_LENGTH: usize = 40;

    /// Entfernt Leerraum am Rand und ein „v“ vor der ersten Ziffer. `None`, wenn
    /// keine Ziffer oder ein unerlaubtes Zeichen darin steht.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let number = text
            .strip_prefix(['v', 'V'])
            .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            .unwrap_or(text);
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || ".-_+".contains(c);
        let is_valid = number.len() <= Self::MAX_LENGTH
            && number.chars().all(is_allowed)
            && number.contains(|c: char| c.is_ascii_digit());
        is_valid.then(|| Self(number.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Die Nummer der Version, die in diesem Feld steht, in Kleinbuchstaben. `None`,
    /// wenn dort keine Version steht.
    pub fn of_field(field: &Field) -> Option<Self> {
        let number = field.as_str().strip_prefix(VERSION)?;
        Self::new(number).filter(|read| read.field() == *field)
    }

    pub(crate) fn field(&self) -> Field {
        Field::new(format!("{VERSION}{}", self.0.to_ascii_lowercase()))
    }
}

/// Eine Datei des Plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginFile {
    pub name: FileName,
    pub content: FileContent,
}

/// Lässt sich der Name auf jedem Betriebssystem genau so speichern? Sonst käme die
/// Datei unter einem anderen Namen an, und das Pult fände sie nicht.
fn is_portable(name: &FileName) -> bool {
    let name = name.as_str();
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let stem = stem.to_ascii_uppercase();
    let is_device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ["COM", "LPT"].iter().any(|device| {
            let number = stem.strip_prefix(device);
            number.is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        });
    !name.contains(['<', '>', ':', '"', '|', '?', '*']) && !name.ends_with('.') && !is_device
}

/// Eingaben für eine neue Version, noch ungeprüft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginVersionDraft {
    pub number: String,
    /// Passende Software des Pults, zum Beispiel „2.1 oder neuer“.
    pub software: String,
    /// Was sich geändert hat.
    pub notes: String,
    pub files: Vec<PluginFile>,
}

impl PluginVersionDraft {
    /// Wie [`PluginDraft::check`].
    pub fn check(&self) -> Result<PluginVersionDetails, Vec<PluginVersionError>> {
        type E = PluginVersionError;
        let number = PluginNumber::new(&self.number);
        let software = clean(&self.software);
        // Überall dieselben Zeilenenden, sonst hätte ein Text zwei Schreibweisen.
        let notes = self.notes.replace("\r\n", "\n").trim().to_owned();
        let mut errors = Vec::new();
        if number.is_none() {
            errors.push(E::InvalidNumber);
        }
        if software.is_empty() {
            errors.push(E::SoftwareMissing);
        }
        if software.chars().count() > PluginVersionDetails::MAX_SOFTWARE {
            errors.push(E::SoftwareTooLong);
        }
        if notes.chars().count() > PluginVersionDetails::MAX_NOTES {
            errors.push(E::NotesTooLong);
        }
        if self.files.is_empty() {
            errors.push(E::NoFiles);
        }
        if self.files.len() > PluginVersionDetails::MAX_FILES {
            errors.push(E::TooManyFiles);
        }
        let sizes = self.files.iter().map(|file| file.content.size);
        if sizes.fold(0, u64::saturating_add) > PluginVersionDetails::MAX_BYTES {
            errors.push(E::TooLarge);
        }
        let mut names = BTreeSet::new();
        for PluginFile { name, .. } in &self.files {
            if !is_portable(name) {
                errors.push(E::NameNotAllowed(name.clone()));
            }
            // Windows und macOS unterscheiden Groß- und Kleinschreibung nicht.
            if !names.insert(name.as_str().to_lowercase()) {
                errors.push(E::NameTwice(name.clone()));
            }
        }
        match number {
            Some(number) if errors.is_empty() => Ok(PluginVersionDetails {
                number,
                software,
                notes,
                files: self.files.clone(),
            }),
            _ => Err(errors),
        }
    }
}

/// Geprüfte Angaben einer Version, entstanden aus [`PluginVersionDraft::check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginVersionDetails {
    number: PluginNumber,
    software: String,
    notes: String,
    files: Vec<PluginFile>,
}

impl PluginVersionDetails {
    pub const MAX_FILES: usize = 50;
    /// Höchstgröße aller Dateien zusammen, in Bytes.
    pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
    /// In Zeichen, wie auch die nächste Angabe.
    pub const MAX_SOFTWARE: usize = 100;
    pub const MAX_NOTES: usize = 5_000;

    pub fn number(&self) -> &PluginNumber {
        &self.number
    }

    pub fn software(&self) -> &str {
        &self.software
    }

    pub fn notes(&self) -> &str {
        &self.notes
    }

    /// Nie leer.
    pub fn files(&self) -> &[PluginFile] {
        &self.files
    }

    /// Die Aktion, die diese Version zum Plugin hinzufügt.
    ///
    /// Eine Nummer ist für immer vergeben, auch wenn ihre Version gelöscht ist.
    /// Sonst stünde dieselbe Nummer einmal für andere Dateien.
    pub fn add(&self, history: &History, plugin: Id) -> Result<Action, AddVersionError> {
        if Plugin::find(history, plugin).is_none() {
            return Err(AddVersionError::PluginDeleted);
        }
        let field = self.number.field();
        let mut changes = history.field_changes(Plugin::object(plugin), &field);
        if changes.any(|change| PluginVersion::from_change(change).is_some()) {
            return Err(AddVersionError::NumberTaken);
        }
        Ok(self.set())
    }

    pub(super) fn set(&self) -> Action {
        Action::Set {
            field: self.number.field(),
            value: Value::Text(self.to_string()),
        }
    }

    /// Alle Dateien zusammen, in Bytes.
    pub fn size(&self) -> u64 {
        self.files.iter().map(|file| file.content.size).sum()
    }

    /// Liest den Wert eines Feldes, in dem eine Version steht. `None`, wenn er
    /// ungültig oder die Version gelöscht ist.
    pub fn read_value(value: &Value) -> Option<Self> {
        match value {
            Value::Text(text) => Self::read(text),
            _ => None,
        }
    }

    pub(super) fn read(text: &str) -> Option<Self> {
        let mut parts = text.splitn(4, '\n');
        let (number, software) = (parts.next()?, parts.next()?);
        let count: usize = parts.next()?.parse().ok()?;
        if count > Self::MAX_FILES {
            return None;
        }
        let mut rest = parts.next()?;
        let mut files = Vec::new();
        for _ in 0..count {
            let (line, after) = rest.split_once('\n')?;
            let (end_of_hash, _) = line.match_indices(' ').nth(1)?;
            files.push(PluginFile {
                name: FileName::new(&line[end_of_hash + 1..]).ok()?,
                content: line[..end_of_hash].parse().ok()?,
            });
            rest = after;
        }
        let draft = PluginVersionDraft {
            number: number.to_owned(),
            software: software.to_owned(),
            notes: rest.to_owned(),
            files,
        };
        // Jede Version hat genau eine Schreibweise.
        draft.check().ok().filter(|read| read.to_string() == text)
    }
}

/// Nummer, Software und Anzahl der Dateien, dann eine Zeile je Datei mit
/// `<Inhalt> <Name>`. Der Rest ist die Beschreibung der Änderungen.
impl fmt::Display for PluginVersionDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number = self.number.as_str();
        writeln!(f, "{number}\n{}\n{}", self.software, self.files.len())?;
        for PluginFile { name, content } in &self.files {
            writeln!(f, "{content} {}", name.as_str())?;
        }
        f.write_str(&self.notes)
    }
}

/// Eine veröffentlichte Version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginVersion {
    pub details: PluginVersionDetails,
    /// Kennung der Änderung, aus der sie stammt.
    pub change: Id,
    pub uploaded_by: Id,
    pub added: Timestamp,
    /// Gelöschte lassen sich mit [`Self::restore`] zurückholen.
    pub is_deleted: bool,
}

impl PluginVersion {
    /// Alle Versionen eines Plugins, auch gelöschte, die zuletzt hochgeladene
    /// zuerst.
    ///
    /// Zu jeder Nummer zählt nur, was zuerst da war. Was jemand später unter
    /// derselben Nummer schreibt, ändert deshalb nie die Dateien.
    pub fn all(view: &ConflictView<'_>, plugin: Id) -> Vec<Self> {
        let object = Plugin::object(plugin);
        let mut first: BTreeMap<Field, Self> = BTreeMap::new();
        let changes = view.history().object_changes(object);
        for version in changes.filter_map(Self::from_change) {
            let order = |version: &Self| (version.added, version.change);
            let field = version.details.number.field();
            let is_first = first.get(&field).is_none_or(|v| order(&version) < order(v));
            if is_first {
                first.insert(field, version);
            }
        }
        let state = view.object(object);
        let is_deleted = |field: &Field| {
            let field = state.as_ref().and_then(|state| state.fields.get(field));
            field.is_some_and(|field| is_empty(field.current))
        };
        let mut versions: Vec<Self> = first
            .into_iter()
            .map(|(field, version)| Self {
                is_deleted: is_deleted(&field),
                ..version
            })
            .collect();
        versions.sort_by_key(|version| std::cmp::Reverse((version.added, version.change)));
        versions
    }

    /// Die Version, die diese Änderung enthält. `None`, wenn sie ungültig ist
    /// oder die Nummer nicht zum Feld passt.
    pub fn from_change(change: &ChangeContent) -> Option<Self> {
        let Action::Set {
            field,
            value: Value::Text(text),
        } = &change.action
        else {
            return None;
        };
        if change.object.project != PLUGINS || !field.as_str().starts_with(VERSION) {
            return None;
        }
        let details = PluginVersionDetails::read(text)?;
        (details.number.field() == *field).then_some(Self {
            details,
            change: change.id,
            uploaded_by: change.author,
            added: change.timestamp,
            is_deleted: false,
        })
    }

    /// Das Feld des Plugins, in dem sie steht.
    pub fn field(&self) -> Field {
        self.details.number.field()
    }

    /// Gibt es sie in diesem Stand noch? Er muss nur das Neueste je Feld enthalten.
    pub fn exists(&self, current: &History, plugin: Id) -> bool {
        let state = current.object_state(Plugin::object(plugin));
        state.is_some_and(|state| {
            let field = state.fields.get(&self.field());
            !state.is_deleted() && field.is_some_and(|field| !is_empty(field.current))
        })
    }

    /// Die Aktion, die nur diese Version löscht.
    pub fn delete(&self) -> Action {
        Action::Set {
            field: self.details.number.field(),
            value: Value::Empty,
        }
    }

    /// Die Aktion, die eine gelöschte Version unverändert zurückholt.
    pub fn restore(&self) -> Action {
        self.details.set()
    }
}

/// Leert die Änderung ihr Feld? Bei einer Version heißt das, sie ist gelöscht.
pub(super) fn is_empty(change: &ChangeContent) -> bool {
    matches!(&change.action, Action::Set { value, .. } if *value == Value::Empty)
}

/// Was an den Eingaben für eine Version nicht stimmt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginVersionError {
    InvalidNumber,
    SoftwareMissing,
    SoftwareTooLong,
    NotesTooLong,
    NoFiles,
    TooManyFiles,
    TooLarge,
    NameNotAllowed(FileName),
    NameTwice(FileName),
}

impl fmt::Display for PluginVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        type D = PluginVersionDetails;
        match self {
            Self::InvalidNumber => f.write_str(
                "Bitte gib eine Versionsnummer wie 1.2.0 ein. Erlaubt sind Buchstaben ohne Umlaute, Ziffern, Punkt, Plus, Binde- und Unterstrich.",
            ),
            Self::SoftwareMissing => {
                f.write_str("Bitte gib an, zu welcher Software des Pults die Version passt.")
            }
            Self::SoftwareTooLong => too_long(f, D::MAX_SOFTWARE),
            Self::NotesTooLong => too_long(f, D::MAX_NOTES),
            Self::NoFiles => f.write_str("Bitte wähle mindestens eine Datei aus."),
            Self::TooManyFiles => write!(
                f,
                "Das sind zu viele Dateien. Möglich sind bis zu {}.",
                D::MAX_FILES
            ),
            Self::TooLarge => write!(
                f,
                "Die Dateien sind zusammen zu groß. Möglich sind bis zu {} MB.",
                D::MAX_BYTES / (1024 * 1024)
            ),
            Self::NameNotAllowed(name) => write!(
                f,
                "Der Dateiname „{}“ funktioniert nicht auf jedem Computer. Bitte benenne die Datei um.",
                name.as_str()
            ),
            Self::NameTwice(name) => write!(
                f,
                "Der Dateiname „{}“ kommt doppelt vor.",
                name.as_str()
            ),
        }
    }
}

fn too_long(f: &mut fmt::Formatter<'_>, max: usize) -> fmt::Result {
    write!(f, "Das ist zu lang. Erlaubt sind {max} Zeichen.")
}

impl Error for PluginVersionError {}

/// Warum sich eine Version nicht hinzufügen lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddVersionError {
    /// Auch, wenn es das Plugin nie gab.
    PluginDeleted,
    NumberTaken,
}

impl fmt::Display for AddVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PluginDeleted => "Dieses Plugin gibt es nicht mehr.",
            Self::NumberTaken => {
                "Diese Versionsnummer gab es bei diesem Plugin schon. Bitte nimm eine neue."
            }
        })
    }
}

impl Error for AddVersionError {}
