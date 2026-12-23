//! Der persönliche Link zum Abonnieren des Kalenders.

use ep_core::WallTime;

use super::{ApiError, field, send, text};

const PATH: &str = "api/calendar-link";

/// Seit wann es den eigenen Link gibt. `None`, wenn es keinen gibt.
pub async fn created_at() -> Result<Option<WallTime>, ApiError> {
    let answer = send("GET", PATH, &[]).await?;
    let created_at = field(&answer, "created_at").ok_or(ApiError::Unreachable)?;
    if created_at.is_null() {
        return Ok(None);
    }
    // Fehlt die Angabe ganz, ist die Antwort nicht verständlich.
    let millis = created_at.as_f64().ok_or(ApiError::Unreachable)?;
    Ok(Some(WallTime::from_unix_millis(millis as u64)))
}

/// Legt den Link an oder ersetzt ihn. Nur diese Antwort enthält ihn, als Pfad auf
/// dem Server.
pub async fn create() -> Result<String, ApiError> {
    let answer = send("POST", PATH, &[]).await?;
    text(&answer, "path").ok_or(ApiError::Unreachable)
}

pub async fn remove() -> Result<(), ApiError> {
    send("DELETE", PATH, &[]).await.map(drop)
}
