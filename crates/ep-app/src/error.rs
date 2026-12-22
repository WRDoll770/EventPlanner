use std::{error::Error, fmt, io};

use ep_core::TimestampsExhausted;
use ep_store::StoreError;

/// Warum die App nichts laden oder speichern konnte.
///
/// Der Text geht so an die Person vor dem Bildschirm.
#[derive(Debug)]
pub enum AppError {
    /// Der Ordner für die Daten ist nicht benutzbar.
    Folder(io::Error),
    Store(StoreError),
    /// Das System liefert keinen Zufall für neue Kennungen.
    Random(getrandom::Error),
    Clock(TimestampsExhausted),
    /// Die Oberfläche hat etwas geschickt, das es nicht geben dürfte.
    InvalidRequest,
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder(error) => write!(
                f,
                "Der Ordner für deine Daten lässt sich nicht benutzen: {error}"
            ),
            Self::Store(StoreError::Database(error)) => {
                write!(f, "Die Datenbank meldet einen Fehler: {error}")
            }
            Self::Store(error) => write!(f, "{error}."),
            Self::Random(error) => write!(f, "Das System liefert keinen Zufall: {error}"),
            Self::Clock(error) => write!(f, "{error}."),
            Self::InvalidRequest => {
                f.write_str("Die Oberfläche hat etwas Ungültiges geschickt. Starte die App neu.")
            }
        }
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Folder(error) => Some(error),
            Self::Store(error) => Some(error),
            Self::Random(error) => Some(error),
            Self::Clock(error) => Some(error),
            Self::InvalidRequest => None,
        }
    }
}

impl From<io::Error> for AppError {
    fn from(error: io::Error) -> Self {
        Self::Folder(error)
    }
}

impl From<StoreError> for AppError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<getrandom::Error> for AppError {
    fn from(error: getrandom::Error) -> Self {
        Self::Random(error)
    }
}

impl From<TimestampsExhausted> for AppError {
    fn from(error: TimestampsExhausted) -> Self {
        Self::Clock(error)
    }
}
