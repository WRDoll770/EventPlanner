//! Ausweise für die Geräte und der PC, der ohne Hauptserver einspringt. Den
//! Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::State,
    http::{Method, StatusCode},
};
use ep_core::{Denied, DevicePass, Id};
use ep_store::LanFilesReport;
use ep_sync::{PassRequest, SignedPass};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use tracing::info;

use crate::{
    auth::{Body, SignedIn, now, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
    sync::server_key,
};

const CHOICE: &str = "/api/temp-server";

pub fn endpoints() -> [Endpoint; 4] {
    [
        Endpoint::new(Method::POST, "/api/device-pass", issue_pass).also_while_standing_in(),
        Endpoint::new(Method::GET, CHOICE, show),
        Endpoint::new(Method::PUT, CHOICE, choose),
        Endpoint::new(Method::DELETE, CHOICE, remove),
    ]
}

/// Stellt dem Gerät einen Ausweis für die angemeldete Person aus.
async fn issue_pass(
    State(state): State<AppState>,
    SignedIn { person, name, .. }: SignedIn,
    Body(request): Body<PassRequest>,
) -> Result<Json<SignedPass>, ApiError> {
    let key = server_key(&state).await?;
    let account = person.account().id();
    let device = request
        .verify(key.public(), account)
        .map_err(|_| ApiError::WrongDeviceKey)?;
    let now = now();
    let store = &state.store;
    if !store
        .remember_app(device.id(), device.into(), account, now)
        .await?
    {
        return Err(ApiError::WrongDeviceKey);
    }
    let chosen = store.temp_server(now).await?;
    let temp_server = chosen
        .filter(|chosen| chosen.is_signed_in)
        .map(|chosen| chosen.pc);
    let accesses = store.project_accesses(account).await?;
    let pass = DevicePass::issue(device.into(), person, &accesses, name, temp_server, now);
    Ok(Json(SignedPass::sign(&pass, key)))
}

fn check_admin(signed_in: &SignedIn) -> Result<(), ApiError> {
    if signed_in.person.is_admin() {
        Ok(())
    } else {
        Err(Denied::NotAdmin.into())
    }
}

#[derive(Serialize)]
struct Overview {
    /// Alle Desktop-Apps, aus denen sich ein PC wählen lässt.
    devices: Vec<ListedDevice>,
    /// Fehlt, solange keiner festgelegt ist.
    chosen: Option<Chosen>,
    /// So viele Bytes brauchen die Dateien jedes Projekts auf dem PC. Fehlt eins, hat es
    /// keine.
    file_sizes: BTreeMap<String, u64>,
}

#[derive(Serialize)]
struct ListedDevice {
    id: String,
    account: String,
    name: String,
    /// Millisekunden seit 1970, auf etwa eine Stunde genau.
    last_seen: u64,
}

#[derive(Serialize)]
struct Chosen {
    device: String,
    projects: Vec<String>,
    /// Nur dann steht der PC in den Ausweisen.
    is_signed_in: bool,
    /// Fehlt, solange der PC noch nichts gemeldet hat.
    files: Option<Files>,
}

/// Was der PC an Dateien bereithält, wie er es zuletzt gemeldet hat.
#[derive(Serialize)]
struct Files {
    files: u64,
    size: u64,
    missing_files: u64,
    missing_size: u64,
    is_disk_full: bool,
    /// Millisekunden seit 1970, auf etwa eine Minute genau.
    reported_at: u64,
}

impl From<LanFilesReport> for Files {
    fn from(report: LanFilesReport) -> Self {
        Self {
            files: report.files,
            size: report.size,
            missing_files: report.missing_files,
            missing_size: report.missing_size,
            is_disk_full: report.is_disk_full,
            reported_at: report.reported_at.as_unix_millis(),
        }
    }
}

async fn show(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<Json<Overview>, ApiError> {
    check_admin(&signed_in)?;
    let devices = state.store.apps().await?.into_iter();
    let chosen = state.store.temp_server(now()).await?;
    let report = state.store.lan_files_report().await?;
    let access = state.sync.file_access(&state.store).await?;
    Ok(Json(Overview {
        file_sizes: access
            .file_sizes()
            .into_iter()
            .map(|(project, size)| (project.to_string(), size))
            .collect(),
        devices: devices
            .map(|app| ListedDevice {
                id: app.id.to_string(),
                account: app.account.to_string(),
                name: app.name.as_str().to_owned(),
                last_seen: app.last_seen.as_unix_millis(),
            })
            .collect(),
        chosen: chosen.map(|chosen| Chosen {
            device: chosen.device.to_string(),
            projects: chosen.pc.projects.iter().map(Id::to_string).collect(),
            is_signed_in: chosen.is_signed_in,
            files: report
                .filter(|report| report.device == chosen.device)
                .map(Files::from),
        }),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    #[serde(deserialize_with = "read_id")]
    device: Id,
    #[serde(deserialize_with = "read_ids")]
    projects: BTreeSet<Id>,
}

fn read_ids<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeSet<Id>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .iter()
        .map(|text| text.parse().map_err(D::Error::custom))
        .collect()
}

async fn choose(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(Choice { device, projects }): Body<Choice>,
) -> Result<StatusCode, ApiError> {
    check_admin(&signed_in)?;
    state
        .store
        .choose_temp_server(device, &projects)
        .await?
        .map_err(ApiError::TempServerNotChosen)?;
    let admin = signed_in.person.account().id();
    info!("Gerät {device} ist als temporärer Server festgelegt, von {admin}");
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<StatusCode, ApiError> {
    check_admin(&signed_in)?;
    state.store.remove_temp_server().await?;
    let admin = signed_in.person.account().id();
    info!("Kein PC ist mehr als temporärer Server festgelegt, von {admin}");
    Ok(StatusCode::NO_CONTENT)
}
