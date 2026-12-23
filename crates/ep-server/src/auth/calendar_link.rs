//! Der persönliche Link, über den eine Kalender-App die Projekte abonniert.
//!
//! Er gilt ohne Anmeldung, öffnet aber nur den Kalender und nur zum Lesen.

use axum::{
    Json,
    extract::{Path, State},
    http::{
        HeaderMap, Method, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH},
    },
    response::{IntoResponse, Response},
};
use serde::Serialize;

use super::{
    CalendarLogin, SignedIn,
    app_password::{confirmed_after, is_shut_out, person},
    now,
    token::{hash_typed, random_characters},
};
use crate::{
    caldav::{self, is_protected},
    error::ApiError,
    server::{AppState, Endpoint},
};

pub fn endpoints() -> [Endpoint; 4] {
    const LINK: &str = "/api/calendar-link";
    [
        Endpoint::new(Method::GET, LINK, show),
        Endpoint::new(Method::POST, LINK, create),
        Endpoint::new(Method::DELETE, LINK, remove),
        Endpoint::new(Method::GET, "/calendar/{file}", read),
    ]
}

#[derive(Serialize)]
struct Info {
    /// Millisekunden seit 1970. Fehlt, wenn es keinen Link gibt.
    created_at: Option<u64>,
}

/// Hat bewusst kein `Debug`, damit der Link in keinem Protokoll landet.
#[derive(Serialize)]
struct Created {
    /// Steht nur in dieser Antwort. Danach kennt ihn der Server nicht mehr.
    path: String,
}

async fn show(State(state): State<AppState>, signed_in: SignedIn) -> Result<Json<Info>, ApiError> {
    let account = signed_in.person.account().id();
    let created_at = state.store.calendar_link(account).await?;
    Ok(Json(Info {
        created_at: created_at.map(|time| time.as_unix_millis()),
    }))
}

/// Legt den Link an oder erneuert ihn. Der alte gilt dann sofort nicht mehr.
async fn create(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<impl IntoResponse, ApiError> {
    // 32 Zeichen aus 32 sind 160 Bit. Durchprobieren ist damit aussichtslos.
    let secret = String::from_utf8_lossy(&random_characters::<32>()).to_lowercase();
    let account = signed_in.person.account().id();
    let store = &state.store;
    store
        .set_calendar_link(account, &hash_typed(&secret), now())
        .await?;
    let path = format!("/calendar/{secret}.ics");
    Ok((StatusCode::CREATED, Json(Created { path })))
}

async fn remove(
    State(state): State<AppState>,
    signed_in: SignedIn,
) -> Result<StatusCode, ApiError> {
    let account = signed_in.person.account().id();
    state.store.remove_calendar_link(account).await?;
    Ok(StatusCode::NO_CONTENT)
}

impl CalendarLogin {
    /// Fragt bei jedem Abruf neu in der Datenbank. `None` bei falschen, ersetzten
    /// und abgeschalteten Links und wenn das Konto nicht mehr gilt.
    async fn from_link(state: &AppState, secret: &str) -> Result<Option<Self>, ApiError> {
        let owner = state
            .store
            .calendar_link_owner(&hash_typed(secret), confirmed_after())
            .await?;
        Ok(match owner {
            Some(owner) if !is_shut_out(state, &owner.source).await => Some(Self {
                person: person(state, owner.account, &owner.source).await?,
                name: owner.name,
            }),
            _ => None,
        })
    }
}

async fn read(
    State(state): State<AppState>,
    Path(file): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !is_protected(&headers) {
        let text = "Den Kalender gibt es nur über HTTPS. Läuft ein Proxy vor dem Server, muss \
                    er X-Forwarded-Proto mitschicken\n";
        return Ok((StatusCode::FORBIDDEN, text).into_response());
    }
    let login = match file.strip_suffix(".ics") {
        Some(secret) => CalendarLogin::from_link(&state, secret).await?,
        None => None,
    };
    let Some(login) = login else {
        let text = "Diesen Kalender gibt es nicht mehr\n";
        return Ok((StatusCode::NOT_FOUND, text).into_response());
    };
    let calendar = caldav::subscription(&state.store, login).await?;
    let etag = format!("\"{}\"", caldav::checksum(&calendar));
    // Eine App darf ihn behalten, muss aber jedes Mal fragen, ob er noch stimmt.
    let caching = [
        (ETAG, etag.clone()),
        (CACHE_CONTROL, "private, no-cache".to_owned()),
    ];
    let is_known = headers.get_all(IF_NONE_MATCH).iter().any(|known| {
        // Proxys, die komprimieren, machen aus der Angabe eine schwache.
        let mut tags = known.to_str().unwrap_or_default().split(',');
        tags.any(|tag| tag.trim().trim_start_matches("W/") == etag)
    });
    if is_known {
        return Ok((StatusCode::NOT_MODIFIED, caching).into_response());
    }
    let kind = [(CONTENT_TYPE, caldav::ICAL_TYPE)];
    Ok((kind, caching, calendar).into_response())
}
