use std::{
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
};

use ep_store::{FileStoreError, StoreError};

/// Ein Backup oder eine Wiederherstellung ist fehlgeschlagen.
#[derive(Debug)]
pub enum BackupError {
    /// Der Ordner für Backups fehlt, etwa weil ein Laufwerk nicht verbunden ist.
    FolderMissing(PathBuf),
    /// Backups im Datenverzeichnis gingen zusammen mit den Daten verloren.
    FolderInsideData(PathBuf),
    /// Auf dem Laufwerk dieses Ordners ist kein Platz mehr.
    DiskFull(PathBuf),
    /// Das Backup wurde mit einem anderen Schlüssel erstellt.
    WrongKey,
    /// Die Datei ist kein Backup, unvollständig oder verändert.
    Damaged(String),
    /// Der Name lässt sich nicht auf jedem System wiederherstellen.
    UnusableName(PathBuf),
    /// Der Server wird gerade beendet.
    Cancelled,
    /// Die Datenbank ließ sich nicht sichern oder die gesicherte nicht lesen.
    Database(StoreError),
    Files(FileStoreError),
    Io {
        path: PathBuf,
        error: io::Error,
    },
}

impl BackupError {
    /// `path` sagt, welche Datei oder welcher Ordner betroffen ist.
    pub(super) fn io(path: &Path, error: io::Error) -> Self {
        if error.get_ref().is_some_and(|inner| inner.is::<Cancelled>()) {
            return Self::Cancelled;
        }
        let path = path.to_owned();
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull(path),
            _ => Self::Io { path, error },
        }
    }
}

/// Bricht das Lesen oder Schreiben ab, wenn der Server beendet wird.
#[derive(Debug)]
pub(super) struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "abgebrochen")
    }
}

impl Error for Cancelled {}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FolderMissing(path) => {
                write!(f, "Den Ordner für Backups {} gibt es nicht", path.display())
            }
            Self::FolderInsideData(path) => write!(
                f,
                "Der Ordner für Backups {} liegt im Datenverzeichnis. Bitte einen anderen wählen",
                path.display()
            ),
            Self::DiskFull(path) => {
                write!(f, "Der Speicherplatz reicht nicht: {}", path.display())
            }
            Self::WrongKey => write!(f, "Der Schlüssel passt nicht zu diesem Backup"),
            Self::Damaged(detail) => write!(f, "Das Backup ist beschädigt: {detail}"),
            Self::UnusableName(path) => {
                write!(f, "Der Name {} lässt sich nicht sichern", path.display())
            }
            Self::Cancelled => write!(f, "Der Vorgang wurde abgebrochen"),
            Self::Database(_) => write!(f, "Die Datenbank lässt sich nicht sichern oder lesen"),
            Self::Files(_) => write!(f, "Die Dateiablage lässt sich nicht lesen"),
            Self::Io { path, .. } => write!(f, "Der Zugriff auf {} scheitert", path.display()),
        }
    }
}

impl Error for BackupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::Files(error) => Some(error),
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl From<StoreError> for BackupError {
    fn from(error: StoreError) -> Self {
        Self::Database(error)
    }
}

impl From<FileStoreError> for BackupError {
    fn from(error: FileStoreError) -> Self {
        Self::Files(error)
    }
}
