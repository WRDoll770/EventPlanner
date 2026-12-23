//! Einrichtung über die Website, nur für Admins.

use std::sync::Arc;

use axum::{
    Json,
    extract::{FromRequestParts, Query, State},
    http::{HeaderMap, Method, header::SET_COOKIE, request::Parts},
    response::{AppendHeaders, IntoResponse, Redirect},
};
use ep_core::Denied;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use super::{Client, Connection, Drive, DriveError, Plan, Saved};
use crate::{
    auth::{Body, LoginAttempt, SignedIn},
    backup::{
        BackupError, schedule,
        status::{Failure, unix_millis},
    },
    config::is_drive_redirect_url,
    error::{ApiError, PageError, with_causes},
    server::{AppState, Endpoint},
};

/// Hierhin schickt Google den Browser nach der Erlaubnis zurück.
pub const CALLBACK_PATH: &str = "/api/backups/drive/callback";

const NOT_CONFIGURED: ApiError = ApiError::DriveNotReady(
    "Auf dem Server sind noch keine Backups eingerichtet. Das kommt zuerst",
);
const NO_CLIENT: ApiError =
    ApiError::DriveNotReady("Bitte trag zuerst den Zugang aus der Google Cloud ein");
const NOT_CONNECTED: ApiError = ApiError::DriveNotReady("Bitte verbinde zuerst Google Drive");

pub fn endpoints() -> Vec<Endpoint> {
    vec![
        Endpoint::new(Method::GET, "/api/backups/drive", show),
        Endpoint::new(Method::PUT, "/api/backups/drive/client", save_client),
        Endpoint::new(Method::GET, "/api/backups/drive/connect", connect).only_on_first(),
        Endpoint::new(Method::GET, CALLBACK_PATH, finish_connecting).only_on_first(),
        Endpoint::new(Method::PUT, "/api/backups/drive/plan", save_plan),
        Endpoint::new(Method::PUT, "/api/backups/drive/paused", set_paused),
        Endpoint::new(Method::POST, "/api/backups/drive/upload", upload_now),
        Endpoint::new(Method::POST, "/api/backups/drive/disconnect", disconnect),
    ]
}

/// Ein Admin und die Verbindung zu Google Drive.
struct Managed {
    drive: Arc<Drive>,
    admin: SignedIn,
}

impl FromRequestParts<AppState> for Managed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let admin = check_admin(SignedIn::from_request_parts(parts, state).await?)?;
        let drive = state.backups.drive().ok_or(NOT_CONFIGURED)?;
        Ok(Self {
            drive: Arc::clone(drive),
            admin,
        })
    }
}

impl Managed {
    /// Hält fest, wer was geändert hat. Die Zeit ergänzt das Protokoll selbst.
    fn log(&self, action: &str) {
        info!(
            account = %self.admin.person.account().id(),
            name = ?self.admin.name.as_str(),
            "Backups in Google Drive: {action}"
        );
    }

    async fn view(&self) -> Json<View> {
        Json(View {
            drive: Some(self.drive.view().await),
        })
    }
}

fn check_admin(signed_in: SignedIn) -> Result<SignedIn, ApiError> {
    if signed_in.person.is_admin() {
        Ok(signed_in)
    } else {
        Err(Denied::NotAdmin.into())
    }
}

impl From<BackupError> for ApiError {
    fn from(error: BackupError) -> Self {
        Self::internal(&error)
    }
}

/// Alle Zeiten in Millisekunden seit 1970. Secret und Token kommen nicht vor.
#[derive(Serialize)]
struct View {
    /// Fehlt, solange auf dem Server keine Backups eingerichtet sind.
    drive: Option<DriveView>,
}

#[derive(Serialize)]
struct DriveView {
    client: Option<ClientView>,
    /// Das verbundene Konto.
    account: Option<String>,
    /// Bleiben Backups nur in Google Drive?
    is_only_copy: bool,
    plan: Plan,
    is_paused: bool,
    /// Lässt „Trennen“ den Zugriff bei Google bestehen, weil ihn vermutlich noch
    /// ein anderer Server nutzt?
    is_restored: bool,
    last_upload: Option<UploadView>,
    /// Fehlt, wenn nichts geplant ist.
    next_upload_at: Option<u64>,
    /// Wann auf dem Server das nächste Backup entsteht. Fehlt, wenn dort keine
    /// bleiben.
    next_backup_at: Option<u64>,
    /// Das neueste auf dem Server.
    newest_backup: Option<UploadView>,
    /// Entsteht gerade eines nur für Google Drive?
    is_creating: bool,
    progress: Option<ProgressView>,
    failure: Option<Failure>,
}

#[derive(Serialize)]
struct ClientView {
    id: String,
    redirect_url: String,
}

#[derive(Serialize)]
struct UploadView {
    at: u64,
    size: u64,
}

#[derive(Serialize)]
struct ProgressView {
    sent: u64,
    total: u64,
}

