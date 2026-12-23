use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use ep_store::{ContentHash, FileStore, Store, StoredFile, snapshot};
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::{
    BackupError, BackupStatus,
    archive::{self, ArchiveWriter, is_portable},
    blocking, create_file, create_private_folder,
    drive::{Drive, GoogleApi, Step},
    list, remove_folder, schedule, sync_folder,
};
use crate::{
    config::BackupConfig,
    data_dir::{DATABASE, DataDir, FILES},
};

/// So oft wird nachgesehen, ob ein Backup fällig ist. Kurz, damit auch eine
/// verstellte Uhr oder ein Rechner im Ruhezustand nichts durcheinanderbringt.
const CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Pause nach einem Fehler.
const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// Name, solange ein Backup noch nicht fertig geschrieben und geprüft ist.
const PARTIAL_END: &str = ".partial";

/// Erstellt Backups des laufenden Servers.
#[derive(Clone)]
pub struct Backups {
    config: BackupConfig,
    /// Hier landen fertige Backups.
    folder: PathBuf,
    data: Arc<DataDir>,
    files: FileStore,
    cancel: CancellationToken,
    status: Arc<BackupStatus>,
    drive: Arc<Drive>,
}

/// Ein fertiges und geprüftes Backup.
#[derive(Debug)]
pub struct Finished {
    pub path: PathBuf,
    /// Größe des Backups in Bytes.
    pub size: u64,
    /// Inhalte der Dateiablage, die schon auf dem Server beschädigt sind. Das
    /// Backup enthält sie so, wie sie dort liegen.
    pub damaged: Vec<ContentHash>,
    /// Alte Backups, die nach der eingestellten Regel entfernt wurden.
    pub removed: usize,
}

impl Backups {
    /// `files` muss die Ablage in `data` sein. Mit `cancel` endet ein laufendes
    /// Backup vorzeitig.
    pub fn new(
        config: BackupConfig,
        data: Arc<DataDir>,
        files: FileStore,
        cancel: CancellationToken,
    ) -> Self {
        Self::with_google(config, data, files, cancel, GoogleApi::default())
    }

    /// Wie [`new`](Self::new), aber mit einem nachgebauten Google für Tests.
    pub fn with_google(
        config: BackupConfig,
        data: Arc<DataDir>,
        files: FileStore,
        cancel: CancellationToken,
        google: GoogleApi,
    ) -> Self {
        let folder = config.dir.clone().unwrap_or_else(|| data.backup_outbox());
        let drive = Drive::open(data.path(), config.clone(), folder.clone(), google);
        let drive = Arc::new(drive);
        Self {
            config,
            folder,
            data,
            files,
            cancel,
            status: Arc::new(BackupStatus::configured(Some(Arc::clone(&drive)))),
            drive,
        }
    }

    /// Wie die letzten Backups ausgegangen sind.
    pub fn status(&self) -> Arc<BackupStatus> {
        Arc::clone(&self.status)
    }

    /// Erstellt täglich ein Backup, bis `cancel` ausgelöst wird. Fehler stehen
    /// im Protokoll.
    ///
    /// Ohne eigenen Ordner bestimmt der Zeitplan für Google Drive, wann eines
    /// entsteht, siehe [`upload_to_drive`](Self::upload_to_drive).
    pub async fn run_daily(&self) {
        if self.config.is_drive_only() {
            return;
        }
        let mut wait_until = Instant::now();
        loop {
            if Instant::now() >= wait_until && self.is_due().await {
                match self.run(SystemTime::now()).await {
                    Ok(finished) => finished.log(),
                    Err(BackupError::Cancelled) => return,
                    Err(error) => {
                        error!(
                            error = &error as &dyn std::error::Error,
                            "Das Backup ist fehlgeschlagen. Ältere Backups sind unverändert, \
                             der nächste Versuch folgt in einer Stunde"
                        );
                        wait_until = Instant::now() + RETRY_AFTER;
                    }
                }
            }
            tokio::select! {
                () = sleep(CHECK_INTERVAL) => {}
                () = self.cancel.cancelled() => return,
            }
        }
    }

