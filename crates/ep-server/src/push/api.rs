use axum::{
    Json,
    extract::State,
    http::{Method, StatusCode},
};
use serde::{Deserialize, Serialize};
use tracing::{error, info};

use crate::{
    auth::{Admin, Body, SignedIn},
    error::ApiError,
    server::{AppState, Endpoint},
};

const PATH: &str = "/api/push";
const ALLOWED_PATH: &str = "/api/push/allowed";

pub fn endpoints() -> [Endpoint; 4] {
    [
        Endpoint::new(Method::GET, PATH, show),
        Endpoint::new(Method::PUT, PATH, subscribe),
        Endpoint::new(Method::DELETE, PATH, unsubscribe),
        Endpoint::new(Method::PUT, ALLOWED_PATH, allow),
    ]
}

#[derive(Serialize)]
struct Shown {
    /// `false`, wenn ein Admin es für alle abgeschaltet hat.
    allowed: bool,
    /// Der öffentliche Schlüssel, mit dem der Browser sich beim Push-Dienst anmeldet.
    key: Option<String>,
    /// Die Adresse, die für diese Anmeldung eingetragen ist.
    endpoint: Option<String>,
}

async fn show(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<Shown>, ApiError> {
    let saved = state.store.push_state(signed_in.session()).await?;
    let key = if saved.allowed {
        super::public_key(&state).await.unwrap_or_else(|error| {
            error!(error = &*error as &dyn std::error::Error, "Push-Dienst");
            None
        })
    } else {
        None
    };
    Ok(Json(Shown {
        allowed: saved.allowed,
        key,
        endpoint: saved.endpoint,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    endpoint: String,
}

async fn subscribe(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(Subscription { endpoint }): Body<Subscription>,
) -> Result<StatusCode, ApiError> {
    let endpoint = state.push.services.parse(&endpoint);
    let endpoint = endpoint.ok_or(ApiError::UnknownPushService)?;
    let store = &state.store;
    let is_saved = store
        .subscribe_to_push(signed_in.session(), endpoint.as_str())
        .await?;
    if is_saved {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::PushNotAllowed)
    }
}

async fn unsubscribe(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<StatusCode, ApiError> {
    let session = signed_in.session();
    state.store.unsubscribe_from_push(session).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allowed {
    allowed: bool,
}

async fn allow(
    State(state): State<AppState>,
    _: Admin,
    Body(Allowed { allowed }): Body<Allowed>,
) -> Result<StatusCode, ApiError> {
    state.store.allow_push(allowed).await?;
    info!(
        allowed,
        "Benachrichtigungen über den Push-Dienst sind umgestellt"
    );
    Ok(StatusCode::NO_CONTENT)
}
