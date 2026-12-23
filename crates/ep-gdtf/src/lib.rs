//! Prüft GDTF-Dateien für die gemeinsame Ablage und liest, was darin steht.
//!
//! Die Dateien kommen von anderen und können beliebig gebaut sein. Website und
//! Server rufen dieselbe Funktion [`read`] auf. Verbindlich ist das Ergebnis des
//! Servers.
//!
//! Dieses Paket greift nicht auf Netz, Uhr oder Dateien zu und läuft auch im
//! Browser. Entpackt wird nur in den Arbeitsspeicher.

use std::{collections::HashSet, error::Error, fmt};

use ep_compare::{Archive, ArchiveEntry, ArchiveError, EntryKind};
use ep_core::{GdtfDetails, GdtfDetailsTooLong, GdtfMode};
use planner_core::import::{Gdtf, Mode, gdtf_description};

const MEGABYTE: usize = 1024 * 1024;

/// So groß darf eine Datei höchstens sein, in Bytes.
pub const MAX_FILE: usize = 100 * MEGABYTE;

/// So groß darf die Beschreibung entpackt sein. Das Lesen braucht ein Vielfaches
/// davon an Arbeitsspeicher.
const MAX_DESCRIPTION: usize = 16 * MEGABYTE;

const DESCRIPTION: &str = "description.xml";

/// Prüft den ganzen Inhalt einer Datei und liest die Angaben zum Gerät.
///
/// Danach steht fest: Jede Datei im Archiv lässt sich entpacken, und keine liegt
/// durch ihren Pfad außerhalb des Ordners, in den jemand das Archiv entpackt.
///
/// Das kann bei großen Dateien Sekunden dauern. Auf dem Server gehört es in
/// `tokio::task::spawn_blocking`.
pub fn read(content: &[u8]) -> Result<GdtfDetails, GdtfError> {
    if content.len() > MAX_FILE {
        return Err(GdtfError::TooLarge);
    }
    let archive = Archive::open(content)?;
    let mut paths = HashSet::new();
    let mut description = None;
    for entry in archive.entries() {
        let path = &entry.path;
        if is_unsafe(path) || entry.kind == EntryKind::Link {
            return Err(GdtfError::UnsafePath { path: path.clone() });
        }
        // Windows und macOS unterscheiden Groß- und Kleinschreibung nicht. Sonst
        // läse jedes Programm womöglich eine andere der beiden Dateien.
        if !paths.insert(path.to_lowercase()) {
            return Err(GdtfError::DuplicatePath { path: path.clone() });
        }
        if path.eq_ignore_ascii_case(DESCRIPTION) {
            description = Some(entry);
        }
    }
    let gdtf = read_description(&archive, description.ok_or(GdtfError::NoDescription)?)?;
    archive.check()?;
    Ok(GdtfDetails::new(
        &gdtf.fixture_type_id,
        &gdtf.manufacturer,
        &gdtf.name,
        &gdtf.revision,
        gdtf.modes.iter().map(read_mode),
    )?)
}

fn read_description(archive: &Archive<'_>, entry: &ArchiveEntry) -> Result<Gdtf, GdtfError> {
    let content = archive.read(entry)?;
    if content.len() > MAX_DESCRIPTION {
        return Err(GdtfError::DescriptionTooLarge);
    }
    gdtf_description(content).map_err(GdtfError::BadDescription)
}

fn read_mode(mode: &Mode) -> GdtfMode {
    let channels = mode
        .breaks
        .values()
        .try_fold(0u32, |sum, count| sum.checked_add(*count));
    GdtfMode {
        name: mode.name.clone(),
        channels: channels.filter(|_| !mode.incomplete),
    }
}

/// Könnte der Pfad beim Entpacken aus dem Zielordner hinausführen, egal auf
/// welchem Betriebssystem?
fn is_unsafe(path: &str) -> bool {
    let is_separator = |c| matches!(c, '/' | '\\');
    path.is_empty()
        || path.starts_with(is_separator)
        // Mit Doppelpunkt meint Windows ein Laufwerk oder einen versteckten
        // Zusatz einer Datei.
        || path.contains(|c: char| c == ':' || c.is_control())
        // Windows entfernt Punkte und Leerzeichen am Ende, „.. “ ist dort „..“.
        || path.split(is_separator).any(|part| part.trim_end() == "..")
}

/// Warum eine Datei nicht in die Ablage kommt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GdtfError {
    TooLarge,
    Archive(ArchiveError),
    /// Der Pfad führt aus dem Archiv hinaus, oder es ist eine Verknüpfung.
    UnsafePath {
        path: String,
    },
    DuplicatePath {
        path: String,
    },
    /// Ein ZIP-Archiv, aber keine GDTF-Datei.
    NoDescription,
    DescriptionTooLarge,
    /// Mit dem Grund.
    BadDescription(String),
    DetailsTooLong(GdtfDetailsTooLong),
}

impl fmt::Display for GdtfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(
                f,
                "Die Datei ist zu groß. Möglich sind bis zu {} MB.",
                MAX_FILE / MEGABYTE
            ),
            Self::Archive(error) => error.fmt(f),
            Self::UnsafePath { path } => write!(
                f,
                "Die Datei enthält einen unerlaubten Pfad: „{}“",
                path.escape_debug()
            ),
            Self::DuplicatePath { path } => {
                write!(f, "„{path}“ kommt in der Datei mehrfach vor.")
            }
            Self::NoDescription => write!(
                f,
                "Das ist keine GDTF-Datei, es fehlt die „{DESCRIPTION}“ darin."
            ),
            Self::DescriptionTooLarge => write!(
                f,
                "Die „{DESCRIPTION}“ darin ist zu groß. Möglich sind bis zu {} MB.",
                MAX_DESCRIPTION / MEGABYTE
            ),
            Self::BadDescription(reason) => {
                write!(f, "Die Beschreibung des Geräts ist nicht lesbar: {reason}")
            }
            Self::DetailsTooLong(error) => error.fmt(f),
        }
    }
}

impl Error for GdtfError {}

impl From<ArchiveError> for GdtfError {
    fn from(error: ArchiveError) -> Self {
        Self::Archive(error)
    }
}

impl From<GdtfDetailsTooLong> for GdtfError {
    fn from(error: GdtfDetailsTooLong) -> Self {
        Self::DetailsTooLong(error)
    }
}
