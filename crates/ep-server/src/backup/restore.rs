use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use ep_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use super::{
    BackupError, BackupKey, archive, blocking, create_file, create_private_folder, drive,
    remove_folder, run::check_database, schedule, sync_folder,
};
use crate::{
    data_dir::{DATABASE, DataDir},
    main_servers,
    sync::new_id,
};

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
    let database = temp.join(DATABASE);
    check_database(&database).await?;
    let store = Store::open(&database).await?;
    let result = finish(&store).await;
    store.close().await;
    result?;
    drive::pause_restored(temp).map_err(|error| BackupError::io(temp, error))?;
    Ok(files)
}

/// Sorgt dafür, dass alte Sitzungen enden und Geräte und Server 2 zurückbringen,
/// was seit dem Backup dazukam.
async fn finish(store: &Store) -> Result<(), StoreError> {
    // Server 2 folgt dem Stand von Server 1 und hat keinen eigenen.
    let is_second = main_servers::is_second(store).await?;
    store.finish_restore((!is_second).then(new_id)).await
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
    let (temp, marker) = (data.restore_temp(), data.restore_marker());
    sync_folders(&temp).map_err(failed)?;

    // Scheitert etwas vor der Markierung, sind die Daten noch unberührt. Stammt
    // schon eine von einem früheren Versuch, bleibt sie dabei bestehen.
    let old = data.entries().map_err(failed)?;
    let replaced = data.replaced(&schedule::time_text(now));
    if !old.is_empty() {
        create_new_private_folder(&replaced)?;
    }
    let file = File::create(&marker).map_err(|error| BackupError::io(&marker, error))?;
    file.sync_all().map_err(failed)?;
    drop(file);
    sync_folder(data.path()).map_err(failed)?;

    // Ab hier startet der Server erst wieder, wenn alles fertig ist.
    for name in &old {
        fs::rename(data.path().join(name), replaced.join(name)).map_err(failed)?;
    }
    for entry in fs::read_dir(&temp).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        fs::rename(temp.join(&name), data.path().join(&name)).map_err(failed)?;
    }
    if !old.is_empty() {
        sync_folder(&replaced).map_err(failed)?;
    }
    fs::remove_dir(&temp).map_err(failed)?;
    sync_folder(data.path()).map_err(failed)?;

    fs::remove_file(&marker).map_err(failed)?;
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;
    use crate::{DataDirError, backup::archive::ArchiveWriter};

    fn is_blocked(data: &DataDir) -> bool {
        matches!(data.check_complete(), Err(DataDirError::UnfinishedRestore))
    }

    #[tokio::test]
    async fn server_stays_blocked_until_a_restore_is_finished() {
        let (folder, backups) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let data = DataDir::lock(folder.path()).unwrap();
        let key = BackupKey::generate();
        let empty = backups.path().join("empty.db");
        Store::open(&empty).await.unwrap().close().await;
        let database = fs::read(&empty).unwrap();
        let write = |name: &str, extra: Option<&str>| {
            let path = backups.path().join(name);
            let file = File::create(&path).unwrap();
            let mut archive = ArchiveWriter::new(file, &key, CancellationToken::new()).unwrap();
            for name in [DATABASE].into_iter().chain(extra) {
                let size = database.len() as u64;
                archive.add(name, 0o600, size, &database[..]).unwrap();
            }
            archive.finish().unwrap();
            path
        };
        let good = write("good", None);
        // Dieser Ordner kann die Sperrdatei nicht ersetzen. So bricht der
        // Austausch ab, nachdem die alten Daten schon zur Seite gelegt sind.
        let stuck = write("stuck", Some("lock/file"));
        fs::write(data.database(), "alt").unwrap();
        fs::write(folder.path().join("server.key"), "geheim").unwrap();
        let start = SystemTime::now();
        let replaced = |seconds| {
            let time = start + Duration::from_secs(seconds);
            (time, data.replaced(&schedule::time_text(time)))
        };

        let (time, first) = replaced(0);
        restore(&data, &stuck, &key, time).await.unwrap_err();
        assert!(is_blocked(&data));
        assert_eq!(fs::read(first.join(DATABASE)).unwrap(), b"alt");

        // Dieser Versuch scheitert, bevor er etwas austauscht.
        let (time, occupied) = replaced(10);
        fs::create_dir(&occupied).unwrap();
        fs::write(folder.path().join("rest"), "").unwrap();
        restore(&data, &good, &key, time).await.unwrap_err();
        assert!(is_blocked(&data));
        // Ein unlesbares Backup ändert daran auch nichts.
        restore(&data, &empty, &key, time).await.unwrap_err();
        assert!(is_blocked(&data));

        let (time, _) = replaced(20);
        restore(&data, &good, &key, time).await.unwrap();
        assert!(!is_blocked(&data));
        assert_eq!(data.entries().unwrap(), [DATABASE]);
        assert!(!data.restore_temp().exists());
        // Die ursprünglichen Daten sind noch da.
        assert_eq!(fs::read(first.join(DATABASE)).unwrap(), b"alt");
        assert_eq!(fs::read(first.join("server.key")).unwrap(), b"geheim");
    }

    #[tokio::test]
    async fn failure_before_the_first_swap_does_not_block_the_server() {
        let folder = TempDir::new().unwrap();
        let data = DataDir::lock(folder.path()).unwrap();
        fs::write(data.database(), "alt").unwrap();
        fs::create_dir(data.restore_temp()).unwrap();
        let now = SystemTime::now();
        fs::create_dir(data.replaced(&schedule::time_text(now))).unwrap();

        swap(&data, now).unwrap_err();
        data.check_complete().unwrap();
        assert_eq!(fs::read(data.database()).unwrap(), b"alt");
    }
}