impl Drive {
    async fn view(&self) -> DriveView {
        let now = std::time::SystemTime::now();
        // Ein unlesbarer Ordner steht schon im Hinweis zu den Backups selbst.
        let is_only_copy = self.backup.is_drive_only();
        let newest = match is_only_copy {
            true => None,
            false => self.newest(now).await.ok().flatten(),
        };
        let newest_backup = newest.and_then(|(time, path)| {
            Some(UploadView {
                at: unix_millis(time),
                size: path.metadata().ok()?.len(),
            })
        });
        let state = self.state();
        let saved = &state.saved;
        let is_planned = saved.connection.is_some() && !saved.is_paused;
        DriveView {
            client: saved.client.as_ref().map(|client| ClientView {
                id: client.id.clone(),
                redirect_url: client.redirect_url.clone(),
            }),
            account: saved
                .connection
                .as_ref()
                .map(|connection| connection.account.clone()),
            is_only_copy,
            plan: saved.plan.clone(),
            is_paused: saved.is_paused,
            is_restored: saved.is_restored,
            last_upload: saved.last_upload.as_ref().map(|upload| UploadView {
                at: unix_millis(upload.time()),
                size: upload.size,
            }),
            next_upload_at: is_planned
                .then(|| saved.plan.next(now))
                .flatten()
                .map(unix_millis),
            next_backup_at: (!is_only_copy)
                .then(|| unix_millis(schedule::next_planned(now, self.backup.time))),
            newest_backup,
            is_creating: state.is_creating,
            progress: state.progress.map(|progress| ProgressView {
                sent: progress.sent,
                total: progress.total,
            }),
            failure: state.failure.clone(),
        }
    }

    /// Meldet den Zugriff bei Google ab. Scheitert das, gilt das Token dort weiter,
    /// der Server kennt es aber nicht mehr.
    ///
    /// Google beendet dabei den Zugriff aller Server, die dasselbe Projekt in der
    /// Google Cloud nutzen.
    fn forget(self: &Arc<Self>, connection: Option<Connection>) {
        let Some(connection) = connection else {
            return;
        };
        let drive = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = drive.google.revoke(&connection.refresh_token).await {
                warn!(
                    error = &error as &dyn std::error::Error,
                    "Google hat den Zugriff nicht beendet. Das geht auch unter \
                     https://myaccount.google.com/connections"
                );
            }
        });
    }
}

async fn show(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<View>, ApiError> {
    check_admin(signed_in)?;
    Ok(Json(View {
        drive: match state.backups.drive() {
            Some(drive) => Some(drive.view().await),
            None => None,
        },
    }))
}

/// Hat bewusst kein `Debug`, damit das Secret in keinem Protokoll landet.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRequest {
    id: String,
    /// Leer heißt: Das bisherige bleibt.
    #[serde(default)]
    secret: Option<String>,
    redirect_url: String,
}

async fn save_client(
    managed: Managed,
    Body(request): Body<ClientRequest>,
) -> Result<Json<View>, ApiError> {
    let id = request.id.trim().to_owned();
    if id.is_empty() {
        return Err(ApiError::InvalidDriveSetting("Die Client-ID fehlt"));
    }
    if !is_drive_redirect_url(&request.redirect_url) {
        return Err(ApiError::InvalidDriveSetting(
            "Google Drive lässt sich nur über eine Adresse mit https:// verbinden",
        ));
    }
    let secret = request.secret.map(|secret| secret.trim().to_owned());
    let secret = secret.filter(|secret| !secret.is_empty());
    let mut old = None;
    managed.drive.change(|saved| {
        let known = saved.client.take().filter(|client| client.id == id);
        // Ein Token gilt nur für den Client, der es bekommen hat.
        if known.is_none() {
            old = saved.take_connection();
        }
        let secret = secret
            .or(known.map(|client| client.secret))
            .ok_or(ApiError::InvalidDriveSetting("Das Client-Secret fehlt"))?;
        saved.client = Some(Client {
            id,
            secret,
            redirect_url: request.redirect_url,
        });
        Ok::<_, ApiError>(())
    })?;
    managed.drive.forget(old);
    managed.log("Zugang gespeichert");
    Ok(managed.view().await)
}

/// `state` dieses Verbindens. Unterscheidet sich von dem einer Anmeldung.
fn attempt_state(attempt: &LoginAttempt) -> String {
    attempt.derive("google-drive")
}

/// Schickt den Browser zu Google.
async fn connect(managed: Result<Managed, ApiError>) -> Result<impl IntoResponse, PageError> {
    let managed = managed?;
    let attempt = LoginAttempt::generate();
    let mut state = managed.drive.state();
    let client = state.saved.client.clone().ok_or(NO_CLIENT)?;
    let own = attempt_state(&attempt);
    let url = managed.drive.google.consent_url(&client, &own);
    state.started = Some(own);
    Ok((
        AppendHeaders([(SET_COOKIE, attempt.cookie())]),
        Redirect::to(url.as_str()),
    ))
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: Option<String>,
    error: Option<String>,
}

