//! Dateien aus Projekten, die die Person aus der Desktop-App ins Konto übernommen hat
//! und die noch hochladen.

use ep_core::{Id, ObjectRef};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandedFiles {
    /// Steigt mit jeder Änderung.
    pub version: u64,
    pub files: Vec<HandedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandedFile {
    pub project: String,
    pub entry: String,
    pub name: String,
    /// Alle Fassungen zusammen, in Bytes.
    pub size: u64,
    pub state: HandedState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandedState {
    /// Sie kommt, sobald sie dran ist und die Verbindung steht.
    Waiting,
    /// So viele Bytes sind schon beim Server.
    Sending(u64),
    /// Alles ist beim Server, er muss den Eintrag noch bestätigen.
    Entered,
    /// Die Datei bleibt mit diesem Grund auf dem Rechner, bis die Person entscheidet.
    Failed(String),
}

impl HandedFile {
    pub fn object(&self) -> Option<ObjectRef> {
        let read = |text: &str| text.parse::<Id>().ok();
        Some(ObjectRef {
            project: read(&self.project)?,
            object: read(&self.entry)?,
        })
    }
}