    /// Bringt Backups zu den eingestellten Zeiten nach Google Drive, bis `cancel`
    /// ausgelöst wird. Ohne Verbindung zu Google geschieht nichts.
    pub async fn upload_to_drive(&self) {
        loop {
            let now = SystemTime::now();
            if self.config.is_drive_only() {
                self.back_up_to_drive(now).await;
            } else if self.drive.wants_upload(now) && self.newest_is_settled(now).await {
                // Ist auf dem Server etwas beschädigt, bleiben auch in Drive alle.
                let may_remove = !self.status.has_damaged_files();
                tokio::select! {
                    _ = self.drive.upload(now, may_remove) => {}
                    () = self.cancel.cancelled() => return,
                }
            }
            tokio::select! {
                () = sleep(CHECK_INTERVAL) => {}
                () = self.drive.woken() => {}
                () = self.cancel.cancelled() => return,
            }
        }
    }

    /// Erstellt ein Backup, lädt es hoch und löscht es auf dem Server.
    ///
    /// Scheitert das Hochladen, bleibt es liegen und geht beim nächsten Mal hoch.
    pub(super) async fn back_up_to_drive(&self, now: SystemTime) {
        let folder = self.folder.clone();
        // Vor dem ersten Backup gibt es den Ordner noch nicht.
        let waiting = blocking(move || list(&folder)).await.unwrap_or_default();
        let waiting = times(&waiting).into_iter().rfind(|time| *time <= now);
        match self.drive.next_step(waiting, now) {
            None => return,
            Some(Step::Upload) => {}
            Some(Step::Create) => {
                self.drive.begin_creating();
                let result = self.run(now).await;
                self.drive.end_creating(result.as_ref().err());
                match result {
                    Ok(finished) => finished.log(),
                    Err(_) => return,
                }
            }
        }
        // Ist auf dem Server etwas beschädigt, bleiben alle älteren.
        let may_remove = !self.status.has_damaged_files();
        let uploaded = tokio::select! {
            uploaded = self.drive.upload(now, may_remove) => uploaded,
            () = self.cancel.cancelled() => None,
        };
        if let Some(name) = uploaded {
            self.remove(move |other| may_remove || other == name).await;
        }
    }

    /// Entsteht gerade ein neues Backup, lohnt es sich zu warten. Sonst ginge das
    /// von gestern hoch. Ist das neue gescheitert, ist das alte besser als keines.
    pub(super) async fn newest_is_settled(&self, now: SystemTime) -> bool {
        let folder = self.folder.clone();
        let is_due = match blocking(move || list(&folder)).await {
            Ok(backups) => schedule::is_due(&times(&backups), now, self.config.time),
            Err(_) => true,
        };
        !is_due || self.status.has_failed()
    }

    async fn is_due(&self) -> bool {
        let folder = self.folder.clone();
        let backups = blocking(move || list(&folder)).await;
        match backups {
            Ok(backups) => {
                let (times, now) = (times(&backups), SystemTime::now());
                // Backups aus der Zukunft zählen auch hier nicht.
                self.status
                    .found(times.iter().copied().filter(|time| *time <= now).max());
                schedule::is_due(&times, now, self.config.time)
            }
            // Der Versuch scheitert dann auch und meldet den Grund.
            Err(_) => true,
        }
    }

    /// Erstellt jetzt ein Backup, liest es testweise ein und entfernt danach
    /// alte.
    ///
    /// Bei einem Fehler bleiben alle vorhandenen Backups, wie sie sind.
    pub async fn run(&self, now: SystemTime) -> Result<Finished, BackupError> {
        let result = self.run_with(now, |file| file).await;
        self.status.finished(now, &result);
        self.drive.wake();
        result
    }

