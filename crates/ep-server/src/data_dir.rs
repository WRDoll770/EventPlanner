use std::{
    error::Error,
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
};

pub const DATABASE: &str = "event-planner.db";
pub const FILES: &str = "files";
const LOCK: &str = "lock";
const VERSION: &str = "server-version";
const BACKUP_TEMP: &str = "backup-temp";
const BACKUP_OUTBOX: &str = "backup-outbox";
const RESTORE_TEMP: &str = "restore-temp";
const RESTORE_DOWNLOAD: &str = "restore-download";
const RESTORE_UNFINISHED: &str = "restore-unfinished";
const REPLACED_PREFIX: &str = "replaced-";

/// Das Datenverzeichnis des Servers.
///
/// Solange dieser Wert lebt, kann kein zweiter Server und keine
/// Wiederherstellung darauf zugreifen.
#[derive(Debug)]
pub struct DataDir {
    path: PathBuf,
    /// Das Betriebssystem löst die Sperre auch nach einem Absturz.
    _lock: File,
}

impl DataDir {
    /// Belegt das Verzeichnis. Es muss schon vorhanden sein.
    pub fn lock(path: impl Into<PathBuf>) -> Result<Self, DataDirError> {
        let path = path.into();
        // Nicht selbst anlegen: Bei einem Tippfehler begänne sonst unbemerkt ein
        // leerer Server.
        if !path.is_dir() {
            return Err(DataDirError::Missing(path));
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.join(LOCK))
            .map_err(DataDirError::Io)?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => DataDirError::InUse,
            TryLockError::Error(error) => DataDirError::Io(error),
        })?;
        Ok(Self { path, _lock: lock })
    }

    /// Scheitert, wenn eine Wiederherstellung mitten im Austausch der Daten
    /// abgebrochen ist. Der Server begänne sonst womöglich leer.
    pub fn check_complete(&self) -> Result<(), DataDirError> {
        if self.restore_marker().exists() {
            return Err(DataDirError::UnfinishedRestore);
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn database(&self) -> PathBuf {
        self.path.join(DATABASE)
    }

    pub fn files(&self) -> PathBuf {
        self.path.join(FILES)
    }

    /// Platz für unverschlüsselte Zwischenstände eines Backups. Sie bleiben auf
    /// demselben Laufwerk wie die Daten selbst.
    pub fn backup_temp(&self) -> PathBuf {
        self.path.join(BACKUP_TEMP)
    }

    /// Hier wartet ein fertiges Backup auf Google Drive, wenn es keinen eigenen
    /// Ordner für Backups gibt.
    pub fn backup_outbox(&self) -> PathBuf {
        self.path.join(BACKUP_OUTBOX)
    }

    /// Ein Backup, das aus Google Drive kommt, bis es eingespielt ist.
    pub fn restore_download(&self) -> PathBuf {
        self.path.join(RESTORE_DOWNLOAD)
    }

    /// Hier entsteht eine Wiederherstellung. Die alten Daten gelten noch.
    pub fn restore_temp(&self) -> PathBuf {
        self.path.join(RESTORE_TEMP)
    }

    /// Diese Datei gibt es, solange eine Wiederherstellung Daten austauscht.
    /// Sie verschwindet erst, wenn alles an seinem Platz ist.
    pub fn restore_marker(&self) -> PathBuf {
        self.path.join(RESTORE_UNFINISHED)
    }

    /// Hierhin kommen Daten, die eine Wiederherstellung ersetzt.
    pub fn replaced(&self, time: &str) -> PathBuf {
        self.path.join(format!("{REPLACED_PREFIX}{time}"))
    }

    /// Die Version, die dieses Verzeichnis zuletzt benutzt hat.
    pub fn last_version(&self) -> io::Result<Option<String>> {
        match fs::read(self.path.join(VERSION)) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn set_last_version(&self, version: &str) -> io::Result<()> {
        fs::write(self.path.join(VERSION), version)
    }

    /// Namen aller Daten auf der obersten Ebene, ohne Hilfsdateien.
    ///
    /// Auch Unbekanntes gehört dazu. Wer etwas Neues im Datenverzeichnis
    /// speichert, muss für das Backup also nichts tun.
    pub fn entries(&self) -> io::Result<Vec<std::ffi::OsString>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let name = entry?.file_name();
            let is_helper = name.to_str().is_some_and(|name| {
                [
                    LOCK,
                    BACKUP_TEMP,
                    BACKUP_OUTBOX,
                    RESTORE_TEMP,
                    RESTORE_DOWNLOAD,
                    RESTORE_UNFINISHED,
                ]
                .contains(&name)
                    || name.starts_with(REPLACED_PREFIX)
                    // Legt Linux auf eigenen Laufwerken an, nur für root lesbar.
                    || name == "lost+found"
            });
            if !is_helper {
                names.push(name);
            }
        }
        names.sort_unstable();
        Ok(names)
    }
}

/// Das Datenverzeichnis ist nicht benutzbar.
#[derive(Debug)]
pub enum DataDirError {
    Missing(PathBuf),
    InUse,
    UnfinishedRestore,
    Io(io::Error),
}

impl fmt::Display for DataDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => {
                write!(f, "Das Datenverzeichnis {} gibt es nicht", path.display())
            }
            Self::InUse => write!(
                f,
                "Ein laufender Server benutzt das Datenverzeichnis. Bitte zuerst beenden"
            ),
            Self::UnfinishedRestore => write!(
                f,
                "Eine Wiederherstellung wurde unterbrochen. Bitte „ep-server restore“ wiederholen"
            ),
            Self::Io(_) => write!(f, "Das Datenverzeichnis ist nicht nutzbar"),
        }
    }
}

impl Error for DataDirError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}
