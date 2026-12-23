//! GDTF-Ablage: wie Dateien mit Scheinwerfern und anderen Geräten im Verlauf
//! stehen und welche davon Fassungen desselben Geräts sind.
//!
//! Die Kennung und alle Angaben ergeben sich allein aus dem Inhalt der Datei.
//! Laden zwei Personen dieselbe Datei hoch, auch gleichzeitig, schreiben sie
//! deshalb dasselbe. Es gibt nur einen Eintrag und nie einen Konflikt.
//!
//! Gelesen und geprüft wird eine Datei in `ep-gdtf`.

use std::{cmp::Reverse, collections::BTreeMap, error::Error, fmt};

use crate::{
    Action, ChangeContent, Denied, Field, FileContent, FileName, History, Id, Object, ObjectRef,
    Permission, Person, Refusal, Timestamp, UnseenDeletion, Value, project_files::is_forbidden,
};

/// Die Ablage steht im Verlauf unter dieser Kennung, so wie das Wiki unter seiner.
pub(crate) const GDTF: Id = Id::from_u128(3);

// Dieser Name steht in gespeicherten Änderungen und darf sich nicht ändern.
const FILE: &str = "gdtf.file";

/// Steht für eine fehlende Kennung oder Kanalzahl.
const UNKNOWN: &str = "?";

/// Was eine GDTF-Datei über ihr Gerät sagt. Entsteht mit [`Self::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct GdtfDetails {
    /// Vom Hersteller vergeben und in allen Fassungen gleich.
    pub fixture_type: Option<Id>,
    /// Darf leer sein, wie auch die übrigen Texte.
    pub manufacturer: String,
    pub name: String,
    /// Was in dieser Fassung neu ist.
    pub revision: String,
    pub modes: Vec<GdtfMode>,
}

/// Ein DMX-Modus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdtfMode {
    pub name: String,
    /// `None`, wenn sie sich nicht sicher bestimmen lässt.
    pub channels: Option<u32>,
}

impl GdtfDetails {
    /// Höchstlänge aller Angaben zusammen, in Bytes. Jedes Gerät lädt sie beim
    /// Abgleich mit.
    pub const MAX_BYTES: usize = 32 * 1024;

    /// Macht aus Zeilenumbrüchen und doppeltem Leerraum einzelne Leerzeichen.
    /// Eine ungültige Kennung zählt als fehlend.
    pub fn new(
        fixture_type_id: &str,
        manufacturer: &str,
        name: &str,
        revision: &str,
        modes: impl IntoIterator<Item = GdtfMode>,
    ) -> Result<Self, GdtfDetailsTooLong> {
        let modes = modes.into_iter().map(|mode| GdtfMode {
            name: clean(&mode.name),
            ..mode
        });
        let details = Self {
            fixture_type: read_fixture_type(fixture_type_id),
            manufacturer: clean(manufacturer),
            name: clean(name),
            revision: clean(revision),
            modes: modes.collect(),
        };
        if details.to_string().len() > Self::MAX_BYTES {
            return Err(GdtfDetailsTooLong);
        }
        Ok(details)
    }

    /// Hersteller und Name, so wie man das Gerät nennt.
    pub fn title(&self) -> String {
        let parts = [self.manufacturer.as_str(), &self.name];
        let title = parts.join(" ");
        match title.trim() {
            "" => "Ohne Namen".to_owned(),
            title => title.to_owned(),
        }
    }

    fn from_lines(text: &str) -> Option<Self> {
        let mut lines = text.split('\n');
        let fixture_type = match lines.next()? {
            UNKNOWN => None,
            id => Some(id.parse().ok()?),
        };
        let details = Self {
            fixture_type,
            manufacturer: lines.next()?.to_owned(),
            name: lines.next()?.to_owned(),
            revision: lines.next()?.to_owned(),
            modes: lines
                .map(|line| {
                    let (channels, name) = line.split_once(' ')?;
                    Some(GdtfMode {
                        name: name.to_owned(),
                        channels: match channels {
                            UNKNOWN => None,
                            number => Some(number.parse().ok()?),
                        },
                    })
                })
                .collect::<Option<_>>()?,
        };
        let texts = [&details.manufacturer, &details.name, &details.revision];
        let names = details.modes.iter().map(|mode| &mode.name);
        let is_clean = texts.into_iter().chain(names).all(|t| clean(t) == *t);
        // Jede Datei hat genau eine Schreibweise.
        let is_exact = is_clean && text.len() <= Self::MAX_BYTES && details.to_string() == text;
        is_exact.then_some(details)
    }
}

