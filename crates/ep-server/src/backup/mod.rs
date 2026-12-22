//! Automatische Backups und ihre Wiederherstellung, siehe `docs/backup.md`.

mod archive;
mod drive;
mod error;
mod key;
mod restore;
mod run;
mod schedule;
mod status;

use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use tokio::task::spawn_blocking;

pub(crate) use drive::{CALLBACK_PATH as DRIVE_CALLBACK_PATH, endpoints as drive_endpoints};
pub use drive::{
    Download, DriveError, GoogleApi, RemoteBackup, download, is_paused as drive_is_paused,
    list_remote,
};
pub use error::BackupError;
pub use key::{BackupKey, InvalidBackupKey};
pub use restore::{Restored, restore};
pub use run::{Backups, Finished};
pub use schedule::{InvalidTimeOfDay, TimeOfDay};
pub use status::BackupStatus;
pub(crate) use status::endpoint;

/// Heißt so ein Backup des Event Planners?
pub fn is_backup_name(name: &str) -> bool {
    schedule::parse_file_name(name).is_some()
}

/// Alle fertigen Backups in `folder`, die ältesten zuerst. Andere Dateien
/// bleiben unbeachtet.
pub fn list(folder: &Path) -> Result<Vec<(SystemTime, PathBuf)>, BackupError> {
    let failed = |error| BackupError::io(folder, error);
    if !folder.is_dir() {
        return Err(BackupError::FolderMissing(folder.to_owned()));
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        if let Some(time) = name.to_str().and_then(schedule::parse_file_name) {
            found.push((time, entry.path()));
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// Führt etwas aus, das auf das Laufwerk wartet.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, BackupError> + Send + 'static,
) -> Result<T, BackupError> {
    match spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(_) => Err(BackupError::Cancelled),
        },
    }
}

/// Legt eine neue Datei an, auf Unix mit den angegebenen Zugriffsrechten.
fn create_file(path: &Path, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode & 0o777);
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

/// Legt einen leeren Ordner an, in den nur der Server sehen darf. Ein Rest von
/// einem früheren Versuch verschwindet.
fn create_private_folder(path: &Path) -> io::Result<()> {
    remove_folder(path)?;
    #[cfg(unix)]
    return std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(path);
    #[cfg(not(unix))]
    fs::create_dir(path)
}

fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Sichert, dass Umbenennungen auch einen Stromausfall überstehen. Windows
/// bietet das für Ordner nicht an.
fn sync_folder(path: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(path)?.sync_all()?;
    }
    Ok(())
}
