//! Was sich der Server zu Google Drive merkt.
//!
//! Steht in einer eigenen Datei neben der Datenbank. Eine Kopie nur der Datenbank
//! verrät den Zugang damit nicht, und Server 2 bekommt ihn nicht mit.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{google::Client, plan::Plan};
use crate::backup::sync_folder;

const FILE: &str = "google-drive.json";

/// Hat bewusst kein `Debug`, weil Geheimnisse darin stehen.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub client: Option<Client>,
    pub connection: Option<Connection>,
    /// Kennung des Ordners in Drive.
    pub folder: Option<String>,
    pub plan: Plan,
    pub is_paused: bool,
    /// Kommt der Zugang aus einem Backup oder von einem Server, der eines eingespielt
    /// hat? Dann nutzt ihn vermutlich noch ein anderer.
    pub is_restored: bool,
    pub last_upload: Option<LastUpload>,
}

impl Saved {
    /// Vergisst die Verbindung und gibt sie zurück, wenn der Zugriff auch bei Google
    /// enden soll. Nach dem Einspielen eines Backups bleibt er dort bestehen, sonst
    /// lüde auch der Server nichts mehr hoch, von dem es stammt.
    pub fn take_connection(&mut self) -> Option<Connection> {
        let connection = self.connection.take();
        let is_shared = std::mem::take(&mut self.is_restored);
        connection.filter(|_| !is_shared)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    /// Gilt, bis es jemand widerruft.
    pub refresh_token: String,
    /// E-Mail-Adresse, damit klar ist, wo die Backups liegen.
    pub account: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LastUpload {
    /// Sekunden seit 1970.
    pub at: u64,
    pub name: String,
    pub size: u64,
}

impl LastUpload {
    pub fn time(&self) -> SystemTime {
        UNIX_EPOCH
            .checked_add(Duration::from_secs(self.at))
            .unwrap_or(UNIX_EPOCH)
    }
}

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

/// `None`, wenn es die Datei nicht gibt.
pub fn load(path: &Path) -> io::Result<Option<Saved>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Erst fertig schreiben, dann umbenennen. So gibt es nach einem Absturz nie eine
/// halbe Datei.
pub fn save(path: &Path, saved: &Saved) -> io::Result<()> {
    let unfinished = path.with_extension("new");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&unfinished)?;
    file.write_all(&serde_json::to_vec_pretty(saved)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&unfinished, path)?;
    path.parent().map_or(Ok(()), sync_folder)
}

/// Hält das Hochladen an, nachdem ein Backup eingespielt wurde.
///
/// Das kann auch zur Probe auf einem zweiten Rechner sein. Beide schrieben sonst
/// in denselben Ordner, und der mit den alten Daten verdrängte gute Backups.
pub fn pause_restored(data_dir: &Path) -> io::Result<()> {
    let path = path(data_dir);
    match load(&path) {
        Ok(Some(saved)) => save(
            &path,
            &Saved {
                is_paused: true,
                is_restored: true,
                ..saved
            },
        ),
        Ok(None) => Ok(()),
        // Unlesbar gilt beim Start wie nicht eingerichtet und lädt nichts hoch.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(()),
        Err(error) => Err(error),
    }
}

/// Lädt dieser Server gerade absichtlich nichts hoch?
pub fn is_paused(data_dir: &Path) -> bool {
    matches!(load(&path(data_dir)), Ok(Some(saved)) if saved.is_paused)
}