    /// `wrap` erlaubt Tests, Fehler beim Schreiben auszulösen.
    async fn run_with<W: SyncWrite>(
        &self,
        now: SystemTime,
        wrap: impl FnOnce(File) -> W + Send + 'static,
    ) -> Result<Finished, BackupError> {
        let target = self.folder.join(schedule::file_name(now));
        let mut partial = target.clone().into_os_string();
        partial.push(PARTIAL_END);
        let partial = PathBuf::from(partial);

        let result = self.create(&target, &partial, wrap).await;
        let temp = self.data.backup_temp();
        let failed = result.is_err();
        blocking(move || {
            if failed {
                let _ = fs::remove_file(partial);
            }
            // Bleibt etwas liegen, räumt das nächste Backup es weg.
            let _ = remove_folder(&temp);
            Ok(())
        })
        .await?;
        let (size, damaged) = result?;

        // Ist auf dem Server etwas beschädigt, liegt der gute Stand vielleicht
        // nur noch in einem alten Backup.
        let removed = if !damaged.is_empty() {
            0
        } else if self.config.is_drive_only() {
            // Ältere haben es nicht zu Google Drive geschafft und sind überholt.
            let newest = schedule::file_name(now);
            self.remove(move |name| name != newest).await
        } else {
            self.remove_expired(now).await
        };
        Ok(Finished {
            path: target,
            size,
            damaged,
            removed,
        })
    }

    async fn create<W: SyncWrite>(
        &self,
        target: &Path,
        partial: &Path,
        wrap: impl FnOnce(File) -> W + Send + 'static,
    ) -> Result<(u64, Vec<ContentHash>), BackupError> {
        let temp = self.data.backup_temp();
        let folder = self.folder.clone();
        let is_own = self.config.is_drive_only();
        blocking({
            let (temp, data) = (temp.clone(), Arc::clone(&self.data));
            move || {
                if is_own {
                    if !folder.is_dir() {
                        create_private_folder(&folder)
                            .map_err(|error| BackupError::io(&folder, error))?;
                    }
                } else {
                    check_folder(&folder, data.path())?;
                }
                remove_partial(&folder)?;
                create_private_folder(&temp).map_err(|error| BackupError::io(&temp, error))
            }
        })
        .await?;

        // Die Reihenfolge macht das Backup stimmig, siehe `FileStore::keep_all`.
        let keep = self.files.keep_all();
        let database = temp.join("snapshot.db");
        snapshot(&self.data.database(), &database).await?;

        let (size, damaged) = blocking({
            let this = self.clone();
            let (partial, database) = (partial.to_owned(), database.clone());
            move || {
                let contents = keep.contents()?;
                let result = this.write(&partial, &database, &contents, wrap)?;
                // Macht Platz für den Test.
                fs::remove_file(&database).map_err(|error| BackupError::io(&database, error))?;
                Ok(result)
            }
        })
        .await?;

        self.verify(partial, &temp.join("test.db")).await?;

        let (target, partial) = (target.to_owned(), partial.to_owned());
        let folder = self.folder.clone();
        blocking(move || {
            if target.exists() {
                let error = io::ErrorKind::AlreadyExists.into();
                return Err(BackupError::io(&target, error));
            }
            fs::rename(&partial, &target).map_err(|error| BackupError::io(&target, error))?;
            sync_folder(&folder).map_err(|error| BackupError::io(&folder, error))
        })
        .await?;
        Ok((size, damaged))
    }

