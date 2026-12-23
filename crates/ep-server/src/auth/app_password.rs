//! App-Passwörter für Kalender-Apps. Sie öffnen nur den Kalender.

use std::sync::PoisonError;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header::AUTHORIZATION},
    response::IntoResponse,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use ep_core::{AccountName, Id, Person, WallTime};
use ep_store::{AppPassword, LoginSource};
use serde::{Deserialize, Serialize};

use super::{
    Body, SESSION_LIFETIME, SignedIn, now,
    token::{hash_typed, in_groups, random_characters},
};
use crate::{
    error::ApiError,
    server::{AppState, Endpoint},
};

const MAX_LABEL_CHARS: usize = 64;

pub fn endpoints() -> [Endpoint; 3] {
    [
        Endpoint::new(Method::GET, "/api/app-passwords", list),
        Endpoint::new(Method::POST, "/api/app-passwords", create),
        Endpoint::new(Method::DELETE, "/api/app-passwords/{user}", revoke),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    label: String,
}

/// Hat bewusst kein `Debug`, damit das Passwort in keinem Protokoll landet.
#[derive(Serialize)]
struct Created {
    user: String,
    /// Steht nur in dieser Antwort. Danach kennt es der Server nicht mehr.
    password: String,
}

#[derive(Serialize)]
struct Info {
    user: String,
    label: String,
    /// Millisekunden seit 1970.
    created_at: u64,
}

async fn list(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<Json<Vec<Info>>, ApiError> {
    let account = signed_in.person.account().id();
    let passwords = state.store.app_passwords(account).await?;
    let infos = passwords.into_iter().map(|password| Info {
        user: password.user_name,
        label: password.label,
        created_at: password.created_at.as_unix_millis(),
    });
    Ok(Json(infos.collect()))
}

async fn create(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<CreateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let label = request.label.trim();
    if label.is_empty() || label.chars().count() > MAX_LABEL_CHARS {
        return Err(ApiError::AppPasswordLabel);
    }
    // Jedes App-Passwort hat einen eigenen Benutzernamen. Namen von Konten sind
    // über Keycloak nicht eindeutig und können Umlaute enthalten, mit denen
    // manche Kalender-Apps nicht zurechtkommen. Außerdem bremst so eine App mit
    // einem widerrufenen Passwort nicht die anderen Geräte der Person aus.
    let number = String::from_utf8_lossy(&random_characters::<8>()).to_lowercase();
    let password = AppPassword {
        user_name: format!("kalender-{number}"),
        label: label.to_owned(),
        created_at: now(),
    };
    let secret = in_groups(&random_characters::<20>());
    let account = signed_in.person.account().id();
    state
        .store
        .create_app_password(account, &password, &hash_typed(&secret))
        .await?;
    let created = Created {
        user: password.user_name,
        password: secret,
    };
    Ok((StatusCode::CREATED, Json(created)))
}

async fn revoke(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Path(user): Path<String>,
) -> Result<StatusCode, ApiError> {
    let account = signed_in.person.account().id();
    if state.store.revoke_app_password(account, &user).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::UnknownAppPassword)
    }
}

/// Wer sich mit einem App-Passwort oder einem Kalender-Link ausgewiesen hat.
///
/// Das ist bewusst nicht [`SignedIn`]: Damit kommt man nur an den Kalender.
pub struct CalendarLogin {
    pub person: Person,
    pub name: AccountName,
}

impl CalendarLogin {
    /// Prüft Benutzername und App-Passwort bei jeder Anfrage neu in der
    /// Datenbank. Widerrufene gelten deshalb sofort nicht mehr.
    pub async fn check(state: &AppState, headers: &HeaderMap) -> Result<Self, ApiError> {
        let (user, password) = credentials(headers).ok_or(ApiError::NotSignedIn)?;
        let user = AccountName::new(&user).map_err(|_| ApiError::WrongLogin)?;
        let owner = state
            .store
            .app_password_owner(&user.key(), confirmed_after())
            .await?;
        let owner = match owner {
            Some(owner) if is_shut_out(state, &owner.source).await => None,
            owner => owner,
        };
        let hash = hash_typed(&password);

        // Zählen und Vergleichen in einem Zug. Kalender-Apps schicken viele
        // Anfragen gleichzeitig, die sonst als Fehlversuche gälten.
        let owner = {
            let mut throttle = state
                .auth
                .calendar_throttle
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            throttle.begin(&user, now())?;
            let owner = owner
                .filter(|owner| owner.password_hash == hash)
                .ok_or(ApiError::WrongLogin)?;
            throttle.succeeded(&user);
            owner
        };
        Ok(Self {
            person: person(state, owner.account, &owner.source).await?,
            name: owner.name,
        })
    }
}

/// Ohne Bestätigung vom Anmeldedienst seit diesem Zeitpunkt öffnet sich kein
/// Kalender mehr. Er gilt damit so lange wie eine Sitzung.
pub fn confirmed_after() -> WallTime {
    let lifetime = SESSION_LIFETIME.as_millis() as u64;
    WallTime::from_unix_millis(now().as_unix_millis().saturating_sub(lifetime))
}

/// Die Person mit ihren jetzigen Rechten. Ist der Anmeldedienst abgeschaltet oder
/// ein anderer, zählt die gemerkte Adminrolle nicht.
pub async fn person(state: &AppState, id: Id, source: &LoginSource) -> Result<Person, ApiError> {
    let account = state.store.account(id).await?;
    let LoginSource::Oidc {
        issuer,
        access_role,
        admin_role,
    } = source
    else {
        let setup = state.store.initial_setup().await?;
        return Ok(Person::from_local_login(account, &setup));
    };
    let oidc = state.auth.oidc.active().await;
    let person = oidc.and_then(|oidc| {
        oidc.person(
            account,
            issuer,
            access_role.as_deref(),
            admin_role.as_deref(),
        )
    });
    Ok(person.unwrap_or_else(|| Person::from_keycloak_login(account, None)))
}

/// Fehlt dem Konto die Rolle, die der Anmeldedienst jetzt verlangt? Ist er
/// abgeschaltet oder ein anderer, gilt nur die Frist seit der letzten Bestätigung.
pub async fn is_shut_out(state: &AppState, source: &LoginSource) -> bool {
    let LoginSource::Oidc {
        issuer,
        access_role,
        admin_role,
    } = source
    else {
        return false;
    };
    state.auth.oidc.active().await.is_some_and(|oidc| {
        oidc.is_issuer(issuer) && !oidc.allows_login(access_role.as_deref(), admin_role.as_deref())
    })
}

/// Benutzername und Passwort aus `Authorization: Basic …`.
fn credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let (scheme, encoded) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = BASE64_STANDARD.decode(encoded.trim()).ok()?;
    let (user, password) = str::from_utf8(&decoded).ok()?.split_once(':')?;
    Some((user.to_owned(), password.to_owned()))
}
