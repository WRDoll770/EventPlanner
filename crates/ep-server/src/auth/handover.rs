//! Übergibt die Anmeldung im Browser an den anderen Hauptserver.
//!
//! Das Cookie der Sitzung gilt mit Absicht nur für die Adresse eines Servers. Die
//! Sitzung selbst kennen beide. Damit die Website ohne neue Anmeldung wechseln kann,
//! holt sie bei einem Server einen Einmalcode ([`offer`]) und löst ihn über die
//! Adresse des anderen ein ([`accept`]). Dort setzt der Browser dasselbe Cookie.
//!
//! Ein Cookie für die ganze Domain bekäme jeder Dienst darunter. Hier sieht die
//! Seite nur einen Code, der einmal und höchstens eine Minute lang geht.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use ep_store::TokenHash;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Body, SignedIn, set_cookie,
    token::{SessionToken, hex, random_bytes},
};
use crate::{error::ApiError, server::AppState};

/// Die Seite löst den Code sofort ein.
const CODE_LIFETIME: Duration = Duration::from_secs(60);

/// Ausgegebene Codes, nur im Speicher von Server 1. Server 2 leitet beide Anfragen
/// weiter.
#[derive(Default)]
pub struct Handovers(Mutex<HashMap<TokenHash, Waiting>>);

struct Waiting {
    token: SessionToken,
    valid_until: Instant,
}

impl Handovers {
    fn add(&self, token: SessionToken, now: Instant) -> String {
        let code = hex(&random_bytes::<32>());
        let session = token.hash();
        let waiting = Waiting {
            token,
            valid_until: now + CODE_LIFETIME,
        };
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Je Sitzung nur einer. So kann niemand den Speicher füllen.
        all.retain(|_, waiting| now < waiting.valid_until && waiting.token.hash() != session);
        all.insert(hash(&code), waiting);
        code
    }

    fn take(&self, code: &str, now: Instant) -> Option<SessionToken> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = all.remove(&hash(code))?;
        (now < waiting.valid_until).then_some(waiting.token)
    }
}

fn hash(code: &str) -> TokenHash {
    Sha256::digest(code).into()
}

/// Hat wie [`AcceptRequest`] bewusst kein `Debug`, damit der Code in keinem
/// Protokoll landet.
#[derive(Serialize)]
pub struct Offer {
    code: String,
}

pub async fn offer(
    State(state): State<AppState>,
    _signed_in: SignedIn,
    headers: HeaderMap,
) -> Result<Json<Offer>, ApiError> {
    let token = SessionToken::from_request(&headers).ok_or(ApiError::NotSignedIn)?;
    let code = state.auth.handovers.add(token, Instant::now());
    Ok(Json(Offer { code }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptRequest {
    code: String,
}

pub async fn accept(
    State(state): State<AppState>,
    Body(request): Body<AcceptRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let token = state.auth.handovers.take(&request.code, Instant::now());
    let token = token.ok_or(ApiError::HandoverMissing)?;
    Ok((StatusCode::NO_CONTENT, set_cookie(token.cookie())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_works_once_and_only_for_a_short_time() {
        let handovers = Handovers::default();
        let now = Instant::now();
        let token = SessionToken::generate();
        let session = token.hash();
        let code = handovers.add(token, now);
        assert!(handovers.take("falsch", now).is_none());
        let taken = handovers.take(&code, now + CODE_LIFETIME / 2).unwrap();
        assert_eq!(taken.hash(), session);
        assert!(handovers.take(&code, now).is_none());

        let code = handovers.add(taken, now);
        assert!(handovers.take(&code, now + CODE_LIFETIME).is_none());
    }

    #[test]
    fn new_code_replaces_the_old_one_of_the_same_session() {
        let handovers = Handovers::default();
        let now = Instant::now();
        let mut headers = HeaderMap::new();
        let cookie = SessionToken::generate().cookie();
        let pair = cookie.to_str().unwrap().split(';').next().unwrap();
        headers.insert("cookie", pair.parse().unwrap());
        let same = || SessionToken::from_request(&headers).unwrap();
        let old = handovers.add(same(), now);
        let other = handovers.add(SessionToken::generate(), now);
        let new = handovers.add(same(), now);
        assert!(handovers.take(&old, now).is_none());
        assert!(handovers.take(&new, now).is_some());
        assert!(handovers.take(&other, now).is_some());
    }
}