    fn write<W: SyncWrite>(
        &self,
        partial: &Path,
        database: &Path,
        contents: &[StoredFile],
        wrap: impl FnOnce(File) -> W,
    ) -> Result<(u64, Vec<ContentHash>), BackupError> {
        let failed = |error| BackupError::io(partial, error);
        let file = create_file(partial, 0o666).map_err(failed)?;
        let mut archive = ArchiveWriter::new(wrap(file), &self.config.key, self.cancel.clone())
            .map_err(failed)?;

        add_file(&mut archive, DATABASE, database)?;
        for name in self
            .data
            .entries()
            .map_err(|error| BackupError::io(self.data.path(), error))?
        {
            let is_database = name.to_str().is_some_and(|name| {
                name.strip_prefix(DATABASE)
                    .is_some_and(|rest| ["", "-wal", "-shm", "-journal"].contains(&rest))
            });
            // Der Zwischenstand von Server 2 ändert sich ständig, und nach dem
            // Einspielen wäre er veraltet. Alles daraus steht auch noch auf den Geräten.
            let is_interim = name.to_str().is_some_and(Store::is_interim);
            if name != FILES && !is_database && !is_interim {
                let path = self.data.path().join(&name);
                let name = name
                    .into_string()
                    .map_err(|_| BackupError::UnusableName(path.clone()))?;
                add_all(&mut archive, &name, &path)?;
            }
        }
        let mut damaged = Vec::new();
        for content in contents {
            let hash = content.hash();
            let file = content.open()?;
            let name = format!("{FILES}/contents/{hash}");
            let found = archive
                .add(&name, 0o600, content.size(), file)
                .map_err(failed)?;
            if found != hash {
                damaged.push(hash);
            }
        }

        let mut output = archive.finish().map_err(failed)?;
        output.sync().map_err(failed)?;
        let size = fs::metadata(partial).map_err(failed)?.len();
        Ok((size, damaged))
    }

    /// Liest das Backup so ein, wie es auch die Wiederherstellung täte.
    ///
    /// Die Datenbank wird dafür geöffnet und nötigenfalls umgebaut. Vor einem
    /// Update zeigt sich so auch, ob der Umbau gelingt. Von den Dateien werden
    /// nur die Prüfsummen verglichen, damit der Test wenig Platz braucht.
    async fn verify(&self, backup: &Path, database: &Path) -> Result<(), BackupError> {
        blocking({
            let (key, cancel) = (self.config.key.clone(), self.cancel.clone());
            let (backup, database) = (backup.to_owned(), database.to_owned());
            move || {
                let file = File::open(&backup).map_err(|error| BackupError::io(&backup, error))?;
                archive::read(file, &backup, &key, &cancel, |entry, content| {
                    if entry.name == DATABASE {
                        super::restore::write_file(&database, entry.mode, content, &backup)?;
                    }
                    Ok(())
                })
            }
        })
        .await?;
        check_database(database).await
    }

    async fn remove_expired(&self, now: SystemTime) -> usize {
        let (folder, keep_days) = (self.folder.clone(), self.config.keep_days);
        // Lässt sich der Ordner nicht lesen, scheitert auch das Entfernen und
        // meldet den Grund.
        let backups = blocking(move || list(&folder)).await.unwrap_or_default();
        let expired: Vec<_> = schedule::expired(&times(&backups), now, keep_days)
            .into_iter()
            .map(schedule::file_name)
            .collect();
        self.remove(move |name| expired.iter().any(|expired| expired == name))
            .await
    }

    /// Entfernt die fertigen Backups auf dem Server, deren Name passt.
    ///
    /// Ein altes zu viel ist kein Grund, ein neues als gescheitert zu melden.
    async fn remove(&self, is_gone: impl Fn(&str) -> bool + Send + 'static) -> usize {
        let folder = self.folder.clone();
        let result = blocking(move || {
            let mut removed = 0;
            for (time, path) in list(&folder)? {
                if is_gone(&schedule::file_name(time)) {
                    fs::remove_file(&path).map_err(|error| BackupError::io(&path, error))?;
                    removed += 1;
                }
            }
            Ok(removed)
        })
        .await;
        result.unwrap_or_else(|error| {
            warn!(
                error = &error as &dyn std::error::Error,
                "Alte Backups ließen sich nicht entfernen"
            );
            0
        })
    }
}

