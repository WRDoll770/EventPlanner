use std::{fs, io::Write, path::Path};

use ep_core::Id;
use serde::{Deserialize, Serialize};

use crate::AppError;

const FILE: &str = "geraet.json";

/// Wer an diesem Rechner etwas ändert, solange es keine Anmeldung gibt.
///
/// Der Verfasser steht für „wer auch immer diese App benutzt“. Beim Verbinden
/// mit einem Server treten die echten Kennungen an diese Stelle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub device: Id,
    pub author: Id,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    device: String,
    author: String,
}

impl Identity {
    /// Liest die Kennungen aus `folder`. Fehlen sie oder sind sie unlesbar,
    /// entstehen neue. Vorhandene Änderungen bleiben davon unberührt.
    pub fn load_or_create(folder: &Path) -> Result<Self, AppError> {
        let path = folder.join(FILE);
        let stored = fs::read_to_string(&path).ok();
        if let Some(identity) = stored.as_deref().and_then(Self::parse) {
            return Ok(identity);
        }
        let identity = Self {
            device: new_id()?,
            author: new_id()?,
        };
        let stored = Stored {
            device: identity.device.to_string(),
            author: identity.author.to_string(),
        };
        let text = serde_json::to_string(&stored).expect("nur Texte, das geht immer");
        // Erst vollständig schreiben, dann umbenennen. So steht nach einem
        // Absturz nie eine halbe Datei da.
        let unfinished = path.with_extension("neu");
        let mut file = fs::File::create(&unfinished)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&unfinished, &path)?;
        Ok(identity)
    }

    fn parse(text: &str) -> Option<Self> {
        let stored: Stored = serde_json::from_str(text).ok()?;
        Some(Self {
            device: stored.device.parse().ok()?,
            author: stored.author.parse().ok()?,
        })
    }
}

/// Eine neue zufällige Kennung.
pub fn new_id() -> Result<Id, AppError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)?;
    Ok(Id::from_u128(u128::from_be_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn stays_the_same_until_the_file_is_unreadable() {
        let folder = TempDir::new().unwrap();
        let first = Identity::load_or_create(folder.path()).unwrap();
        assert_ne!(first.device, first.author);
        assert_eq!(Identity::load_or_create(folder.path()).unwrap(), first);

        fs::write(folder.path().join(FILE), "{").unwrap();
        let second = Identity::load_or_create(folder.path()).unwrap();
        assert_ne!(second, first);
        assert_eq!(Identity::load_or_create(folder.path()).unwrap(), second);
    }
}
