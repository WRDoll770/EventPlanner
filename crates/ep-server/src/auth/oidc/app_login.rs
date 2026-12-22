//! Anmeldung für die Desktop-App, im normalen Browser des Systems.
//!
//! Die App öffnet [`start`] und lauscht so lange auf dem eigenen Rechner. Nach der
//! Anmeldung schickt der Server den Browser mit einem Einmalcode dorthin. Den
//! tauscht die App in [`redeem`] gegen ihre Sitzung. Dafür braucht sie ein
//! Geheimnis, von dem unterwegs nur die Prüfsumme zu sehen ist, wie bei PKCE.
//!
//! Der Code geht nur an den Rechner, an dem sich die Person anmeldet. Schickt ihr
//! jemand einen eigenen Link, bekommt er deshalb nichts zurück.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use axum::{
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
};
use ep_store::TokenHash;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{VerifiedLogin, start_session};
use crate::{
    auth::{
        Body, set_cookie,
        token::{AppReturn, LoginAttempt, hex, parse_hex, random_bytes},
    },
    error::{ApiError, PageError},
    server::AppState,
};

/// Die App löst den Code sofort ein.
const CODE_LIFETIME: Duration = Duration::from_secs(60);

/// Gelungene Anmeldungen, die ihre App noch nicht abgeholt hat.
///
/// Nur im Speicher: Startet der Server dazwischen neu, meldet sich die Person noch
/// einmal an. Hierher kommt nur, wer sich beim Anbieter ausgewiesen hat.
#[derive(Default)]
pub struct AppLogins(Mutex<HashMap<TokenHash, Waiting>>);

struct Waiting {
    /// Prüfsumme des Geheimnisses, das nur die App kennt.
    challenge: TokenHash,
    login: VerifiedLogin,
    valid_until: Instant,
}

impl AppLogins {
    /// Liefert den Einmalcode.
    pub(super) fn add(&self, challenge: TokenHash, login: VerifiedLogin, now: Instant) -> String {
        let code = hex(&random_bytes::<32>());
        let waiting = Waiting {
            challenge,
            login,
            valid_until: now + CODE_LIFETIME,
        };
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, waiting| now < waiting.valid_until);
        all.insert(hash(&code), waiting);
        code
    }

    /// Jeder Code geht nur einmal, auch mit falschem Geheimnis. Sonst könnte, wer
    /// ihn abfängt, in Ruhe weiterprobieren.
    pub(super) fn take(&self, code: &str, secret: &str, now: Instant) -> Option<VerifiedLogin> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = all.remove(&hash(code))?;
        // Vergleicht Prüfsummen. Die Dauer verrät so nichts über das Geheimnis.
        let is_valid = now < waiting.valid_until && hash(secret) == waiting.challenge;
        is_valid.then_some(waiting.login)
    }
}

fn hash(text: &str) -> TokenHash {
    Sha256::digest(text).into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequest {
    /// Hier lauscht die App auf `127.0.0.1`.
    port: u16,
    /// Daran erkennt die App ihren eigenen Versuch wieder, 64 Hexziffern.
    state: String,
    /// SHA-256 des Geheimnisses, 64 Hexziffern.
    challenge: String,
}

impl StartRequest {
    fn read(&self) -> Option<AppReturn> {
        Some(AppReturn {
            port: self.port,
            state: parse_hex(&self.state)?,
            challenge: parse_hex(&self.challenge)?,
        })
    }
}

/// Schickt den Browser zum Anbieter. Anders als bei der Website bekommt danach die
/// App die Sitzung und nicht der Browser.
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<StartRequest>, QueryRejection>,
) -> Result<impl IntoResponse, PageError> {
    let Query(request) = query.map_err(|_| ApiError::BadQuery)?;
    let app = request.read().ok_or(ApiError::BadQuery)?;
    Ok(super::begin(&state, &headers, LoginAttempt::for_app(&app)).await?)
}

/// Schickt den Browser mit dem Einmalcode zur App auf demselben Rechner.
pub(super) fn return_to_app(logins: &AppLogins, app: &AppReturn, login: VerifiedLogin) -> Redirect {
    let code = logins.add(app.challenge, login, Instant::now());
    // Ziel ist immer der eigene Rechner. So führt die Adresse nie zu einer fremden
    // Website, egal was in der Anfrage stand.
    let (port, state) = (app.port, hex(&app.state));
    Redirect::to(&format!(
        "http://127.0.0.1:{port}/?state={state}&code={code}"
    ))
}

/// Hat bewusst kein `Debug`, damit nichts davon in einem Protokoll landet.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedeemRequest {
    code: String,
    secret: String,
}

/// Tauscht den Einmalcode gegen eine Sitzung.
pub async fn redeem(
    State(state): State<AppState>,
    Body(request): Body<RedeemRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let login = state
        .auth
        .app_logins
        .take(&request.code, &request.secret, Instant::now())
        .ok_or(ApiError::OidcAttemptMissing)?;
    let token = start_session(&state, &login).await?;
    Ok((StatusCode::NO_CONTENT, set_cookie(token.cookie())))
}
