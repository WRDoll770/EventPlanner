//! Welche Dateien die Desktop-App für die Zeit ohne Verbindung behält.

use ep_core::{Id, ObjectRef};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineFiles {
    /// Steigt mit jeder Änderung.
    pub version: u64,
    /// Dateien und Ordner, die die Person behalten will, als Projekt und Eintrag. Für
    /// Ordner gilt es auch für alles darin.
    pub marked: Vec<(String, String)>,
    pub files: Vec<OfflineFile>,
    /// So viel Platz brauchen alle Kopien zusammen, in Bytes.
    pub used: u64,
}

/// Eine Datei, die hier bleiben soll.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineFile {
    pub project: String,
    pub entry: String,
    /// Größe der geltenden Fassung.
    pub size: u64,
    /// Lässt sich die Datei ohne Verbindung öffnen? Vielleicht nur in einer älteren
    /// Fassung, siehe [`Self::state`].
    pub has_copy: bool,
    pub state: OfflineState,
}

/// Wie es um die geltende Fassung steht.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflineState {
    /// Sie ist vollständig und geprüft hier.
    Current,
    /// Sie kommt, sobald sie dran ist und die Verbindung steht.
    Waiting,
    /// So viele Bytes sind schon da.
    Loading(u64),
    /// Die App versucht es später von selbst noch einmal. Mit Grund.
    Failed(String),
}

impl OfflineFiles {
    /// Hat die Person genau diesen Eintrag markiert?
    pub fn is_marked(&self, object: ObjectRef) -> bool {
        let (project, entry) = (object.project.to_string(), object.object.to_string());
        let mut marked = self.marked.iter();
        marked.any(|(own_project, own_entry)| *own_project == project && *own_entry == entry)
    }
}

impl OfflineFile {
    pub fn object(&self) -> Option<ObjectRef> {
        let read = |text: &str| text.parse::<Id>().ok();
        Some(ObjectRef {
            project: read(&self.project)?,
            object: read(&self.entry)?,
        })
    }
}
