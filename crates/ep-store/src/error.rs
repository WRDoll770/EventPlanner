use std::{error::Error, fmt};

/// Speichern oder Laden ist fehlgeschlagen.
#[derive(Debug)]
pub enum StoreError {
    /// Eine neuere Version der App hat die Datenbank schon umgebaut.
    NewerSchema { found: i64, supported: i64 },
    /// Eine gespeicherte Änderung ist nicht lesbar. `number` ist ihre Zeile.
    Damaged { number: i64, column: &'static str },
    /// Ein gespeichertes Konto ist nicht lesbar.
    DamagedAccount { column: &'static str },
    /// Die Datei der Datenbank ist in sich nicht stimmig.
    Corrupt { detail: String },
    /// Fehler von SQLite, zum Beispiel weil der Speicher voll ist.
    Database(sqlx::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NewerSchema { found, supported } => write!(
                f,
                "Die Datenbank hat Version {found}, diese App kennt nur Version {supported}. \
                 Bitte die App aktualisieren"
            ),
            Self::Damaged { number, column } => write!(
                f,
                "Die gespeicherte Änderung {number} ist beschädigt (Spalte {column})"
            ),
            Self::DamagedAccount { column } => {
                write!(
                    f,
                    "Ein gespeichertes Konto ist beschädigt (Spalte {column})"
                )
            }
            Self::Corrupt { detail } => write!(f, "Die Datenbank ist beschädigt: {detail}"),
            Self::Database(_) => write!(f, "Die Datenbank meldet einen Fehler"),
        }
    }
}

impl Error for StoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            Self::NewerSchema { .. }
            | Self::Damaged { .. }
            | Self::DamagedAccount { .. }
            | Self::Corrupt { .. } => None,
        }
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}
