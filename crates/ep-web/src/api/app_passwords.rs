//! App-Passwörter für Kalender-Apps.

use ep_core::WallTime;
use wasm_bindgen::JsValue;

use super::{ApiError, field, read_list, send, text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPassword {
    pub user: String,
    /// Wofür es ist, zum Beispiel „Handy“.
    pub label: String,
    pub created_at: WallTime,
}

/// Hat bewusst kein `Debug`, damit das Passwort in keinem Protokoll landet.
#[derive(Clone)]
pub struct NewLogin {
    pub user: String,
    pub password: String,
}

/// Nur die eigenen, und ohne das Passwort selbst.
pub async fn list() -> Result<Vec<AppPassword>, ApiError> {
    read_list(&send("GET", "api/app-passwords", &[]).await?, |item| {
        Some(AppPassword {
            user: text(item, "user")?,
            label: text(item, "label")?,
            created_at: read_time(&field(item, "created_at")?)?,
        })
    })
}

/// Nur diese Antwort enthält das Passwort.
pub async fn create(label: &str) -> Result<NewLogin, ApiError> {
    let answer = send("POST", "api/app-passwords", &[("label", label.into())]).await?;
    let login = || {
        Some(NewLogin {
            user: text(&answer, "user")?,
            password: text(&answer, "password")?,
        })
    };
    login().ok_or(ApiError::Unreachable)
}

pub async fn revoke(user: &str) -> Result<(), ApiError> {
    let path = format!("api/app-passwords/{user}");
    send("DELETE", &path, &[]).await.map(drop)
}

fn read_time(millis: &JsValue) -> Option<WallTime> {
    Some(WallTime::from_unix_millis(millis.as_f64()? as u64))
}
