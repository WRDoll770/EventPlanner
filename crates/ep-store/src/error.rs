use std::{error::Error, fmt};

/// Speichern oder Laden ist fehlgeschlagen.
#[derive(Debug)]
pub enum StoreError {
    /// Eine neuere Version der App hat die Datenbank schon umgebaut.
    NewerSchema { found: i64, supported: i64 },
    /// Eine gespeicherte Zeile ist nicht lesbar.
    Damaged {
        table: &'static str,
        number: i64,
        column: &'static str,
    },
    /// Ein gespeichertes Konto ist nicht lesbar.
    DamagedAccount { column: &'static str },
    /// Die Datei der Datenbank ist in sich nicht stimmig.
    Corrupt { detail: String },
    /// Ein gespeicherter Schlüssel ist nicht lesbar.
    DamagedKey { column: &'static str },
    /// Der Hauptserver hat denselben Platz an zwei verschiedene Einträge vergeben.
    PlaceTaken { number: u64 },
    /// Die Daten von Server 1 passen nicht zum Aufbau dieser Datenbank.
    UnusableCopy,
    /// Inzwischen gilt eine andere Serverliste. Gespeichert ist nichts.
    RolesChanged,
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
            Self::Damaged {
                table,
                number,
                column,
            } => write!(
                f,
                "Ein gespeicherter Eintrag ist beschädigt \
                 (Tabelle {table}, Zeile {number}, Spalte {column})"
            ),
            Self::DamagedAccount { column } => {
                write!(
                    f,
                    "Ein gespeichertes Konto ist beschädigt (Spalte {column})"
                )
            }
            Self::Corrupt { detail } => write!(f, "Die Datenbank ist beschädigt: {detail}"),
            Self::DamagedKey { column } => {
                write!(
                    f,
                    "Ein gespeicherter Schlüssel ist beschädigt (Spalte {column})"
                )
            }
            Self::PlaceTaken { number } => write!(
                f,
                "Unter der Nummer {number} ist schon eine andere Bestätigung gespeichert"
            ),
            Self::UnusableCopy => {
                write!(f, "Die Daten von Server 1 passen nicht zu dieser Datenbank")
            }
            Self::RolesChanged => {
                write!(f, "Die Rollen der Hauptserver haben sich gerade geändert")
            }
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
            | Self::Corrupt { .. }
            | Self::DamagedKey { .. }
            | Self::PlaceTaken { .. }
            | Self::UnusableCopy
            | Self::RolesChanged => None,
        }
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}
