//! Was Oberfläche und Desktop-App über empfangene Dateien austauschen.
//!
//! Links stehen nur in [`ReceiveRequest`]. Danach behält sie die App für sich.

use serde::{Deserialize, Serialize};

/// Alle Dateien, die die App gerade lädt oder geladen hat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Received {
    /// Steigt mit jeder Änderung.
    pub version: u64,
    /// Dorthin lädt die App als Nächstes.
    pub folder: String,
    /// Die neueste zuerst.
    pub files: Vec<ReceivedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceivedFile {
    pub id: String,
    /// So heißt sie im Ordner, sobald sie fertig ist.
    pub name: String,
    pub sender: String,
    pub folder: String,
    pub size: u64,
    pub loaded: u64,
    pub state: ReceivedState,
    /// Dann löscht die App ihre Kopie, in Millisekunden seit 1970.
    pub delete_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceivedState {
    /// Zuerst sind andere dran.
    Waiting,
    Loading,
    /// Es geht von selbst weiter. Mit Grund.
    Interrupted(String),
    /// Vergleicht die Prüfsumme mit dem Original.
    Checking,
    /// Es geht erst weiter, wenn die Person das will. Mit Grund.
    Stopped(String),
    Done,
    /// Die Zeit ist um, aber die Datei ist nicht mehr die empfangene. Die Person
    /// entscheidet, ob sie weg soll.
    Changed,
    /// Das Löschen klappt gerade nicht. Die App versucht es weiter. Mit Grund.
    NotDeleted(String),
}

impl ReceivedState {
    /// Fehlt noch etwas, bis die Datei fertig im Ordner liegt?
    pub const fn is_unfinished(&self) -> bool {
        matches!(
            self,
            Self::Waiting
                | Self::Loading
                | Self::Interrupted(_)
                | Self::Checking
                | Self::Stopped(_)
        )
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiveRequest {
    /// Wie ihn die Person eingefügt hat.
    pub link: String,
    pub password: Option<String>,
    /// So lange behält die App die Dateien. Ohne Angabe bleiben sie.
    pub keep_ms: Option<u64>,
    /// Hat die Person zugestimmt, dass unterwegs jemand mitlesen kann?
    pub may_be_unencrypted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiveAnswer {
    Started,
    NeedsPassword,
    WrongPassword,
    /// Unter dieser Adresse geht es nur unverschlüsselt. Bisher ist nichts übertragen,
    /// auch der Link nicht.
    Unencrypted,
}

/// Was die Person mit einer Datei tut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceivedAction {
    /// Bricht das Laden ab und löscht, was schon da ist.
    Cancel,
    /// Versucht es sofort noch einmal.
    Retry,
    /// Löscht sie nicht mehr von selbst.
    Keep,
    /// Löscht sie jetzt. Ist sie verändert, folgt [`ReceivedState::Changed`].
    Delete,
    /// Löscht sie jetzt, auch verändert.
    DeleteChanged,
    /// Nimmt eine fertige Datei aus der Liste. Sie selbst bleibt im Ordner.
    Forget,
}
