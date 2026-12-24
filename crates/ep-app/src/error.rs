use std::{error::Error, fmt, io};

use ep_core::{Denied, JoinError, LARGEST_BRIDGED_FILE, Permission, TimestampsExhausted};
use ep_discovery::JoinFailed;
use ep_store::{FileStoreError, StoreError};
use ep_sync::{
    client::{BadAddress, ShareError, StartError},
    lan_transfer::LoadError,
};

use crate::receive::Problem;

/// Warum die App nichts laden oder speichern konnte.
///
/// Der Text geht so an die Person vor dem Bildschirm.
#[derive(Debug)]
pub enum AppError {
    /// Der Ordner für die Daten ist nicht benutzbar.
    Folder(io::Error),
    Store(StoreError),
    /// Eine Datei ohne Server lässt sich nicht speichern oder lesen.
    LocalFile(FileStoreError),
    /// Der Inhalt ging mit dem Projekt in ein Konto und liegt nur noch dort.
    HandedOver,
    /// Das System liefert keinen Zufall für neue Kennungen.
    Random(getrandom::Error),
    Clock(TimestampsExhausted),
    /// Die Oberfläche hat etwas geschickt, das es nicht geben dürfte.
    InvalidRequest,
    /// Die Oberfläche rechnet mit einem anderen Konto als die App.
    OtherAccount,
    Address(BadAddress),
    /// Der Server ist nicht erreichbar.
    Http(reqwest::Error),
    /// Der Server meldet einen eigenen Fehler.
    ServerFailed,
    /// Unter der Adresse antwortet etwas anderes.
    NoPlanner,
    NotSignedIn,
    /// Den Anhang gibt es nicht mehr, oder die Person darf ihn nicht sehen.
    NoAttachment,
    /// Gerade geht alles über das Gerät einer anderen Person, und dafür ist die Datei zu
    /// groß.
    WaitsForInternet,
    /// Der Ordner für Downloads fehlt oder ist nicht beschreibbar.
    Download(io::Error),
    MissingPermission(Permission),
    Share(ShareError),
    /// Der Browser lässt sich nicht öffnen oder kann nicht hierher zurück.
    Browser(io::Error),
    /// Im Browser hat sich zu lange niemand angemeldet.
    BrowserTimeout,
    /// Der Server nimmt den Einmalcode aus dem Browser nicht an.
    BrowserLoginFailed,
    /// Der Server liefert ein Paket der App nicht vollständig.
    IncompletePackage,
    /// Dieser PC ist gerade der temporäre Server.
    RestartWhileHosting,
    /// Dieser PC teilt gerade Dateien.
    RestartWhileSharing,
    /// Diese Entscheidung über ein Gerät am temporären Server geht gerade nicht.
    Join(JoinError),
    /// Der temporäre Server gibt eine Datei nicht heraus.
    Lan(LoadError),
    /// Er ist für Dateien nicht zu erreichen.
    TempServer(JoinFailed),
    Receive(Problem),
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
            Self::LocalFile(FileStoreError::DiskFull(_)) => {
                f.write_str("Auf diesem Rechner ist zu wenig Platz für diese Datei.")
            }
            Self::LocalFile(FileStoreError::Io(error)) => {
                write!(
                    f,
                    "Der Ordner für deine Dateien lässt sich nicht benutzen: {error}"
                )
            }
            Self::LocalFile(error) => write!(f, "{error}."),
            Self::HandedOver => f.write_str(
                "Diese Datei liegt nicht mehr auf diesem Rechner, sondern in dem Konto, in das \
                 du das Projekt übernommen hast.",
            ),
            Self::Random(error) => write!(f, "Das System liefert keinen Zufall: {error}"),
            Self::Clock(error) => write!(f, "{error}."),
            Self::InvalidRequest => {
                f.write_str("Die Oberfläche hat etwas Ungültiges geschickt. Starte die App neu.")
            }
            Self::OtherAccount => {
                f.write_str("Hier ist inzwischen jemand anderes angemeldet. Starte die App neu.")
            }
            Self::Address(error) => write!(f, "{error}."),
            Self::Http(_) => {
                f.write_str("Der Server ist nicht erreichbar. Prüf die Adresse und dein Netz.")
            }
            Self::ServerFailed => {
                f.write_str("Der Server hat gerade ein Problem. Versuch es später noch einmal.")
            }
            Self::NoPlanner => {
                f.write_str("Unter dieser Adresse antwortet kein Server des Event Planners.")
            }
            Self::NotSignedIn => f.write_str("Bitte melde dich an."),
            Self::NoAttachment => {
                f.write_str("Die Datei gibt es nicht mehr, oder du darfst sie nicht sehen.")
            }
            Self::WaitsForInternet => write!(
                f,
                "Dateien über {} MB warten, bis dieses Gerät selbst Internet hat.",
                LARGEST_BRIDGED_FILE / 1_000_000
            ),
            Self::Download(error) => {
                write!(f, "Die Datei lässt sich nicht speichern: {error}")
            }
            Self::MissingPermission(permission) => {
                write!(f, "{}.", Denied::MissingPermission(*permission))
            }
            Self::Share(error) => write!(f, "{error}."),
            Self::Join(error) => write!(f, "{error}."),
            Self::Lan(error) => write!(f, "{error}."),
            Self::TempServer(error) => write!(f, "{error}."),
            Self::Receive(problem) => problem.fmt(f),
            Self::Browser(error) => {
                write!(f, "Die Anmeldung im Browser geht hier nicht: {error}")
            }
            Self::IncompletePackage => f.write_str(
                "Das Update ist nicht vollständig angekommen. Versuch es später noch einmal.",
            ),
            Self::RestartWhileSharing => f.write_str(
                "Du teilst gerade Dateien. Beende das zuerst, denn die App startet neu.",
            ),
            Self::RestartWhileHosting => f.write_str(
                "Dieser PC ist gerade der temporäre Server. Das Update geht erst danach.",
            ),
            Self::BrowserTimeout => {
                f.write_str("Im Browser hat sich niemand angemeldet. Bitte versuch es noch einmal.")
            }
            Self::BrowserLoginFailed => {
                f.write_str("Die Anmeldung hat nicht geklappt. Bitte versuch es noch einmal.")
            }
        }
    }
}

