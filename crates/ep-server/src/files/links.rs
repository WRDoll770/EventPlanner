//! Links nach außen anlegen, anzeigen und zurücknehmen.

use std::{cmp::Reverse, collections::HashMap};

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{Method, StatusCode},
    response::IntoResponse,
};
use ep_core::{AccountName, Id, LinkProtection, WallTime};
use ep_store::{FileLink, LinkLock, RevokeError};
use serde::{Deserialize, Serialize};

use super::{EntryQuery, link_visit::page_path};
use crate::{
    auth::{Body, Password, SignedIn, now, random_id, read_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

const LINKS: &str = "/api/files/links";

pub fn endpoints() -> [Endpoint; 3] {
    [
        Endpoint::new(Method::GET, LINKS, list),
        Endpoint::new(Method::POST, LINKS, create),
        Endpoint::new(Method::DELETE, "/api/files/links/{link}", revoke),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewLink {
    #[serde(deserialize_with = "read_id")]
    project: Id,
    #[serde(deserialize_with = "read_id")]
    entry: Id,
    password: Option<Password>,
    #[serde(default)]
    needs_sign_in: bool,
    /// Millisekunden seit 1970. Fehlt, wenn der Link nicht ablaufen soll.
    expires_at: Option<u64>,
}

#[derive(Serialize)]
struct CreatedLink {
    id: String,
    /// Der Teil der Adresse nach dem Servernamen.
    path: String,
}

async fn create(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Body(request): Body<NewLink>,
) -> Result<impl IntoResponse, ApiError> {
    let NewLink {
        project,
        entry,
        password,
        needs_sign_in,
        expires_at,
    } = request;
    // Vor dem Rechnen, damit nicht jedes Konto den Server damit beschäftigen
    // kann. Verbindlich ist die zweite Prüfung beim Speichern.
    let within = state.store.person_within(person, project).await?;
    let files = state.store.project_files(project).await?;
    files.tree.check_link_sharing(within, entry)?;

    let now = now();
    let expires_at = expires_at.map(WallTime::from_unix_millis);
    if expires_at.is_some_and(|end| end <= now) {
        return Err(ApiError::LinkExpiry);
    }
    let lock = match password {
        Some(_) if needs_sign_in => {
            return Err(ApiError::BadBody(StatusCode::UNPROCESSABLE_ENTITY));
        }
        Some(password) if !password.has_valid_link_length() => {
            return Err(ApiError::LinkPasswordLength);
        }
        Some(password) => LinkLock::Password(state.auth.hash(password).await?),
        None if needs_sign_in => LinkLock::SignIn,
        None => LinkLock::Open,
    };
    let link = FileLink {
        id: random_id(),
        project,
        entry,
        secret: random_id(),
        lock,
        expires_at,
        created_by: person.account().id(),
        created_at: now,
    };
    state.store.add_file_link(person, &link).await??;
    let created = CreatedLink {
        id: link.id.to_string(),
        path: page_path(link.secret),
    };
    Ok((StatusCode::CREATED, Json(created)))
}

#[derive(Serialize)]
struct Links {
    /// Darf die fragende Person hier Links anlegen?
    may_change: bool,
    links: Vec<ListedLink>,
}

#[derive(Serialize)]
struct ListedLink {
    /// Adresse und Kennung. Fehlt, wenn die fragende Person diesen Link nicht
    /// zurücknehmen darf. Sonst käme sie über ihn an fremde Dateien.
    #[serde(flatten)]
    access: Option<CreatedLink>,
    protection: &'static str,
    expires_at: Option<u64>,
    is_expired: bool,
    created_at: u64,
    created_by: Option<String>,
    /// Öffnet der Link den Eintrag selbst und nicht einen Ordner darüber?
    is_direct: bool,
    /// Der Ordner, den er öffnet. Fehlt, wenn die fragende Person ihn nicht sehen
    /// darf.
    folder: Option<String>,
}

/// Durch welche Links ist der Eintrag sichtbar? Das erfährt, wer ihn selbst sieht.
async fn list(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<EntryQuery>, QueryRejection>,
) -> Result<Json<Links>, ApiError> {
    let Query(EntryQuery { project, entry }) = query.map_err(|_| ApiError::BadQuery)?;
    let person = state.store.person_within(person, project).await?;
    let (files, mut links) = state.store.project_links(project).await?;
    let tree = files.tree;
    tree.check_person(person, entry)
        .map_err(|_| ApiError::UnknownFile)?;
    links.retain(|link| tree.is_within(entry, link.entry));
    links.sort_by_key(|link| Reverse(link.entry == entry));

    let accounts = state.store.account_names().await?.into_iter();
    let names: HashMap<Id, AccountName> =
        accounts.map(|account| (account.id, account.name)).collect();
    let now = now();
    let links = links.into_iter().map(|link| {
        let is_direct = link.entry == entry;
        let may_change = tree.check_link_sharing(person, link.entry).is_ok();
        let shows_folder = !is_direct && tree.check_person(person, link.entry).is_ok();
        ListedLink {
            access: may_change.then(|| CreatedLink {
                id: link.id.to_string(),
                path: page_path(link.secret),
            }),
            protection: match link.lock.protection() {
                LinkProtection::Open => "open",
                LinkProtection::Password => "password",
                LinkProtection::SignIn => "sign_in",
            },
            expires_at: link.expires_at.map(WallTime::as_unix_millis),
            is_expired: link.expires_at.is_some_and(|end| now >= end),
            created_at: link.created_at.as_unix_millis(),
            created_by: names
                .get(&link.created_by)
                .map(|name| name.as_str().to_owned()),
            is_direct,
            folder: shows_folder.then(|| link.entry.to_string()),
        }
    });
    Ok(Json(Links {
        may_change: tree.check_link_sharing(person, entry).is_ok(),
        links: links.collect(),
    }))
}

/// Wirkt sofort, weil der Server Links bei jeder Anfrage neu liest.
async fn revoke(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Path(link): Path<String>,
) -> Result<StatusCode, ApiError> {
    let link = link.parse().map_err(|_| ApiError::UnknownLink)?;
    let revoked = state.store.revoke_file_link(person, link).await?;
    revoked.map_err(|error| match error {
        RevokeError::UnknownLink => ApiError::UnknownLink,
        RevokeError::Denied(denied) => match denied.into() {
            // Sonst verriete die Antwort, dass es den Link gibt.
            ApiError::UnknownFile => ApiError::UnknownLink,
            error => error,
        },
    })?;
    Ok(StatusCode::NO_CONTENT)
}
