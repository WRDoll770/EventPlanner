use axum::{
    Json,
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
};
use ep_core::{Denied, InvalidAccountName, MustWait, SetupAlreadyCompleted};
use ep_store::StoreError;
use ep_sync::{client::BadAddress, peer::PeerFault};
use serde_json::json;
use tracing::error;

use crate::main_servers::LinkError;

/// Warum eine Anfrage scheitert. Der Text geht an die Person vor dem Gerät.
#[derive(Debug)]
pub enum ApiError {
    /// Kein lesbares JSON mit genau den erwarteten Angaben.
    BadBody(StatusCode),
    /// Die Anfrage kommt von einer fremden Website.
    ForeignSite,
    WrongSetupCode,
    SetupCompleted(SetupAlreadyCompleted),
    InvalidName(InvalidAccountName),
    PasswordLength,
    NameTaken,
    /// Sagt absichtlich nicht, ob es den Namen gibt.
    WrongLogin,
    WrongCurrentPassword,
    MustWait(MustWait),
    NotSignedIn,
    Denied(Denied),
    Busy,
    /// Diese Adresse spricht nur WebSocket.
    NeedsWebSocket,
    /// Dieser Server ist Server 2. Mit der Adresse von Server 1.
    SecondServer(String),
    BadAddress(BadAddress),
    /// Der zweite Hauptserver lässt sich nicht verbinden.
    NotConnected(LinkError),
    /// Die Ursache steht nur im Protokoll.
    Internal,
}

impl ApiError {
    pub fn internal(cause: &(dyn std::error::Error + 'static)) -> Self {
        error!(error = cause, "Eine Anfrage ist fehlgeschlagen");
        Self::Internal
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::BadBody(status) => *status,
            Self::InvalidName(_) | Self::PasswordLength => StatusCode::UNPROCESSABLE_ENTITY,
            Self::WrongLogin | Self::NotSignedIn => StatusCode::UNAUTHORIZED,
            Self::ForeignSite
            | Self::WrongSetupCode
            | Self::WrongCurrentPassword
            | Self::Denied(_) => StatusCode::FORBIDDEN,
            Self::SetupCompleted(_) | Self::NameTaken => StatusCode::CONFLICT,
            Self::MustWait(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::NeedsWebSocket => StatusCode::UPGRADE_REQUIRED,
            Self::Busy | Self::SecondServer(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::BadAddress(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::NotConnected(error) => match error {
                LinkError::Role(_) | LinkError::Fault(PeerFault::AlreadySetUp) => {
                    StatusCode::CONFLICT
                }
                LinkError::Fault(PeerFault::WrongCode) => StatusCode::FORBIDDEN,
                _ => StatusCode::BAD_GATEWAY,
            },
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn message(&self) -> String {
        let text = match self {
            Self::BadBody(_) => "Die Anfrage ist kein JSON mit genau den erwarteten Angaben",
            Self::ForeignSite => "Anfragen von anderen Websites sind nicht erlaubt",
            Self::WrongSetupCode => {
                "Der Einmalcode stimmt nicht. Er steht im Protokoll des Servers"
            }
            Self::SetupCompleted(error) => return error.to_string(),
            Self::InvalidName(error) => return error.to_string(),
            Self::PasswordLength => "Das Passwort muss 12 bis 256 Zeichen lang sein",
            Self::NameTaken => "Diesen Namen gibt es schon",
            Self::WrongLogin => "Name oder Passwort ist falsch",
            Self::WrongCurrentPassword => "Das bisherige Passwort ist falsch",
            Self::MustWait(error) => return error.to_string(),
            Self::NotSignedIn => "Bitte melde dich an",
            Self::Denied(error) => return error.to_string(),
            Self::Busy => "Der Server ist gerade ausgelastet. Bitte versuch es gleich noch einmal",
            Self::NeedsWebSocket => "Diese Adresse ist nur für den Abgleich der Apps",
            Self::SecondServer(first) => {
                return format!(
                    "Dieser Server hält nur eine Kopie. Bitte nutze den Hauptserver {first}"
                );
            }
            Self::BadAddress(error) => return error.to_string(),
            Self::NotConnected(error) => return error.to_string(),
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

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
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

impl From<Denied> for ApiError {
    fn from(error: Denied) -> Self {
        Self::Denied(error)
    }
}
