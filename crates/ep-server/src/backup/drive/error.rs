use std::{error::Error, fmt};

use crate::backup::BackupError;

/// Warum ein Backup nicht in Google Drive ankommt. Der Text geht an Admins.
#[derive(Debug)]
pub enum DriveError {
    /// Keine Antwort, zum Beispiel weil eine Firewall Google sperrt.
    Unreachable(reqwest::Error),
    /// Google hat gerade selbst ein Problem oder bremst.
    Unavailable(u16),
    /// Client-ID oder Secret stimmen nicht.
    ClientRejected,
    /// Der Zugriff wurde widerrufen oder ist abgelaufen.
    Revoked,
    /// Beim Verbinden fehlte das Häkchen für Google Drive.
    NotGranted,
    /// Die „Google Drive API“ ist im Projekt nicht eingeschaltet.
    ApiDisabled,
    Full,
    /// Es gibt die Datei oder die begonnene Übertragung nicht mehr.
    NotFound,
    /// Das Zugriffstoken gilt nicht mehr, ein neues hilft.
    TokenExpired,
    /// In Drive ist etwas anderes angekommen als gesendet.
    Damaged,
    /// Eine Antwort, die der Server nicht versteht.
    Unexpected(String),
    /// Jemand hat inzwischen getrennt oder angehalten.
    Stopped,
    NoBackup,
    /// Zum Einspielen aus Google Drive fehlt die Verbindung.
    NotConnected,
    /// So heißt keines der Backups in Google Drive.
    UnknownBackup,
    Backup(BackupError),
}

impl DriveError {
    /// Lohnt es sich, dieselbe Übertragung gleich fortzusetzen?
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            Self::Unreachable(_) | Self::Unavailable(_) | Self::TokenExpired
        )
    }
}

impl fmt::Display for DriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable(_) => {
                "Google ist vom Server aus nicht erreichbar. Er braucht Zugriff auf \
                 oauth2.googleapis.com und www.googleapis.com"
            }
            Self::Unavailable(status) => {
                return write!(f, "Google Drive hat gerade eine Störung (Antwort {status})");
            }
            Self::ClientRejected => {
                "Google kennt diesen Zugang nicht. Bitte prüf Client-ID und Client-Secret"
            }
            Self::Revoked => {
                "Google erlaubt den Zugriff nicht mehr. Bitte verbinde neu. Passiert das nach \
                 sieben Tagen wieder, steht die App in der Google Cloud noch auf „Test“ statt \
                 „In Produktion“"
            }
            Self::NotGranted => {
                "Der Zugriff auf Google Drive fehlt. Bitte verbinde neu und setz auf der Seite von \
                 Google das Häkchen dafür"
            }
            Self::ApiDisabled => {
                "Die „Google Drive API“ ist nicht eingeschaltet. Bitte schalte sie in der Google \
                 Cloud im selben Projekt ein und warte ein paar Minuten"
            }
            Self::Full => {
                "Der Speicherplatz bei Google reicht nicht. Mach dort Platz oder lass weniger \
                 Backups in Drive"
            }
            Self::NotFound => "Google Drive findet die Datei nicht mehr",
            Self::TokenExpired => "Google Drive lehnt die Anmeldung des Servers ab",
            Self::Damaged => "Das Backup ist beschädigt in Google Drive angekommen",
            Self::Unexpected(answer) => {
                return write!(f, "Google Drive antwortet unerwartet: {answer}");
            }
            Self::Stopped => "Das Hochladen wurde angehalten",
            Self::NoBackup => "Auf dem Server gibt es noch kein Backup",
            Self::NotConnected => {
                "Dieser Server ist nicht mit Google Drive verbunden. Bitte verbinde ihn zuerst auf \
                 der Website unter „Backups“"
            }
            Self::UnknownBackup => {
                "In Google Drive liegt kein Backup mit diesem Namen. Alle zeigt „ep-server restore“"
            }
            Self::Backup(_) => "Das Backup auf dem Server lässt sich nicht lesen",
        })
    }
}

impl Error for DriveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Unreachable(error) => Some(error),
            Self::Backup(error) => Some(error),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for DriveError {
    fn from(error: reqwest::Error) -> Self {
        // Die Adresse kann das Geheimnis einer begonnenen Übertragung enthalten.
        Self::Unreachable(error.without_url())
    }
}

impl From<BackupError> for DriveError {
    fn from(error: BackupError) -> Self {
        Self::Backup(error)
    }
}