/// Nimmt den Browser nach der Erlaubnis in Empfang.
///
/// Das Cookie der Sitzung fehlt hier, weil der Browser von einer fremden Website
/// kommt. Dass ein Admin in diesem Browser begonnen hat, zeigen `state` und das
/// Cookie des Versuchs.
async fn finish_connecting(
    State(state): State<AppState>,
    headers: HeaderMap,
    callback: Result<Query<Callback>, axum::extract::rejection::QueryRejection>,
) -> Result<impl IntoResponse, PageError> {
    let Query(callback) = callback.map_err(|_| ApiError::BadQuery)?;
    let drive = Arc::clone(state.backups.drive().ok_or(NOT_CONFIGURED)?);
    let own = LoginAttempt::from_request(&headers).map(|attempt| attempt_state(&attempt));
    let is_own = own.is_some_and(|own| {
        own == callback.state
            && drive
                .state()
                .started
                .take_if(|state| *state == own)
                .is_some()
    });
    if !is_own {
        return Err(ApiError::DriveNotReady(
            "Das Verbinden hat zu lange gedauert. Bitte starte es auf der Seite „Backups“ noch \
             einmal",
        )
        .into());
    }
    let Some(code) = callback.code else {
        warn!(reason = ?callback.error, "Google Drive wurde nicht verbunden");
        return Err(ApiError::DriveNotConnected(
            "Google Drive ist nicht verbunden, weil der Zugriff nicht erlaubt wurde".to_owned(),
        )
        .into());
    };
    // Auch zu Ende führen, wenn der Browser die Verbindung trennt.
    tokio::spawn(async move { drive.redeem(&code).await })
        .await
        .map_err(|error| ApiError::internal(&error))?
        .map_err(|error| {
            warn!(
                error = &error as &dyn std::error::Error,
                "Google Drive ließ sich nicht verbinden"
            );
            ApiError::DriveNotConnected(match error {
                // Hier ist nicht die Verbindung abgelaufen, sondern der Code.
                DriveError::Revoked => "Google hat das Verbinden abgelehnt. Bitte starte es auf \
                                        der Seite „Backups“ noch einmal"
                    .to_owned(),
                error => with_causes(&error),
            })
        })?;
    Ok((
        AppendHeaders([(SET_COOKIE, LoginAttempt::removal_cookie())]),
        Redirect::to("/#/backups"),
    ))
}

impl Drive {
    async fn redeem(&self, code: &str) -> Result<(), DriveError> {
        let client = self.state().saved.client.clone();
        let client = client.ok_or(DriveError::Stopped)?;
        let (refresh_token, access) = self.google.redeem(&client, code).await?;
        // Zeigt zugleich, ob die Schnittstelle in der Google Cloud eingeschaltet ist.
        let account = self.google.account(&access).await?;
        self.change(|saved| {
            if saved.client.as_ref().map(|saved| &saved.id) != Some(&client.id) {
                return Err(DriveError::Stopped);
            }
            saved.connection = Some(Connection {
                refresh_token,
                account,
            });
            saved.is_paused = false;
            saved.is_restored = false;
            Ok(())
        })?;
        info!("Google Drive ist verbunden");
        self.ask();
        Ok(())
    }
}

async fn save_plan(managed: Managed, Body(plan): Body<Plan>) -> Result<Json<View>, ApiError> {
    plan.check().map_err(ApiError::InvalidDriveSetting)?;
    managed.drive.change(|saved: &mut Saved| {
        saved.plan = plan;
        Ok::<_, ApiError>(())
    })?;
    managed.drive.wake();
    managed.log("Zeiten geändert");
    Ok(managed.view().await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PausedRequest {
    paused: bool,
}

async fn set_paused(
    managed: Managed,
    Body(PausedRequest { paused }): Body<PausedRequest>,
) -> Result<Json<View>, ApiError> {
    managed.drive.change(|saved| {
        saved.is_paused = paused;
        // Wer fortsetzt, arbeitet mit diesem Server weiter.
        saved.is_restored &= paused;
        Ok::<_, ApiError>(())
    })?;
    managed.drive.wake();
    managed.log(if paused { "angehalten" } else { "fortgesetzt" });
    Ok(managed.view().await)
}

/// Antwortet sofort. Wie weit es ist, zeigt `GET /api/backups/drive`.
async fn upload_now(managed: Managed) -> Result<Json<View>, ApiError> {
    {
        let state = managed.drive.state();
        if state.saved.connection.is_none() {
            return Err(NOT_CONNECTED);
        }
        if state.saved.is_paused {
            return Err(ApiError::DriveNotReady(
                "Das Hochladen ist angehalten. Bitte setz es zuerst fort",
            ));
        }
    }
    managed.drive.ask();
    managed.log("jetzt hochladen");
    Ok(managed.view().await)
}

/// Die Backups in Drive und der Zugang aus der Google Cloud bleiben.
async fn disconnect(managed: Managed) -> Result<Json<View>, ApiError> {
    let mut old = None;
    managed.drive.change(|saved| {
        old = saved.take_connection();
        Ok::<_, ApiError>(())
    })?;
    {
        let mut state = managed.drive.state();
        state.failure = None;
        state.is_asked = false;
    }
    managed.drive.forget(old);
    managed.log("getrennt");
    Ok(managed.view().await)
}