/// Eine Zeile je Angabe, danach eine je Modus mit Kanalzahl und Name.
impl fmt::Display for GdtfDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.fixture_type {
            Some(id) => write!(f, "{id}")?,
            None => f.write_str(UNKNOWN)?,
        }
        write!(
            f,
            "\n{}\n{}\n{}",
            self.manufacturer, self.name, self.revision
        )?;
        for GdtfMode { name, channels } in &self.modes {
            match channels {
                Some(channels) => write!(f, "\n{channels} {name}")?,
                None => write!(f, "\n{UNKNOWN} {name}")?,
            }
        }
        Ok(())
    }
}

/// Macht aus jedem Leerraum und aus Steuerzeichen einzelne Leerzeichen.
pub(crate) fn clean(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

/// Liest eine `FixtureTypeID` wie `CC000000-0000-0000-0000-000000000001`. Manche
/// Programme schreiben nur Nullen, wenn sie keine haben.
fn read_fixture_type(text: &str) -> Option<Id> {
    let groups: Vec<&str> = text.trim().split('-').collect();
    if !groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12]) {
        return None;
    }
    let id: Id = groups.concat().to_ascii_lowercase().parse().ok()?;
    (id.as_u128() != 0).then_some(id)
}

/// Eine Datei in der Ablage. Sie ändert sich nie, eine neue Fassung ist eine
/// eigene Datei.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdtfFile {
    pub id: Id,
    pub content: FileContent,
    pub details: GdtfDetails,
    /// Wer sie zuerst hochgeladen hat.
    pub author: Id,
    pub added: Timestamp,
}

impl GdtfFile {
    /// Das Objekt für eine Datei mit diesem Inhalt. Seine Kennung ist der Anfang
    /// der Prüfsumme.
    pub fn object(content: FileContent) -> ObjectRef {
        let start: [u8; 16] = std::array::from_fn(|index| content.hash[index]);
        Self::object_with_id(Id::from_u128(u128::from_be_bytes(start)))
    }

    /// Das Objekt zu einer bekannten Kennung.
    pub const fn object_with_id(id: Id) -> ObjectRef {
        ObjectRef {
            project: GDTF,
            object: id,
        }
    }

    /// Gehört das Objekt zur Ablage?
    pub fn is_in_library(object: ObjectRef) -> bool {
        object.project == GDTF
    }

    /// Das einzige Feld. Darin stehen der Inhalt und alle Angaben.
    pub fn field() -> Field {
        Field::new(FILE)
    }

    /// Aktionen, nach denen die Datei in der Ablage steht. Keine, wenn sie das
    /// schon tut. Eine gelöschte kommt dadurch zurück.
    pub fn add(history: &History, content: FileContent, details: &GdtfDetails) -> Vec<Action> {
        let object = Self::object(content);
        let mut actions = Vec::new();
        if Self::created(history, object).is_none() {
            actions.push(Action::Set {
                field: Self::field(),
                value: Value::Text(format!("{content}\n{details}")),
            });
        }
        let state = history.object_state(object);
        if state.is_some_and(|state| state.is_deleted()) {
            actions.push(Action::Restore);
        }
        actions
    }

    /// Die Datei, die diese Änderung anlegt. `None`, wenn sie keine gültigen
    /// Angaben enthält oder die Kennung nicht zum Inhalt passt.
    ///
    /// Ob die Angaben wirklich in der Datei stehen, zeigt erst deren Inhalt.
    pub fn from_change(change: &ChangeContent) -> Option<Self> {
        let Action::Set { field, value } = &change.action else {
            return None;
        };
        if *field != Self::field() {
            return None;
        }
        let (content, details) = Self::read_value(value)?;
        (change.object == Self::object(content)).then_some(())?;
        Some(Self {
            id: change.object.object,
            content,
            details,
            author: change.author,
            added: change.timestamp,
        })
    }

    /// Der Wert von [`Self::field`]. `None`, wenn er ungültig ist.
    pub fn read_value(value: &Value) -> Option<(FileContent, GdtfDetails)> {
        let Value::Text(text) = value else {
            return None;
        };
        let (content, details) = text.split_once('\n')?;
        let content: FileContent = content
            .parse()
            .ok()
            .filter(|parsed: &FileContent| parsed.to_string() == content)?;
        Some((content, GdtfDetails::from_lines(details)?))
    }

