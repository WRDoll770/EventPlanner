use axum::{
    Json,
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
};
use ep_core::{Denied, InvalidAccountName, MustWait, SetupAlreadyCompleted};
use ep_store::StoreError;
use serde_json::json;
use tracing::error;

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
    PasswordLength,
    NameTaken,
    /// Nur für Admins, sonst verriete die Antwort, welche Konten es gibt.
    UnknownAccount,
    /// Sperren lassen sich nur lokale Konten.
    NotLocalAccount,
    /// Nur nach dem richtigen Passwort.
    AccountBlocked,
    /// Sagt absichtlich nicht, ob es den Namen gibt.
    WrongLogin,
    WrongCurrentPassword,
    MustWait(MustWait),
    NotSignedIn,
    Denied(Denied),
    Busy,
    /// Diese Adresse spricht nur WebSocket.
    NeedsWebSocket,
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
            Self::BadQuery => StatusCode::BAD_REQUEST,
            Self::InvalidName(_) | Self::PasswordLength => StatusCode::UNPROCESSABLE_ENTITY,
            Self::WrongLogin | Self::NotSignedIn => StatusCode::UNAUTHORIZED,
            Self::ForeignSite
            | Self::WrongSetupCode
            | Self::WrongCurrentPassword
            | Self::AccountBlocked
            | Self::Denied(_) => StatusCode::FORBIDDEN,
            Self::SetupCompleted(_) | Self::NameTaken => StatusCode::CONFLICT,
            Self::UnknownAccount | Self::NotLocalAccount => StatusCode::NOT_FOUND,
            Self::MustWait(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::NeedsWebSocket => StatusCode::UPGRADE_REQUIRED,
            Self::Busy => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn message(&self) -> String {
        let text = match self {
            Self::BadBody(_) => "Die Anfrage ist kein JSON mit genau den erwarteten Angaben",
            Self::BadQuery => "Die Angaben in der Adresse stimmen nicht",
            Self::ForeignSite => "Anfragen von anderen Websites sind nicht erlaubt",
            Self::WrongSetupCode => {
                "Der Einmalcode stimmt nicht. Er steht im Protokoll des Servers"
            }
            Self::SetupCompleted(error) => return error.to_string(),
            Self::InvalidName(error) => return error.to_string(),
            Self::PasswordLength => "Das Passwort muss 12 bis 256 Zeichen lang sein",
            Self::NameTaken => "Diesen Namen gibt es schon",
            Self::UnknownAccount => "Dieses Konto gibt es nicht",
            Self::NotLocalAccount => "Sperren lassen sich nur vorhandene lokale Konten",
            Self::AccountBlocked => "Dieses Konto ist gesperrt. Bitte wende dich an einen Admin",
            Self::WrongLogin => "Name oder Passwort ist falsch",
            Self::WrongCurrentPassword => "Das bisherige Passwort ist falsch",
            Self::MustWait(error) => return error.to_string(),
            Self::NotSignedIn => "Bitte melde dich an",
            Self::Denied(error) => return error.to_string(),
            Self::Busy => "Der Server ist gerade ausgelastet. Bitte versuch es gleich noch einmal",
            Self::NeedsWebSocket => "Diese Adresse ist nur für den Abgleich der Apps",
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