impl Finished {
    /// Schreibt das Ergebnis ins Protokoll.
    pub fn log(&self) {
        info!(
            size = self.size,
            removed = self.removed,
            "Das Backup {} ist fertig und geprüft",
            self.path.display()
        );
        for hash in &self.damaged {
            error!(
                "Der Inhalt {hash} ist auf dem Server beschädigt. Bis das behoben ist, \
                 bleiben alle alten Backups liegen"
            );
        }
    }
}

/// Öffnet eine gesicherte Datenbank, baut sie nötigenfalls um und liest alles.
pub(super) async fn check_database(path: &Path) -> Result<(), BackupError> {
    if !path.exists() {
        return Err(BackupError::Damaged("Die Datenbank fehlt".into()));
    }
    let store = Store::open(path).await?;
    let result = store.check_everything().await;
    store.close().await;
    Ok(result?)
}

fn times(backups: &[(SystemTime, PathBuf)]) -> Vec<SystemTime> {
    backups.iter().map(|(time, _)| *time).collect()
}

/// Jedes Mal neu geprüft, weil das Laufwerk inzwischen fehlen kann.
fn check_folder(folder: &Path, data: &Path) -> Result<(), BackupError> {
    if !folder.is_dir() {
        return Err(BackupError::FolderMissing(folder.to_owned()));
    }
    let real = |path: &Path| {
        path.canonicalize()
            .map_err(|error| BackupError::io(path, error))
    };
    if real(folder)?.starts_with(real(data)?) {
        return Err(BackupError::FolderInsideData(folder.to_owned()));
    }
    Ok(())
}

/// Entfernt Reste abgebrochener Backups.
fn remove_partial(folder: &Path) -> Result<(), BackupError> {
    let failed = |error| BackupError::io(folder, error);
    for entry in fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        let is_partial = name
            .to_str()
            .and_then(|name| name.strip_suffix(PARTIAL_END))
            .and_then(schedule::parse_file_name)
            .is_some();
        if is_partial {
            fs::remove_file(entry.path()).map_err(failed)?;
        }
    }
    Ok(())
}

/// Fügt eine Datei oder einen Ordner mit allem darin hinzu.
fn add_all<W: Write>(
    archive: &mut ArchiveWriter<W>,
    name: &str,
    path: &Path,
) -> Result<(), BackupError> {
    let failed = |error| BackupError::io(path, error);
    let kind = fs::symlink_metadata(path).map_err(failed)?.file_type();
    if kind.is_file() {
        return add_file(archive, name, path);
    }
    if !kind.is_dir() {
        // Ein Verweis zeigt vielleicht auf Daten, die sonst unbemerkt fehlten.
        return Err(failed(io::Error::other(
            "Weder Datei noch Ordner, das lässt sich nicht sichern",
        )));
    }
    for entry in fs::read_dir(path).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        let Some(child) = entry
            .file_name()
            .to_str()
            .map(|child| format!("{name}/{child}"))
        else {
            return Err(BackupError::UnusableName(path));
        };
        add_all(archive, &child, &path)?;
    }
    Ok(())
}

fn add_file<W: Write>(
    archive: &mut ArchiveWriter<W>,
    name: &str,
    path: &Path,
) -> Result<(), BackupError> {
    if !is_portable(name) || name == archive::CHECKSUMS {
        return Err(BackupError::UnusableName(path.to_owned()));
    }
    let failed = |error| BackupError::io(path, error);
    let file = File::open(path).map_err(failed)?;
    let metadata = file.metadata().map_err(failed)?;
    archive
        .add(name, mode(&metadata), metadata.len(), file)
        .map_err(failed)?;
    Ok(())
}

#[cfg(unix)]
fn mode(metadata: &fs::Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o777
}

#[cfg(not(unix))]
fn mode(_metadata: &fs::Metadata) -> u32 {
    0o600
}

/// Ein Ziel, das alles Geschriebene dauerhaft auf das Laufwerk bringen kann.
trait SyncWrite: Write {
    fn sync(&mut self) -> io::Result<()>;
}

