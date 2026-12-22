//! Die Adresse des Servers im lokalen Netz, nur für Admins.

use super::{ApiError, field, send, text};

const PATH: &str = "api/local-address";

/// `None`, solange keine eingetragen ist.
pub async fn load() -> Result<Option<String>, ApiError> {
    let answer = send("GET", PATH, &[]).await?;
    match field(&answer, "address") {
        Some(address) if address.is_null() => Ok(None),
        _ => text(&answer, "address")
            .map(Some)
            .ok_or(ApiError::Unreachable),
    }
}

/// Liefert die Adresse so, wie der Server sie gespeichert hat.
pub async fn save(address: &str) -> Result<String, ApiError> {
    let answer = send("PUT", PATH, &[("address", address.into())]).await?;
    text(&answer, "address").ok_or(ApiError::Unreachable)
}

pub async fn remove() -> Result<(), ApiError> {
    send("DELETE", PATH, &[]).await.map(drop)
}
