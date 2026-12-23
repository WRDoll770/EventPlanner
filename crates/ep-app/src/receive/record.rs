//! Was sich die App zu jeder empfangenen Datei merkt, auch über einen Neustart.

use std::{
    fs,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use ep_core::{FoundCopy, Id, WallTime};
use ep_sync::temp_share::CHECKSUM_BLOCK;
use serde::{Deserialize, Serialize};

use super::source::Source;
use crate::{AppError, saved::write_private};

const FILE: &str = "empfangen.json";

#[derive(Default, Serialize, Deserialize)]
pub struct Saved {
    /// Diesen Ordner hat die Person zuletzt gewählt.
    pub folder: Option<PathBuf>,
    /// Die neueste zuerst.
    pub files: Vec<Record>,
}

/// Hat bewusst kein `Debug`, denn in [`Source`] steht der Link.
#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub sender: String,
    /// Schon so, dass jedes System ihn speichern kann. Am Ende der wirkliche Name.
    pub name: String,
    pub folder: PathBuf,
    pub size: u64,
    /// So lange bleibt die Datei, sobald sie fertig ist. Ohne Angabe für immer.
    pub keep_ms: Option<u64>,
    /// Prüfsummen (`blake3`) des Originals, je [`CHECKSUM_BLOCK`] eine.
    pub checksums: Vec<String>,
    pub phase: Phase,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Phase {
    Loading {
        source: Source,
        /// Stelle in der Liste hinter dem Link.
        number: usize,
        /// Zu diesem Stand der Datei gehört, was schon da ist.
        tag: Option<String>,
        /// Steht vor dem Umbenennen fest. So findet die App ihre Datei auch dann
        /// wieder, wenn sie genau dabei endet.
        final_name: Option<String>,
    },
    Done {
        /// In Millisekunden seit 1970.
        delete_at: Option<u64>,
    },
}

impl Saved {
    /// Eine unlesbare Datei beendet nur das Laden und Löschen. Die Dateien selbst
    /// bleiben, wie sie sind.
    pub fn load(folder: &Path) -> Self {
        fs::read_to_string(folder.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, folder: &Path) -> Result<(), AppError> {
        // Scheitert nur an Pfaden, die kein Unicode sind.
        let text = serde_json::to_string(self).map_err(io::Error::from)?;
        write_private(&folder.join(FILE), &text)
    }
}

impl Record {
    /// Hier sammelt sich die Datei, solange sie nicht fertig und geprüft ist.
    pub fn part(&self) -> PathBuf {
        self.folder.join(format!("event-planner-{}.teil", self.id))
    }

    pub fn path(&self) -> PathBuf {
        self.folder.join(&self.name)
    }

    pub const fn delete_at(&self) -> Option<WallTime> {
        match self.phase {
            Phase::Done {
                delete_at: Some(millis),
            } => Some(WallTime::from_unix_millis(millis)),
            _ => None,
        }
    }

    /// Anfang und Länge des ersten Teils, zu dem die Prüfsumme noch fehlt.
    pub const fn missing_checksum(&self) -> Option<(u64, u64)> {
        let start = self.checksums.len() as u64 * CHECKSUM_BLOCK;
        if start >= self.size {
            return None;
        }
        let left = self.size - start;
        let length = if left < CHECKSUM_BLOCK {
            left
        } else {
            CHECKSUM_BLOCK
        };
        Some((start, length))
    }

    /// Vergleicht den Inhalt von `path` mit dem Original. `Some` ist die Stelle, ab der
    /// er nicht stimmt.
    pub fn first_difference(&self, path: &Path) -> io::Result<Option<u64>> {
        let mut file = File::open(path)?;
        let mut position = 0;
        for expected in &self.checksums {
            let length = CHECKSUM_BLOCK.min(self.size.saturating_sub(position));
            let mut hasher = blake3::Hasher::new();
            hasher.update_reader((&mut file).take(length))?;
            if hasher.count() != length || hasher.finalize().to_hex().as_str() != expected {
                return Ok(Some(position));
            }
            position += length;
        }
        let is_complete = position == self.size && file.metadata()?.len() == self.size;
        Ok((!is_complete).then_some(position))
    }

    /// Sieht nach, was aus der fertigen Datei geworden ist.
    pub fn find(&self) -> FoundCopy {
        let path = self.path();
        match fs::symlink_metadata(&path) {
            // Mit einem Ordner oder einer Verknüpfung an dieser Stelle hat die App
            // nichts zu tun.
            Ok(metadata) if !metadata.is_file() => FoundCopy::Gone,
            Ok(metadata) if metadata.len() != self.size => FoundCopy::Changed,
            Ok(_) => match self.first_difference(&path) {
                Ok(None) => FoundCopy::Unchanged,
                Ok(Some(_)) => FoundCopy::Changed,
                Err(_) => FoundCopy::Unknown,
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound && self.folder.is_dir() => {
                FoundCopy::Gone
            }
            // Vielleicht ist nur das Laufwerk gerade nicht angeschlossen.
            Err(_) => FoundCopy::Unknown,
        }
    }
}

pub fn new_id() -> Result<String, AppError> {
    crate::identity::new_id().map(|id: Id| id.to_string())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn done(folder: &TempDir, content: &[u8]) -> Record {
        let record = Record {
            id: "1".to_owned(),
            sender: "Kim".to_owned(),
            name: "Plan.pdf".to_owned(),
            folder: folder.path().to_owned(),
            size: content.len() as u64,
            keep_ms: None,
            checksums: match content {
                [] => Vec::new(),
                _ => vec![blake3::hash(content).to_hex().to_string()],
            },
            phase: Phase::Done { delete_at: Some(5) },
        };
        fs::write(record.path(), content).unwrap();
        record
    }

    #[test]
    fn a_copy_counts_as_unchanged_only_with_the_same_content() {
        let folder = TempDir::new().unwrap();
        let record = done(&folder, b"0123456789");
        assert_eq!(record.find(), FoundCopy::Unchanged);
        // Nur später gespeichert, sonst gleich.
        fs::write(record.path(), b"0123456789").unwrap();
        assert_eq!(record.find(), FoundCopy::Unchanged);
        for changed in [&b"0123456780"[..], b"012345678", b"01234567890", b""] {
            fs::write(record.path(), changed).unwrap();
            assert_eq!(record.find(), FoundCopy::Changed);
        }
        fs::remove_file(record.path()).unwrap();
        assert_eq!(record.find(), FoundCopy::Gone);
        fs::create_dir(record.path()).unwrap();
        assert_eq!(record.find(), FoundCopy::Gone);
        // Das ganze Laufwerk ist weg.
        drop(folder);
        assert_eq!(record.find(), FoundCopy::Unknown);
    }

    #[test]
    fn empty_files_have_no_checksum() {
        let folder = TempDir::new().unwrap();
        let record = done(&folder, b"");
        assert_eq!(record.missing_checksum(), None);
        assert_eq!(record.find(), FoundCopy::Unchanged);
        fs::write(record.path(), b"x").unwrap();
        assert_eq!(record.find(), FoundCopy::Changed);
    }

    #[test]
    fn every_byte_belongs_to_exactly_one_checksum() {
        let folder = TempDir::new().unwrap();
        let mut record = done(&folder, b"");
        record.size = 2 * CHECKSUM_BLOCK + 3;
        let mut parts = Vec::new();
        while let Some(part) = record.missing_checksum() {
            parts.push(part);
            record.checksums.push(String::new());
        }
        let expected = [
            (0, CHECKSUM_BLOCK),
            (CHECKSUM_BLOCK, CHECKSUM_BLOCK),
            (2 * CHECKSUM_BLOCK, 3),
        ];
        assert_eq!(parts, expected);
    }

    #[test]
    fn damage_only_empties_the_list() {
        let folder = TempDir::new().unwrap();
        let saved = Saved {
            folder: Some(folder.path().to_owned()),
            files: vec![done(&folder, b"x")],
        };
        saved.save(folder.path()).unwrap();
        let loaded = Saved::load(folder.path());
        assert_eq!(loaded.folder, saved.folder);
        assert_eq!(loaded.files[0].delete_at(), saved.files[0].delete_at());
        fs::write(folder.path().join(FILE), "{").unwrap();
        assert!(Saved::load(folder.path()).files.is_empty());
        assert!(folder.path().join("Plan.pdf").exists());
    }
}