impl Error for AppError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Folder(error) | Self::Browser(error) | Self::Download(error) => Some(error),
            Self::Store(error) => Some(error),
            Self::LocalFile(error) => Some(error),
            Self::Random(error) => Some(error),
            Self::Clock(error) => Some(error),
            Self::Address(error) => Some(error),
            Self::Http(error) => Some(error),
            Self::Share(error) => Some(error),
            Self::Join(error) => Some(error),
            Self::Lan(error) => Some(error),
            Self::TempServer(error) => Some(error),
            Self::Receive(problem) => Some(problem),
            Self::InvalidRequest
            | Self::HandedOver
            | Self::OtherAccount
            | Self::ServerFailed
            | Self::NoPlanner
            | Self::NotSignedIn
            | Self::NoAttachment
            | Self::WaitsForInternet
            | Self::BrowserTimeout
            | Self::IncompletePackage
            | Self::RestartWhileHosting
            | Self::RestartWhileSharing
            | Self::BrowserLoginFailed
            | Self::MissingPermission(_) => None,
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

impl From<FileStoreError> for AppError {
    fn from(error: FileStoreError) -> Self {
        Self::LocalFile(error)
    }
}

impl From<BadAddress> for AppError {
    fn from(error: BadAddress) -> Self {
        Self::Address(error)
    }
}

impl From<ShareError> for AppError {
    fn from(error: ShareError) -> Self {
        Self::Share(error)
    }
}

impl From<StartError> for AppError {
    fn from(error: StartError) -> Self {
        match error {
            StartError::Address(error) => Self::Address(error),
            StartError::Store(error) => Self::Store(error),
        }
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

impl From<JoinError> for AppError {
    fn from(error: JoinError) -> Self {
        Self::Join(error)
    }
}

impl From<LoadError> for AppError {
    fn from(error: LoadError) -> Self {
        Self::Lan(error)
    }
}
