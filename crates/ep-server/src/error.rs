use axum::{
    Json,
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{Html, IntoResponse, Response},
};
use ep_core::{
    AccessDenied, AccountName, Denied, InvalidAccountName, InvalidRoleName, MustWait,
    RangeNotSatisfiable, RequestRejected, RoleChangeError, SetupAlreadyCompleted, SharingDenied,
};
use ep_store::{FileStoreError, NotChosen, ProjectAccessError, StoreError};
use ep_sync::{client::BadAddress, peer::PeerFault};
use serde_json::json;
use tracing::error;

use crate::{files::MAX_PART, main_servers::LinkError};

/// Warum eine Anfrage scheitert. Der Text geht an die Person vor dem Gerät.
#[derive(Debug)]
pub enum ApiError {
    /// Kein lesbares JSON mit genau den erwarteten Angaben.
    BadBody(StatusCode),
    /// Die Angaben hinter dem Fragezeichen der Adresse stimmen nicht.
    BadQuery,
    /// Die Anfrage kommt von einer fremden Website.
    ForeignSite,
    WrongSetupCode,
    SetupCompleted(SetupAlreadyCompleted),
    InvalidName(InvalidAccountName),
    /// Der Name einer Rolle in einem Projekt.
    RoleName(InvalidRoleName),
    /// Am Zugriff auf ein Projekt ändert sich nichts.
    ProjectAccess(ProjectAccessError),
    PasswordLength,
    AppPasswordLabel,
    UnknownAppPassword,
    NameTaken,
    /// Nur für Angemeldete, denn die sehen die Namen aller Konten ohnehin.
    UnknownAccount,
    /// Nicht vorhanden oder nicht freigegeben. Beides antwortet gleich.
    UnknownFile,
    /// Diesen Link zu einer Datei gibt es nicht oder nicht mehr.
    UnknownLink,
    LinkPasswordLength,
    /// Der Link wäre schon beim Anlegen abgelaufen.
    LinkExpiry,
    /// Einen Ordner kann man nicht herunterladen.
    IsFolder,
    /// Die Datei gibt es, aber ihr Inhalt fehlt auf dem Server, zum Beispiel
    /// nach dem Einspielen eines Backups.
    ContentLost,
    RangeNotSatisfiable,
    PartTooLarge,
    /// Etwas passt beim Hochladen nicht, oder die Dateiablage streikt.
    File(FileStoreError),
    /// Passwort neu setzen und Sperren gehen nur bei lokalen Konten.
    NotLocalAccount,
    /// Nur nach dem richtigen Passwort.
    AccountBlocked,
    /// Sagt absichtlich nicht, ob es den Namen gibt.
    WrongLogin,
    WrongCurrentPassword,
    MustWait(MustWait),
    NotSignedIn,
    /// Zuerst ist das temporäre Passwort zu ersetzen.
    NewPasswordNeeded,
    /// Das neue Passwort ist dasselbe wie das temporäre.
    SamePassword,
    Denied(Denied),
    Busy,
    /// Diese Adresse spricht nur WebSocket.
    NeedsWebSocket,
    /// Das Konto meldet sich über den OIDC-Anbieter an.
    NoLocalPassword,
    /// Es ist kein OIDC-Anbieter eingestellt.
    OidcNotConfigured,
    /// Zu der Adresse, unter der der Browser den Server aufruft, ist keine
    /// Rücksprungadresse eingestellt.
    OidcUnknownAddress,
    /// Anmeldung nicht in diesem Browser begonnen oder zu lange her.
    OidcAttemptMissing,
    /// Der Code, mit dem die Website ihre Anmeldung zum anderen Hauptserver
    /// mitnimmt, ist verbraucht oder abgelaufen.
    HandoverMissing,
    OidcUnavailable,
    /// Abgebrochen oder abgelehnt. Der Grund steht nur im Protokoll.
    OidcFailed,
    /// Dem Konto fehlt beim Anbieter die Rolle für den Zugang.
    OidcRoleMissing,
    /// Dasselbe bei einer Probeanmeldung, für den lokalen Admin.
    OidcTrialRefused {
        name: AccountName,
        access_role: Option<String>,
    },
    /// Der Anbieter kennt den Client nicht oder das Secret ist falsch.
    OidcClientRejected,
    /// Eine Angabe in den Einstellungen des Anbieters ist unbrauchbar.
    InvalidOidcSetting(&'static str),
    /// Der erste Schritt des Tests ist gescheitert, mit dem Grund.
    OidcProviderUnusable(&'static str),
    /// Es gibt keine gespeicherten Einstellungen, die noch nicht gelten.
    OidcNoDraft,
    /// Vor dem Aktivieren muss eine Probeanmeldung klappen.
    OidcNotTested,
    /// Die Probeanmeldung gehört nicht zu den aktuellen Einstellungen.
    OidcTrialOutdated,
    /// Server 2 springt ein, und das hier darf nur Server 1.
    NeedsFirstServer,
    /// Server 2 leitet weiter, aber Server 1 antwortet gerade nicht.
    FirstServerGone,
    /// Die Rollen der Hauptserver ändern sich gerade.
    ServerChanging,
    /// Ein Admin hat diesen Server getrennt. Mit der Adresse von Server 1.
    NoMainServer(String),
    /// Die Rollen lassen sich so nicht ändern.
    Role(RoleChangeError),
    /// Eine Angabe zu Google Drive ist unbrauchbar.
    InvalidDriveSetting(&'static str),
    /// Vorher fehlt noch ein anderer Schritt.
    DriveNotReady(&'static str),
    /// Das Verbinden mit Google hat nicht geklappt, mit dem Grund.
    DriveNotConnected(String),
    BadAddress(BadAddress),
    /// Die Adresse für das lokale Netz geht so nicht, mit dem Grund.
    InvalidLocalAddress(&'static str),
    /// Das Gerät hat nicht bewiesen, dass ihm sein Schlüssel gehört, oder dieser
    /// gehört schon zu einem anderen Konto.
    WrongDeviceKey,
    /// Das darf nur der PC, der als temporärer Server festgelegt ist.
    NotTempServer,
    /// Der PC oder die Projekte für den temporären Server passen nicht.
    TempServerNotChosen(NotChosen),
    /// Der zweite Hauptserver lässt sich nicht verbinden.
    NotConnected(LinkError),
    /// Mit der Anfrage eines neuen Servers geht es nicht weiter.
    SecondRequest(RequestRejected),
    /// Bei einem Server ohne Admin kann niemand eine Anfrage bestätigen.
    NoAdminYet,
    /// Der neue Server soll sich mit sich selbst verbinden.
    OwnAddress,
    /// Der erste Server nimmt die Anfrage dieses neuen nicht an, mit dem Grund.
    FirstServerRefused(String),
    /// Die Adresse gehört zu keinem Push-Dienst, den der Server zulässt.
    UnknownPushService,
    /// Ein Admin hat Benachrichtigungen über den Push-Dienst abgeschaltet.
    PushNotAllowed,
    /// Für diese Anmeldung ist kein Gerät beim Push-Dienst eingetragen.
    PushNotTurnedOn,
    /// Der letzte Test ist erst ein paar Sekunden her.
    PushTestTooSoon,
    /// Die Ursache steht nur im Protokoll.
    Internal,
}

impl ApiError {
    pub fn internal(cause: &(dyn std::error::Error + 'static)) -> Self {
        error!(error = cause, "Eine Anfrage ist fehlgeschlagen");
        Self::Internal
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::BadBody(status) => *status,
            Self::InvalidName(_)
            | Self::RoleName(_)
            | Self::PasswordLength
            | Self::SamePassword
            | Self::AppPasswordLabel
            | Self::LinkPasswordLength
            | Self::LinkExpiry
            | Self::InvalidOidcSetting(_)
            | Self::InvalidLocalAddress(_)
            | Self::InvalidDriveSetting(_)
            | Self::UnknownPushService
            | Self::DriveNotConnected(_)
            | Self::OwnAddress
            | Self::OidcProviderUnusable(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::BadQuery
            | Self::OidcAttemptMissing
            | Self::HandoverMissing
            | Self::OidcUnknownAddress => StatusCode::BAD_REQUEST,
            Self::OidcNotConfigured => StatusCode::NOT_FOUND,
            Self::WrongLogin | Self::NotSignedIn | Self::OidcFailed | Self::OidcClientRejected => {
                StatusCode::UNAUTHORIZED
            }
            Self::ForeignSite
            | Self::WrongSetupCode
            | Self::WrongCurrentPassword
            | Self::AccountBlocked
            | Self::NewPasswordNeeded
            | Self::WrongDeviceKey
            | Self::NotTempServer
            | Self::OidcRoleMissing
            | Self::OidcTrialRefused { .. }
            | Self::Denied(_) => StatusCode::FORBIDDEN,
            Self::UnknownAccount
            | Self::UnknownFile
            | Self::UnknownLink
            | Self::NotLocalAccount
            | Self::UnknownAppPassword => StatusCode::NOT_FOUND,
            Self::ProjectAccess(error) => match error {
                ProjectAccessError::Denied(_) => StatusCode::FORBIDDEN,
                ProjectAccessError::UnknownProject
                | ProjectAccessError::UnknownAccount
                | ProjectAccessError::UnknownRole => StatusCode::NOT_FOUND,
                ProjectAccessError::RoleNameTaken | ProjectAccessError::RoleInUse(_) => {
                    StatusCode::CONFLICT
                }
            },
            Self::SetupCompleted(_)
            | Self::NameTaken
            | Self::NoAdminYet
            | Self::NoLocalPassword
            | Self::DriveNotReady(_)
            | Self::PushNotAllowed
            | Self::PushNotTurnedOn
            | Self::OidcNoDraft
            | Self::OidcNotTested
            | Self::OidcTrialOutdated => StatusCode::CONFLICT,
            Self::IsFolder => StatusCode::UNPROCESSABLE_ENTITY,
            Self::RangeNotSatisfiable => StatusCode::RANGE_NOT_SATISFIABLE,
            Self::PartTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::File(error) => match error {
                FileStoreError::FileTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
                FileStoreError::LimitReached { .. } | FileStoreError::DiskFull(_) => {
                    StatusCode::INSUFFICIENT_STORAGE
                }
                FileStoreError::UploadBusy
                | FileStoreError::WrongOffset { .. }
                | FileStoreError::Incomplete { .. } => StatusCode::CONFLICT,
                FileStoreError::TooMuchData { .. }
                | FileStoreError::DamagedPart
                | FileStoreError::DamagedFile => StatusCode::UNPROCESSABLE_ENTITY,
                FileStoreError::AlreadyOpen | FileStoreError::Io(_) => {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            },
            Self::MustWait(_) | Self::PushTestTooSoon => StatusCode::TOO_MANY_REQUESTS,
            Self::NeedsWebSocket => StatusCode::UPGRADE_REQUIRED,
            Self::Busy
            | Self::OidcUnavailable
            | Self::NeedsFirstServer
            | Self::FirstServerGone
            | Self::ServerChanging
            | Self::ContentLost => StatusCode::SERVICE_UNAVAILABLE,
            Self::NoMainServer(_) => StatusCode::GONE,
            Self::Role(RoleChangeError::NotAdmin) => StatusCode::FORBIDDEN,
            Self::Role(_) => StatusCode::CONFLICT,
            Self::BadAddress(_) | Self::TempServerNotChosen(NotChosen::NoProjects) => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::TempServerNotChosen(_) => StatusCode::NOT_FOUND,
            Self::NotConnected(error) => match error {
                LinkError::Role(_) | LinkError::Fault(PeerFault::AlreadySetUp) => {
                    StatusCode::CONFLICT
                }
                LinkError::Fault(PeerFault::WrongCode) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_GATEWAY,
            },
            Self::SecondRequest(reason) => match reason {
                RequestRejected::TooMany => StatusCode::TOO_MANY_REQUESTS,
                RequestRejected::Gone => StatusCode::NOT_FOUND,
                RequestRejected::WrongNumber => StatusCode::FORBIDDEN,
            },
            Self::FirstServerRefused(_) => StatusCode::BAD_GATEWAY,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Ohne Punkt am Ende.
    pub fn message(&self) -> String {
        let text = match self {
            Self::BadBody(_) => "Die Anfrage ist kein JSON mit genau den erwarteten Angaben",
            Self::BadQuery => "Die Angaben in der Adresse stimmen nicht",
            Self::ForeignSite => "Anfragen von anderen Websites sind nicht erlaubt",
            Self::WrongSetupCode => {
                "Der Einmalcode stimmt nicht. Er steht im Protokoll des Servers"
            }
            Self::SetupCompleted(error) => return error.to_string(),
            Self::InvalidName(error) => return error.to_string(),
            Self::RoleName(error) => return error.to_string(),
            Self::ProjectAccess(error) => return error.to_string(),
            Self::PasswordLength => "Das Passwort muss 12 bis 256 Zeichen lang sein",
            Self::AppPasswordLabel => {
                "Bitte gib an, wofür das App-Passwort ist, mit höchstens 64 Zeichen"
            }
            Self::UnknownPushService => {
                "Der Dienst dieses Browsers für Benachrichtigungen wird nicht unterstützt"
            }
            Self::PushNotAllowed => {
                "Benachrichtigungen bei geschlossener Website sind auf diesem Server abgeschaltet"
            }
            Self::PushNotTurnedOn => {
                "Benachrichtigungen bei geschlossener Website sind auf diesem Gerät nicht eingeschaltet"
            }
            Self::PushTestTooSoon => {
                "Der letzte Test ist gerade erst gelaufen. Bitte warte ein paar Sekunden"
            }
            Self::UnknownAppPassword => "Dieses App-Passwort gibt es nicht",
            Self::NameTaken => "Diesen Namen gibt es schon",
            Self::UnknownAccount => "Dieses Konto gibt es nicht",
            Self::UnknownFile => return AccessDenied::NotShared.to_string(),
            Self::UnknownLink => "Diesen Link gibt es nicht mehr",
            Self::LinkPasswordLength => {
                "Das Passwort für den Link muss 8 bis 256 Zeichen lang sein"
            }
            Self::LinkExpiry => "Der Link muss in der Zukunft ablaufen",
            Self::IsFolder => "Ein Ordner lässt sich nicht herunterladen, nur die Dateien darin",
            Self::ContentLost => {
                "Der Inhalt dieser Datei fehlt gerade auf dem Server. Bitte gib einem Admin Bescheid"
            }
            Self::RangeNotSatisfiable => return RangeNotSatisfiable.to_string(),
            Self::PartTooLarge => return format!("Ein Teil darf höchstens {MAX_PART} Bytes haben"),
            Self::File(error) => match error {
                FileStoreError::FileTooLarge { limit, .. } => {
                    return format!(
                        "Die Datei ist zu groß. Erlaubt sind höchstens {}",
                        readable_size(*limit)
                    );
                }
                FileStoreError::LimitReached { .. } | FileStoreError::DiskFull(_) => {
                    "Auf dem Server ist kein Platz mehr für diese Datei. \
                     Bitte gib einem Admin Bescheid"
                }
                FileStoreError::AlreadyOpen | FileStoreError::Io(_) => {
                    "Auf dem Server ist ein Fehler aufgetreten"
                }
                error => return error.to_string(),
            },
            Self::NotLocalAccount => "Dieses lokale Konto gibt es nicht",
            Self::AccountBlocked => "Dieses Konto ist gesperrt. Bitte wende dich an einen Admin",
            Self::WrongLogin => "Name oder Passwort ist falsch",
            Self::WrongCurrentPassword => "Das bisherige Passwort ist falsch",
            Self::MustWait(error) => return error.to_string(),
            Self::NewPasswordNeeded => "Bitte setz zuerst ein eigenes Passwort",
            Self::SamePassword => "Bitte nimm ein anderes Passwort als das temporäre",
            Self::NotSignedIn => "Bitte melde dich an",
            Self::Denied(error) => return error.to_string(),
            Self::Busy => "Der Server ist gerade ausgelastet. Bitte versuch es gleich noch einmal",
            Self::NeedsWebSocket => "Diese Adresse ist nur für den Abgleich der Apps",
            Self::NoLocalPassword => {
                "Dieses Konto hat hier kein Passwort. Ändere es dort, wo du dich anmeldest"
            }
            Self::OidcNotConfigured => "Hier gibt es nur die Anmeldung mit Name und Passwort",
            Self::OidcUnknownAddress => {
                "Unter dieser Adresse ist die Anmeldung nicht eingerichtet. \
                 Bitte gib dem Admin Bescheid"
            }
            Self::OidcAttemptMissing => {
                "Die Anmeldung hat zu lange gedauert. Bitte melde dich noch einmal an"
            }
            Self::HandoverMissing => "Der Code ist abgelaufen oder schon benutzt",
            Self::OidcUnavailable => {
                "Der Anmeldedienst ist gerade nicht erreichbar. \
                 Mit Name und Passwort eines lokalen Kontos geht die Anmeldung weiterhin"
            }
            Self::OidcFailed => "Die Anmeldung hat nicht geklappt. Bitte versuch es noch einmal",
            Self::OidcRoleMissing => {
                "Dein Konto ist für den Event Planner nicht freigeschaltet. Bitte den Admin, \
                 dir in Keycloak die Zugangsrolle zu geben, und melde dich dann neu an"
            }
            Self::OidcTrialRefused { name, access_role } => {
                let role = access_role.as_deref().unwrap_or_default();
                return format!(
                    "Mit diesen Einstellungen dürfte sich {} nicht anmelden. Im Token steht \
                     weder die Zugangsrolle „{role}“ noch die Adminrolle. Bitte prüf in \
                     Keycloak, ob das Konto die Rolle hat und ob der Mapper „User Realm Role“ \
                     sie ins ID-Token schreibt. Für ein anderes Konto melde dich zuerst in \
                     Keycloak ab",
                    name.as_str()
                );
            }
            Self::OidcClientRejected => {
                "Der Anmeldedienst lehnt diesen Server ab. Wahrscheinlich stimmt in den \
                 Einstellungen das Client-Secret nicht. Bitte gib dem lokalen Admin Bescheid"
            }
            Self::InvalidOidcSetting(reason)
            | Self::InvalidLocalAddress(reason)
            | Self::OidcProviderUnusable(reason)
            | Self::InvalidDriveSetting(reason)
            | Self::DriveNotReady(reason) => reason,
            Self::DriveNotConnected(reason) => return reason.clone(),
            Self::OidcNoDraft => "Es gibt keine neuen Einstellungen. Bitte speichere sie zuerst",
            Self::OidcNotTested => {
                "Die neuen Einstellungen sind noch nicht getestet. \
                 Bitte mach zuerst die Probeanmeldung"
            }
            Self::OidcTrialOutdated => {
                "Diese Probeanmeldung gilt nicht mehr. Bitte starte sie noch einmal"
            }
            Self::NeedsFirstServer => {
                "Server 1 ist gerade nicht erreichbar, und so lange geht das nicht. \
                 Anmelden, Arbeiten und Sperren gehen weiter"
            }
            Self::FirstServerGone => {
                "Server 1 ist gerade nicht erreichbar. Bitte versuch es gleich noch einmal, \
                 Server 2 springt nach wenigen Sekunden ein"
            }
            Self::ServerChanging => {
                "Die Hauptserver wechseln sich gerade ab. Bitte versuch es gleich noch einmal"
            }
            Self::NoMainServer(first) => {
                return format!(
                    "Dieser Server ist kein Hauptserver mehr. Bitte öffne stattdessen {first}"
                );
            }
            Self::Role(error) => return error.to_string(),
            Self::BadAddress(error) => return error.to_string(),
            Self::WrongDeviceKey => "Dieses Gerät konnte sich nicht ausweisen",
            Self::NotTempServer => "Dieser PC ist nicht als temporärer Server festgelegt",
            Self::TempServerNotChosen(error) => return error.to_string(),
            Self::NotConnected(error) => return error.to_string(),
            Self::SecondRequest(reason) => return reason.to_string(),
            Self::NoAdminYet => {
                "Der erste Server ist selbst noch nicht eingerichtet. Mach das zuerst"
            }
            Self::OwnAddress => {
                "Das ist die Adresse des neuen Servers selbst. Gebraucht wird die des ersten"
            }
            Self::FirstServerRefused(reason) => return reason.clone(),
            Self::Internal => "Auf dem Server ist ein Fehler aufgetreten",
        };
        text.to_owned()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(json!({ "error": self.message() }));
        let mut response = (self.status(), body).into_response();
        if let Self::MustWait(wait) = self {
            let seconds = HeaderValue::from(wait.as_whole_seconds());
            response.headers_mut().insert(RETRY_AFTER, seconds);
        }
        response
    }
}

/// Fehler auf einer Seite, die der Browser direkt öffnet. Dort steht statt JSON ein
/// lesbarer Text.
pub struct PageError(ApiError);

impl<T: Into<ApiError>> From<T> for PageError {
    fn from(error: T) -> Self {
        Self(error.into())
    }
}

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        let page = format!(
            "<!doctype html>\n<html lang=\"de\">\n<meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width\">\n\
             <title>Anmeldung</title>\n<p>{}.</p>\n<p><a href=\"/\">Zur Startseite</a></p>\n",
            escape_html(&self.0.message())
        );
        (self.0.status(), Html(page)).into_response()
    }
}

/// Zum Beispiel „10 GB“. Abgerundet, damit niemand eine zu große Datei versucht.
fn readable_size(bytes: u64) -> String {
    let (unit, name) = match bytes {
        1_000_000_000.. => (1_000_000_000, "GB"),
        1_000_000.. => (1_000_000, "MB"),
        1000.. => (1000, "kB"),
        _ => (1, "Bytes"),
    };
    format!("{} {name}", bytes / unit)
}

impl From<FileStoreError> for ApiError {
    fn from(error: FileStoreError) -> Self {
        // Hier müssen Admins etwas tun, deshalb gehört es ins Protokoll.
        if matches!(
            error,
            FileStoreError::LimitReached { .. }
                | FileStoreError::DiskFull(_)
                | FileStoreError::AlreadyOpen
                | FileStoreError::Io(_)
        ) {
            error!(error = &error as &dyn std::error::Error, "Dateiablage");
        }
        Self::File(error)
    }
}

/// Manche Texte kommen vom Anbieter, etwa Namen. Sie dürfen auf einer Seite nichts
/// auslösen.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        if matches!(error, StoreError::RolesChanged) {
            return Self::ServerChanging;
        }
        Self::internal(&error)
    }
}

impl From<LinkError> for ApiError {
    fn from(error: LinkError) -> Self {
        match error {
            LinkError::Store(error) => error.into(),
            error => Self::NotConnected(error),
        }
    }
}

impl From<RoleChangeError> for ApiError {
    fn from(error: RoleChangeError) -> Self {
        Self::Role(error)
    }
}

impl From<RequestRejected> for ApiError {
    fn from(reason: RequestRejected) -> Self {
        Self::SecondRequest(reason)
    }
}

impl From<BadAddress> for ApiError {
    fn from(error: BadAddress) -> Self {
        Self::BadAddress(error)
    }
}

impl From<SetupAlreadyCompleted> for ApiError {
    fn from(error: SetupAlreadyCompleted) -> Self {
        Self::SetupCompleted(error)
    }
}

impl From<InvalidAccountName> for ApiError {
    fn from(error: InvalidAccountName) -> Self {
        Self::InvalidName(error)
    }
}

impl From<MustWait> for ApiError {
    fn from(error: MustWait) -> Self {
        Self::MustWait(error)
    }
}

impl From<SharingDenied> for ApiError {
    fn from(error: SharingDenied) -> Self {
        match error {
            SharingDenied::NotVisible(_) => Self::UnknownFile,
            SharingDenied::Denied(denied) => Self::Denied(denied),
        }
    }
}

impl From<ProjectAccessError> for ApiError {
    fn from(error: ProjectAccessError) -> Self {
        match error {
            ProjectAccessError::Denied(denied) => Self::Denied(denied),
            error => Self::ProjectAccess(error),
        }
    }
}

impl From<Denied> for ApiError {
    fn from(error: Denied) -> Self {
        Self::Denied(error)
    }
}

/// Der Fehler mit allen Ursachen in einer Zeile.
pub fn with_causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}
