use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use tokio_util::sync::CancellationToken;

use super::{
    BackupError, BackupKey, archive, blocking, create_file, create_private_folder, remove_folder,
    run::check_database, schedule, sync_folder,
};
use crate::data_dir::{DATABASE, DataDir};

/// Ergebnis einer Wiederherstellung.
#[derive(Debug, PartialEq, Eq)]
pub struct Restored {
    /// Anzahl der wiederhergestellten Dateien, einschließlich der Datenbank.
    pub files: usize,
    /// Hier liegen die Daten, die vorher im Datenverzeichnis waren.
    pub replaced: Option<PathBuf>,
}

/// Ersetzt alle Daten durch die aus einem Backup.
///
/// Das Backup wird zuerst vollständig gelesen und geprüft. Scheitert das,
/// bleiben die vorhandenen Daten unverändert. Sonst kommen sie in einen eigenen
/// Ordner, gelöscht wird nichts.
///
/// Bricht der Austausch ab, startet der Server nicht. Ein zweiter Aufruf bringt
/// ihn zu Ende.
pub async fn restore(
    data: &DataDir,
    backup: &Path,
    key: &BackupKey,
    now: SystemTime,
) -> Result<Restored, BackupError> {
    let temp = data.restore_temp();
    let result = extract(&temp, backup, key).await;
    let files = match result {
        Ok(files) => files,
        Err(error) => {
            // Bleibt etwas liegen, räumt der nächste Versuch es weg.
            let _ = blocking(move || Ok(remove_folder(&temp))).await;
            return Err(error);
        }
    };
    let replaced = swap(data, now)?;
    Ok(Restored { files, replaced })
}

async fn extract(temp: &Path, backup: &Path, key: &BackupKey) -> Result<usize, BackupError> {
    let files = blocking({
        let (temp, backup, key) = (temp.to_owned(), backup.to_owned(), key.clone());
        move || {
            let input = File::open(&backup).map_err(|error| BackupError::io(&backup, error))?;
            create_private_folder(&temp).map_err(|error| BackupError::io(&temp, error))?;
            let mut files = 0;
            let never = CancellationToken::new();
            archive::read(input, &backup, &key, &never, |entry, content| {
                // `archive::read` lässt nur Namen durch, die im Ordner bleiben.
                let path = temp.join(&entry.name);
                if let Some(folder) = path.parent() {
                    fs::create_dir_all(folder).map_err(|error| BackupError::io(folder, error))?;
                }
                write_file(&path, entry.mode, content, &backup)?;
                files += 1;
                Ok(())
            })?;
            Ok(files)
        }
    })
    .await?;
    // Baut eine ältere Datenbank schon hier um. Gelingt das nicht, gelten noch
    // die alten Daten.
    check_database(&temp.join(DATABASE)).await?;
    Ok(files)
}

/// Schreibt eine Datei aus einem Backup und bringt sie auf das Laufwerk.
pub(super) fn write_file(
    path: &Path,
    mode: u32,
    content: &mut dyn Read,
    backup: &Path,
) -> Result<(), BackupError> {
    let failed = |error| BackupError::io(path, error);
    let mut file = create_file(path, mode).map_err(failed)?;
    let mut buffer = vec![0; 64 * 1024];
    // Nicht `io::copy`, weil sonst offen bliebe, welche Seite scheitert.
    loop {
        let count = content
            .read(&mut buffer)
            .map_err(|error| archive::read_error(backup, error))?;
        if count == 0 {
            break;
        }
        io::Write::write_all(&mut file, &buffer[..count]).map_err(failed)?;
    }
    file.sync_all().map_err(failed)
}

/// Bringt die geprüften Daten an ihren Platz und die alten zur Seite.
fn swap(data: &DataDir, now: SystemTime) -> Result<Option<PathBuf>, BackupError> {
    let failed = |error| BackupError::io(data.path(), error);
    let (temp, ready) = (data.restore_temp(), data.restore_ready());
    sync_folders(&temp).map_err(failed)?;

    // Rest eines abgebrochenen Austauschs. Dieselben Daten liegen noch im Backup.
    remove_folder(&ready).map_err(failed)?;
    let old = data.entries().map_err(failed)?;
    let replaced = data.replaced(&schedule::time_text(now));
    if !old.is_empty() {
        create_new_private_folder(&replaced)?;
    }

    // Ab hier startet der Server erst wieder, wenn alles fertig ist.
    fs::rename(&temp, &ready).map_err(failed)?;
    sync_folder(data.path()).map_err(failed)?;
    for name in &old {
        fs::rename(data.path().join(name), replaced.join(name)).map_err(failed)?;
    }
    for entry in fs::read_dir(&ready).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        fs::rename(ready.join(&name), data.path().join(&name)).map_err(failed)?;
    }
    sync_folder(data.path()).map_err(failed)?;
    if !old.is_empty() {
        sync_folder(&replaced).map_err(failed)?;
    }
    fs::remove_dir(&ready).map_err(failed)?;
    sync_folder(data.path()).map_err(failed)?;
    Ok((!old.is_empty()).then_some(replaced))
}

/// Anders als [`create_private_folder`] entfernt das nie etwas. Im Ordner
/// könnten Daten einer früheren Wiederherstellung liegen.
fn create_new_private_folder(path: &Path) -> Result<(), BackupError> {
    let failed = |error| BackupError::io(path, error);
    if path.exists() {
        return Err(failed(io::ErrorKind::AlreadyExists.into()));
    }
    create_private_folder(path).map_err(failed)
}

fn sync_folders(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_folders(&entry.path())?;
        }
    }
    sync_folder(folder)
}