    /// `None`, wenn sie unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        let object = Self::object_with_id(id);
        if history.object_state(object)?.is_deleted() {
            return None;
        }
        Self::created(history, object)
    }

    /// Die Datei zu einer Kennung, auch wenn sie gelöscht ist.
    pub(crate) fn created(history: &History, object: ObjectRef) -> Option<Self> {
        let files = history.object_changes(object).filter_map(Self::from_change);
        files.min_by_key(|file| file.added)
    }

    /// Darf die Person die Datei mit dieser Kennung herunterladen?
    pub fn check_download(person: Person, id: Id) -> Result<(), Denied> {
        let file = Object::Gdtf(id);
        person.check(Permission::ReadGdtf, file)?;
        person.check(Permission::DownloadFiles, file)
    }

    /// Name zum Herunterladen, wie die Norm ihn vorsieht:
    /// `Hersteller@Gerät@Fassung.gdtf`.
    pub fn download_name(&self) -> FileName {
        const ENDING: &str = ".gdtf";
        let details = &self.details;
        let parts = [&details.manufacturer, &details.name, &details.revision];
        // `@` trennt die Teile. Die übrigen Zeichen verbietet Windows.
        let is_bad = |c| is_forbidden(c) || "@<>:\"|?*".contains(c);
        let parts = parts.map(|part| part.replace(is_bad, "_"));
        let mut name = parts.join("@");
        let mut end = name.len().min(FileName::MAX_BYTES - ENDING.len());
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
        let name = name.trim_end_matches(['@', ' ', '.']);
        FileName::new(&format!("{name}{ENDING}")).expect("enthält nur erlaubte Zeichen")
    }
}

/// Prüft eine Änderung in der Ablage. Das nötige Recht ist schon geprüft.
/// `is_own` sagt, ob die Person die Datei selbst hat. `is_genuine` sagt, ob die Datei
/// gültig ist und die Angaben wirklich darin stehen.
pub(crate) fn check_gdtf_change(
    change: &ChangeContent,
    is_own: bool,
    is_genuine: bool,
) -> Result<(), Refusal> {
    let Action::Set { field, .. } = &change.action else {
        return Ok(());
    };
    // Wer von einer Löschung nichts wusste, bestätigt sie so.
    if UnseenDeletion::is_acknowledgement(field) {
        return Ok(());
    }
    GdtfFile::from_change(change).ok_or(Refusal::InvalidGdtf)?;
    // Zuerst, denn wer nur die Prüfsumme kennt, soll nicht erfahren, ob die Angaben
    // zu einem fremden Inhalt passen.
    if !is_own {
        return Err(Refusal::ContentMissing);
    }
    is_genuine.then_some(()).ok_or(Refusal::InvalidGdtf)
}

/// Ein Gerät in der Ablage mit allen Fassungen seiner Datei.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GdtfFixture {
    /// Nie leer, siehe [`Self::versions`].
    versions: Vec<GdtfFile>,
}

impl GdtfFixture {
    /// Alle Geräte mit ihren nicht gelöschten Dateien, sortiert nach Hersteller
    /// und Name.
    ///
    /// Zum selben Gerät gehören Dateien mit derselben Kennung vom Hersteller.
    /// Fehlt sie, zählen Hersteller und Name ohne Groß- und Kleinschreibung.
    pub fn all(history: &History) -> Vec<Self> {
        let mut fixtures: BTreeMap<_, Vec<GdtfFile>> = BTreeMap::new();
        let files = history
            .objects()
            .filter(|object| object.project == GDTF)
            .filter_map(|object| GdtfFile::find(history, object.object));
        for file in files {
            let id = file.details.fixture_type;
            let names = id.is_none().then(|| sort_key(&file.details));
            fixtures.entry((id, names)).or_default().push(file);
        }
        let mut fixtures: Vec<Self> = fixtures
            .into_values()
            .map(|mut versions| {
                versions.sort_by_key(|file| Reverse((file.added, file.id)));
                Self { versions }
            })
            .collect();
        fixtures.sort_by_cached_key(|fixture| {
            let newest = fixture.newest();
            (sort_key(&newest.details), newest.id)
        });
        fixtures
    }

    /// Die zuletzt hochgeladene Fassung. Ihre Angaben stehen für das Gerät.
    pub fn newest(&self) -> &GdtfFile {
        &self.versions[0]
    }

    /// Alle Fassungen, die zuletzt hochgeladene zuerst.
    pub fn versions(&self) -> &[GdtfFile] {
        &self.versions
    }
}

fn sort_key(details: &GdtfDetails) -> (String, String) {
    let GdtfDetails {
        manufacturer, name, ..
    } = details;
    (manufacturer.to_lowercase(), name.to_lowercase())
}

/// Die Angaben in der Datei sind zusammen länger als [`GdtfDetails::MAX_BYTES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GdtfDetailsTooLong;

impl fmt::Display for GdtfDetailsTooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Die Namen des Geräts und seiner DMX-Modi sind zusammen zu lang. Möglich sind bis zu {} KB.",
            GdtfDetails::MAX_BYTES / 1024
        )
    }
}

impl Error for GdtfDetailsTooLong {}

#[cfg(test)]
mod tests;
