//! Backups in Google Drive, nur für Admins.

use std::collections::BTreeSet;

use ep_core::WallTime;
use js_sys::Array;
use wasm_bindgen::{JsCast, JsValue};

use super::{
    ApiError,
    backups::{BackupFailure, read_failure, read_time},
    field, send, text,
};

/// Öffnet der Browser selbst. Die Adresse leitet zu Google weiter.
pub const CONNECT: &str = "api/backups/drive/connect";

/// Die Adresse, zu der Google danach zurückschickt.
pub const CALLBACK_PATH: &str = "/api/backups/drive/callback";

/// Wann der Server hochlädt und wie viel in Drive bleibt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// `HH:MM` in der Zeitzone.
    pub time: String,
    pub zone: String,
    /// 1 ist Montag, 7 ist Sonntag.
    pub weekdays: BTreeSet<u8>,
    pub keep: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredBackup {
    pub at: WallTime,
    /// In Bytes.
    pub size: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    /// Client-ID aus der Google Cloud. Mehr verrät der Server nicht.
    pub client: Option<String>,
    /// Das verbundene Konto.
    pub account: Option<String>,
    /// Bleiben Backups nur in Drive und nicht auf dem Server?
    pub is_only_copy: bool,
    pub plan: Plan,
    pub is_paused: bool,
    /// Ist hier ein Backup eingespielt? Dann endet beim Trennen nur die Verbindung
    /// dieses Servers.
    pub is_restored: bool,
    pub last_upload: Option<StoredBackup>,
    pub next_upload_at: Option<WallTime>,
    /// Wann auf dem Server das nächste Backup entsteht.
    pub next_backup_at: Option<WallTime>,
    pub newest_backup: Option<StoredBackup>,
    /// Entsteht gerade eines nur für Drive?
    pub is_creating: bool,
    /// Gesendete und alle Bytes, solange der Server hochlädt.
    pub progress: Option<(f64, f64)>,
    pub failure: Option<BackupFailure>,
}

/// `None`, solange auf dem Server keine Backups eingerichtet sind.
pub async fn load() -> Result<Option<Drive>, ApiError> {
    read(&send("GET", "api/backups/drive", &[]).await?)
}

/// Mit leerem `secret` bleibt das gespeicherte.
pub async fn save_client(
    id: &str,
    secret: &str,
    redirect_url: &str,
) -> Result<Option<Drive>, ApiError> {
    let mut body = vec![("id", id.into()), ("redirect_url", redirect_url.into())];
    if !secret.is_empty() {
        body.push(("secret", secret.into()));
    }
    read(&send("PUT", "api/backups/drive/client", &body).await?)
}

pub async fn save_plan(plan: &Plan) -> Result<Option<Drive>, ApiError> {
    let weekdays: Array = plan
        .weekdays
        .iter()
        .map(|day| JsValue::from(*day))
        .collect();
    let body = [
        ("time", plan.time.as_str().into()),
        ("zone", plan.zone.as_str().into()),
        ("weekdays", weekdays.into()),
        ("keep", plan.keep.into()),
    ];
    read(&send("PUT", "api/backups/drive/plan", &body).await?)
}

pub async fn set_paused(paused: bool) -> Result<Option<Drive>, ApiError> {
    let body = [("paused", paused.into())];
    read(&send("PUT", "api/backups/drive/paused", &body).await?)
}

pub async fn upload_now() -> Result<Option<Drive>, ApiError> {
    read(&send("POST", "api/backups/drive/upload", &[]).await?)
}

pub async fn disconnect() -> Result<Option<Drive>, ApiError> {
    read(&send("POST", "api/backups/drive/disconnect", &[]).await?)
}

fn read(answer: &JsValue) -> Result<Option<Drive>, ApiError> {
    let drive = field(answer, "drive").ok_or(ApiError::Unreachable)?;
    if drive.is_null() {
        return Ok(None);
    }
    read_drive(&drive).map(Some).ok_or(ApiError::Unreachable)
}

fn read_drive(drive: &JsValue) -> Option<Drive> {
    let object = |name| field(drive, name).filter(JsValue::is_object);
    let backup = |name| {
        let backup = object(name)?;
        Some(StoredBackup {
            at: read_time(&backup, "at")?,
            size: field(&backup, "size")?.as_f64()?,
        })
    };
    let plan = object("plan")?;
    let weekdays: Array = field(&plan, "weekdays")?.dyn_into().ok()?;
    Some(Drive {
        client: object("client").and_then(|client| text(&client, "id")),
        account: text(drive, "account"),
        is_only_copy: field(drive, "is_only_copy")?.as_bool()?,
        plan: Plan {
            time: text(&plan, "time")?,
            zone: text(&plan, "zone")?,
            weekdays: weekdays
                .iter()
                .map(|day| day.as_f64().map(|day| day as u8))
                .collect::<Option<_>>()?,
            keep: field(&plan, "keep")?.as_f64()? as u32,
        },
        is_paused: field(drive, "is_paused")?.as_bool()?,
        // Ältere Server kennen das noch nicht und beenden den Zugriff immer.
        is_restored: field(drive, "is_restored")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        last_upload: backup("last_upload"),
        next_upload_at: read_time(drive, "next_upload_at"),
        next_backup_at: read_time(drive, "next_backup_at"),
        newest_backup: backup("newest_backup"),
        is_creating: field(drive, "is_creating")?.as_bool()?,
        progress: object("progress").and_then(|progress| {
            let number = |name| field(&progress, name)?.as_f64();
            Some((number("sent")?, number("total")?))
        }),
        failure: object("failure").and_then(|failure| read_failure(&failure)),
    })
}
