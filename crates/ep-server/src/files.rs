//! Dateien hochladen, herunterladen und für Personen freigeben.
//!
//! Wer einen Eintrag nicht sehen darf, bekommt dieselbe Antwort wie bei einem,
//! den es nicht gibt.

mod cleanup;
mod download;
mod gdtf;
mod lan;
mod link_visit;
mod links;
mod plugins;
mod upload;
mod version_name;

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
    http::{Method, StatusCode},
};
use ep_core::Id;
use ep_store::{FileStoreError, ShareError};
use serde::{Deserialize, Serialize};

use crate::{
    auth::{Body, SignedIn, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

pub use cleanup::{Removed, clean_files, clean_files_regularly};
pub use gdtf::{genuine_files, is_genuine};
pub use lan::LanFiles;
pub use upload::{MAX_PART, Uploads};

const SHARES: &str = "/api/files/shares";

pub fn endpoints() -> Vec<Endpoint> {
    let mut endpoints = vec![
        Endpoint::new(Method::GET, SHARES, list_shares),
        Endpoint::new(Method::PUT, SHARES, change_share),
    ];
    endpoints.extend(download::endpoints());
    endpoints.extend(gdtf::endpoints());
    endpoints.extend(lan::endpoints());
    endpoints.extend(plugins::endpoints());
    endpoints.extend(upload::endpoints());
    endpoints.extend(links::endpoints());
    endpoints.extend(link_visit::endpoints());
    endpoints
}

/// Arbeitet mit der Dateiablage, ohne andere Anfragen aufzuhalten.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileStoreError> + Send + 'static,
) -> Result<T, ApiError> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        // Die Arbeit ist abgestürzt oder der Server wird beendet.
        Err(error) => Err(ApiError::internal(&error)),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryQuery {
    #[serde(deserialize_with = "read_id")]
    project: Id,
    #[serde(deserialize_with = "read_id")]
    entry: Id,
}

#[derive(Serialize)]
struct Shares {
    /// Darf die fragende Person hier Freigaben ändern?
    may_change: bool,
    people: Vec<ListedShare>,
}

#[derive(Serialize)]
struct ListedShare {
    account: String,
    name: String,
    /// Hängt die Freigabe am Eintrag selbst und nicht an einem Ordner darüber?
    is_direct: bool,
    /// Der Ordner, an dem sie hängt. Fehlt, wenn die fragende Person ihn nicht
    /// sehen darf.
    folder: Option<String>,
}

/// Für wen ist der Eintrag freigegeben? Das erfährt, wer ihn selbst sieht.
async fn list_shares(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<EntryQuery>, QueryRejection>,
) -> Result<Json<Shares>, ApiError> {
    let Query(EntryQuery { project, entry }) = query.map_err(|_| ApiError::BadQuery)?;
    let person = state.store.person_within(person, project).await?;
    let tree = state.store.project_files(project).await?.tree;
    tree.check_person(person, entry)
        .map_err(|_| ApiError::UnknownFile)?;
    let names: HashMap<Id, String> = state
        .store
        .accounts()
        .await?
        .into_iter()
        .map(|overview| (overview.account.id(), overview.name.as_str().to_owned()))
        .collect();
    let people = tree
        .person_shares(entry)
        .into_iter()
        .filter_map(|share| {
            let is_direct = share.entry == entry;
            let shows_folder = !is_direct && tree.check_person(person, share.entry).is_ok();
            Some(ListedShare {
                account: share.account.to_string(),
                // Fehlt nur, wenn das Konto gerade eben gelöscht wurde.
                name: names.get(&share.account)?.clone(),
                is_direct,
                folder: shows_folder.then(|| share.entry.to_string()),
            })
        })
        .collect();
    Ok(Json(Shares {
        may_change: tree.check_sharing(person, entry).is_ok(),
        people,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareRequest {
    #[serde(deserialize_with = "read_id")]
    project: Id,
    #[serde(deserialize_with = "read_id")]
    entry: Id,
    #[serde(deserialize_with = "read_id")]
    account: Id,
    enabled: bool,
}

/// Wirkt sofort, weil der Server Freigaben bei jeder Anfrage neu liest.
async fn change_share(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Body(request): Body<ShareRequest>,
) -> Result<StatusCode, ApiError> {
    let ShareRequest {
        project,
        entry,
        account,
        enabled,
    } = request;
    state
        .store
        .change_share(person, project, entry, account, enabled)
        .await?
        .map_err(|error| match error {
            ShareError::Denied(denied) => denied.into(),
            ShareError::UnknownAccount => ApiError::UnknownAccount,
        })?;
    state.sync.shares_changed().await;
    Ok(StatusCode::NO_CONTENT)
}
