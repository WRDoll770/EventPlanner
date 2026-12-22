//! Wie es um die Backups des Servers steht. Das zeigt er nur Admins.

use ep_core::WallTime;
use wasm_bindgen::JsValue;

use super::{ApiError, field, send};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupReport {
    pub is_configured: bool,
    pub last_good_at: Option<WallTime>,
    /// Liegt das letzte gute Backup zu lange zurück?
    pub is_overdue: bool,
    /// Fehlt, sobald wieder ein Backup gelungen ist.
    pub failure: Option<BackupFailure>,
    /// Dateien, die auf dem Server beschädigt sind.
    pub damaged_files: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupFailure {
    pub at: WallTime,
    pub reason: String,
}

pub async fn report() -> Result<BackupReport, ApiError> {
    let answer = send("GET", "api/backups", &[]).await?;
    read_report(&answer).ok_or(ApiError::Unreachable)
}

fn read_report(answer: &JsValue) -> Option<BackupReport> {
    let flag = |name| field(answer, name)?.as_bool();
    let failure = field(answer, "failure")?;
    Some(BackupReport {
        is_configured: flag("is_configured")?,
        last_good_at: read_time(answer, "last_good_at"),
        is_overdue: flag("is_overdue")?,
        failure: if failure.is_null() {
            None
        } else {
            Some(BackupFailure {
                at: read_time(&failure, "at")?,
                reason: field(&failure, "reason")?.as_string()?,
            })
        },
        damaged_files: field(answer, "damaged_files")?.as_f64()? as i64,
    })
}

fn read_time(object: &JsValue, name: &str) -> Option<WallTime> {
    let millis = field(object, name)?.as_f64()?;
    Some(WallTime::from_unix_millis(millis as u64))
}