impl SyncWrite for File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::BackupKey;
    use ep_store::FileLimits;
    use tempfile::TempDir;

    /// Verhält sich nach `left` Bytes wie ein volles Laufwerk.
    struct Full {
        file: File,
        left: usize,
    }

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.left == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            let count = self.file.write(&bytes[..bytes.len().min(self.left)])?;
            self.left -= count;
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl SyncWrite for Full {
        fn sync(&mut self) -> io::Result<()> {
            self.file.sync_all()
        }
    }

    /// Schreibt alles, verändert dabei aber ein Byte.
    struct Faulty {
        file: File,
        position: usize,
    }

    impl Write for Faulty {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let mut bytes = bytes.to_vec();
            if let Some(byte) = bytes.get_mut(self.position) {
                *byte ^= 1;
            }
            self.file.write_all(&bytes)?;
            self.position = self.position.checked_sub(bytes.len()).unwrap_or(usize::MAX);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl SyncWrite for Faulty {
        fn sync(&mut self) -> io::Result<()> {
            self.file.sync_all()
        }
    }

    async fn setup(data: &TempDir, target: &TempDir) -> Backups {
        let data = Arc::new(DataDir::lock(data.path()).unwrap());
        let limits = FileLimits {
            max_file: 1 << 20,
            max_total: 1 << 20,
        };
        let files = FileStore::open(data.files(), limits).unwrap();
        Store::open(data.database()).await.unwrap().close().await;
        let config = BackupConfig {
            dir: Some(target.path().to_owned()),
            key: BackupKey::generate(),
            time: "02:00".parse().unwrap(),
            keep_days: 1,
        };
        Backups::new(config, data, files, CancellationToken::new())
    }

    #[tokio::test]
    async fn interim_state_is_not_part_of_a_backup() {
        let (data, target) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let backups = setup(&data, &target).await;
        let store = Store::open(backups.data.database()).await.unwrap();
        let interim = store.begin_interim().await.unwrap();
        fs::write(data.path().join("weiteres"), "bleibt").unwrap();
        let backup = backups.run(SystemTime::now()).await.unwrap();
        interim.close().await;
        store.close().await;
        let (key, now) = (backups.config.key.clone(), SystemTime::now());
        let locked = Arc::clone(&backups.data);
        drop(backups);
        super::super::restore(&locked, &backup.path, &key, now)
            .await
            .unwrap();
        let names = locked.entries().unwrap();
        assert!(names.contains(&"weiteres".into()));
        assert!(
            !names
                .iter()
                .any(|name| Store::is_interim(name.to_str().unwrap()))
        );
    }

    #[tokio::test]
    async fn full_disk_and_faulty_disk_leave_the_last_good_backup() {
        let (data, target) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let backups = setup(&data, &target).await;
        let start = SystemTime::now() - Duration::from_secs(100 * 24 * 60 * 60);
        let good = backups.run(start).await.unwrap();
        let good_bytes = fs::read(&good.path).unwrap();

        // Die Größe schwankt etwas, weil `age` zufällige Füllzeichen einbaut.
        for (number, left) in [0, 1000, 5000, good_bytes.len() * 3 / 4]
            .into_iter()
            .enumerate()
        {
            let now = start + Duration::from_secs(number as u64 + 1);
            let result = backups.run_with(now, move |file| Full { file, left }).await;
            assert!(
                matches!(result, Err(BackupError::DiskFull(_))),
                "{left}: {result:?}"
            );
        }
        let position = good_bytes.len() / 2;
        let result = backups
            .run_with(SystemTime::now(), move |file| Faulty { file, position })
            .await;
        assert!(matches!(result, Err(BackupError::Damaged(_))), "{result:?}");

        // Nur das gute ist noch da, ohne Reste.
        let left: Vec<_> = fs::read_dir(target.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(left, [good.path]);
        assert_eq!(fs::read(&left[0]).unwrap(), good_bytes);
        assert!(!backups.data.backup_temp().exists());
    }
}
