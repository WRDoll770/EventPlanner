use std::{error::Error, fmt, io};

/// Eine Datei konnte nicht gespeichert, gelesen oder entfernt werden.
#[derive(Debug)]
pub enum FileStoreError {
    /// Ein anderes Programm benutzt diese Ablage gerade.
    AlreadyOpen,
    /// Die Datei ist größer, als eine einzelne Datei sein darf.
    FileTooLarge { size: u64, limit: u64 },
    /// Die Datei passt nicht mehr in die eingestellte Größe der Ablage.
    LimitReached { size: u64, available: u64 },
    /// Das Laufwerk selbst ist voll.
    DiskFull(io::Error),
    /// Dieselbe Übertragung läuft gerade schon.
    UploadBusy,
    /// Der Teil schließt nicht an das an, was schon da ist.
    WrongOffset { expected: u64 },
    /// Der Teil geht über die angekündigte Größe hinaus.
    TooMuchData { size: u64 },
    /// Der Teil kam verändert an und wurde nicht gespeichert.
    DamagedPart,
    /// Es fehlen noch Teile. Die Übertragung lässt sich fortsetzen.
    Incomplete { received: u64, size: u64 },
    /// Der ganze Inhalt passt nicht zur angekündigten Prüfsumme. Er wurde
    /// verworfen und muss neu übertragen werden.
    DamagedFile,
    /// Anderer Fehler beim Zugriff auf das Laufwerk.
    Io(io::Error),
}

impl fmt::Display for FileStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyOpen => {
                write!(f, "Ein anderes Programm benutzt die Dateiablage gerade")
            }
            Self::FileTooLarge { size, limit } => write!(
                f,
                "Die Datei ist zu groß: {size} Bytes, erlaubt sind {limit} Bytes"
            ),
            Self::LimitReached { size, available } => write!(
                f,
                "Die Dateiablage ist voll: Die Datei braucht {size} Bytes, frei sind {available} Bytes"
            ),
            Self::DiskFull(_) => write!(f, "Das Laufwerk ist voll"),
            Self::UploadBusy => write!(f, "Diese Datei wird gerade schon übertragen"),
            Self::WrongOffset { expected } => write!(
                f,
                "Der Teil passt nicht an diese Stelle, weiter geht es bei Byte {expected}"
            ),
            Self::TooMuchData { size } => write!(
                f,
                "Es kamen mehr Daten an als die angekündigten {size} Bytes"
            ),
            Self::DamagedPart => {
                write!(
                    f,
                    "Ein Teil der Datei kam beschädigt an. Bitte noch einmal senden"
                )
            }
            Self::Incomplete { received, size } => write!(
                f,
                "Die Datei ist noch nicht vollständig: {received} von {size} Bytes"
            ),
            Self::DamagedFile => write!(
                f,
                "Die Datei kam beschädigt an. Bitte noch einmal von vorn übertragen"
            ),
            Self::Io(_) => write!(f, "Der Zugriff auf die Dateiablage ist fehlgeschlagen"),
        }
    }
}

impl Error for FileStoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::DiskFull(error) | Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for FileStoreError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull(error),
            _ => Self::Io(error),
        }
    }
}
