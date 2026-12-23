//! Benachrichtigungen bei geschlossener Website, über den Push-Dienst des Browsers.

use super::{ApiError, field, send, text};

const PATH: &str = "api/push";

pub struct Saved {
    /// `false`, wenn ein Admin es für alle abgeschaltet hat.
    pub allowed: bool,
    /// Damit meldet sich der Browser beim Push-Dienst an.
    pub key: Option<String>,
    /// Die Adresse beim Push-Dienst, die für diese Anmeldung eingetragen ist.
    pub endpoint: Option<String>,
}

pub async fn load() -> Result<Saved, ApiError> {
    let answer = send("GET", PATH, &[]).await?;
    let allowed = field(&answer, "allowed").and_then(|allowed| allowed.as_bool());
    Ok(Saved {
        allowed: allowed.ok_or(ApiError::Unreachable)?,
        key: text(&answer, "key"),
        endpoint: text(&answer, "endpoint"),
    })
}

pub async fn subscribe(endpoint: &str) -> Result<(), ApiError> {
    let body = [("endpoint", endpoint.into())];
    send("PUT", PATH, &body).await.map(drop)
}

pub async fn unsubscribe() -> Result<(), ApiError> {
    send("DELETE", PATH, &[]).await.map(drop)
}

/// Was der Push-Dienst zu einer Testnachricht gesagt hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tested {
    Accepted,
    Refused {
        status: u16,
        /// In den Worten des Dienstes.
        reason: Option<String>,
    },
    /// Der Server erreicht den Dienst nicht.
    Unreachable,
}

/// Weckt das Gerät, das für diese Anmeldung eingetragen ist.
pub async fn test() -> Result<Tested, ApiError> {
    let answer = send("POST", "api/push/test", &[]).await?;
    match text(&answer, "answer").as_deref() {
        Some("accepted") => Ok(Tested::Accepted),
        Some("unreachable") => Ok(Tested::Unreachable),
        Some("refused") => {
            let status = field(&answer, "status").and_then(|status| status.as_f64());
            Ok(Tested::Refused {
                status: status.ok_or(ApiError::Unreachable)? as u16,
                reason: text(&answer, "reason"),
            })
        }
        _ => Err(ApiError::Unreachable),
    }
}

/// Nur für Admins. Beim Abschalten endet es für alle.
pub async fn allow(allowed: bool) -> Result<(), ApiError> {
    let body = [("allowed", allowed.into())];
    send("PUT", "api/push/allowed", &body).await.map(drop)
}
