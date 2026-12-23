//! Ein neuer Server bittet Server 1, ihn als Server 2 aufzunehmen.
//!
//! Die Person richtet das auf dem neuen Server ein und weist sich dort mit dem
//! Einmalcode aus. Den Code bekommt Server 1 nie, denn unter einer vertippten
//! Adresse könnte ein Fremder antworten. Stattdessen denkt sich der neue Server für
//! jede Anfrage ein eigenes Geheimnis aus.
//!
//! Stimmt ein Admin auf Server 1 zu, verbinden sich beide wie sonst mit dem
//! Einmalcode, siehe [`super::pairing`]. Dabei tauschen sie ihre Schlüssel aus.

use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::State,
    http::{Method, StatusCode, header::CONTENT_TYPE},
};
use ep_core::{
    CheckNumber, Id, RequestRejected, RequestState, RoleChangeError, SecondServerRequest,
    SecondServerRequests, SetupAlreadyCompleted,
};
use ep_sync::{
    client::BadAddress,
    is_same_address,
    peer::{Hex, PeerFault, normalize_address},
};
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use super::{SecondInfo, check_admin, link::LinkError, pair};
use crate::{
    auth::{Body, SignedIn, random_bytes, random_id},
    error::ApiError,
    server::{AppState, Endpoint},
};

const ASK: &str = "/api/main-servers/requests";
/// So lange darf Server 1 für seine Antwort brauchen. Die Website wartet höchstens
/// 15 Sekunden auf den neuen Server.
const ASK_TIMEOUT: Duration = Duration::from_secs(10);
/// Länger ist keine Adresse, die jemand eintippt.
const MAX_ADDRESS: usize = 255;
/// Mehr liest der neue Server von der Antwort nicht. Die Adresse kann auch zu
/// einem Fremden führen.
const MAX_ANSWER: usize = 4 * 1024;

pub fn endpoints() -> [Endpoint; 5] {
    let post = Method::POST;
    [
        Endpoint::new(post.clone(), ASK, ask),
        Endpoint::new(post.clone(), "/api/main-servers/requests/accept", accept),
        Endpoint::new(post.clone(), "/api/main-servers/requests/decline", decline),
        Endpoint::new(post.clone(), "/api/setup/second", join),
        Endpoint::new(post, "/api/setup/second/cancel", cancel),
    ]
}

/// Was auf Server 1 wartet. Nach einem Neustart fragen die neuen Server von selbst
/// noch einmal.
pub struct Requests {
    start: Instant,
    list: Mutex<SecondServerRequests>,
}

impl Default for Requests {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            list: Mutex::default(),
        }
    }
}

impl Requests {
    fn with<T>(&self, action: impl FnOnce(&mut SecondServerRequests, Duration) -> T) -> T {
        action(&mut lock(&self.list), self.start.elapsed())
    }

    pub fn open(&self) -> Vec<OpenRequest> {
        self.with(|list, now| {
            list.open(now)
                .map(|(id, request)| OpenRequest {
                    id: id.to_string(),
                    address: request.address.clone(),
                    first_address: request.first_address.clone(),
                })
                .collect()
        })
    }

    pub fn clear(&self) {
        self.with(|list, _| list.clear());
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Was der Admin sieht. Die Zahl steht absichtlich nicht dabei: Er muss sie auf dem
/// neuen Server ablesen.
#[derive(Serialize)]
pub struct OpenRequest {
    id: String,
    address: String,
    first_address: String,
}

/// So fragt ein Server den anderen.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    address: String,
    first_address: String,
    secret: Hex<[u8; 32]>,
}

/// Damit antwortet Server 1 und danach auch der neue Server seiner Website.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
enum Answer {
    Waiting { number: String },
    Declined,
}

fn read_address(text: &str) -> Result<String, ApiError> {
    if text.len() > MAX_ADDRESS {
        return Err(BadAddress.into());
    }
    Ok(normalize_address(text)?)
}

/// Auf Server 1, ohne Anmeldung. Der neue Server ruft das immer wieder auf, bis
/// jemand entschieden hat.
async fn ask(
    State(state): State<AppState>,
    Body(question): Body<Question>,
) -> Result<Json<Answer>, ApiError> {
    let request = SecondServerRequest {
        address: read_address(&question.address)?,
        first_address: read_address(&question.first_address)?,
        secret: question.secret.0,
    };
    if is_same_address(&request.address, &request.first_address) {
        return Err(ApiError::OwnAddress);
    }
    if state.store.initial_setup().await?.local_admin().is_none() {
        return Err(ApiError::NoAdminYet);
    }
    let list = state.store.server_list().await?;
    if list.is_some_and(|list| list.second().is_some()) {
        return Err(RoleChangeError::SecondServerExists.into());
    }
    let number = CheckNumber::from_random(u32::from_ne_bytes(random_bytes()));
    let answer = state
        .requests
        .with(|list, now| list.submit(request, random_id(), number, now))?;
    Ok(Json(match answer {
        RequestState::Waiting(number) => Answer::Waiting {
            number: number.to_string(),
        },
        RequestState::Declined => Answer::Declined,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Accepted {
    request: String,
    /// Die Zahl, die der neue Server zeigt.
    number: String,
}

/// Verbindet den neuen Server, wenn ein Admin dessen Zahl abgetippt hat.
async fn accept(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(accepted): Body<Accepted>,
) -> Result<(StatusCode, Json<SecondInfo>), ApiError> {
    check_admin(&signed_in)?;
    let id = read_id(&accepted.request)?;
    let request = state
        .requests
        .with(|list, now| list.check(id, &accepted.number, now).cloned())?;
    let SecondServerRequest {
        address,
        first_address,
        secret,
    } = request;
    let result = pair(&state, signed_in.person, first_address, address, &secret).await;
    if let Err(ApiError::NotConnected(LinkError::Fault(
        PeerFault::WrongCode | PeerFault::AlreadySetUp,
    ))) = result
    {
        // Dort abgebrochen, neu gestartet oder inzwischen anders eingerichtet.
        state.requests.with(|list, _| list.remove(id));
        return Err(RequestRejected::Gone.into());
    }
    result
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclinedRequest {
    request: String,
}

async fn decline(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(declined): Body<DeclinedRequest>,
) -> Result<StatusCode, ApiError> {
    check_admin(&signed_in)?;
    let id = read_id(&declined.request)?;
    state.requests.with(|list, now| list.decline(id, now))?;
    info!("Ein Admin hat die Anfrage eines neuen Servers abgelehnt");
    Ok(StatusCode::NO_CONTENT)
}

fn read_id(text: &str) -> Result<Id, RequestRejected> {
    text.parse().map_err(|_| RequestRejected::Gone)
}

/// Bei welchem Server dieser neue angefragt hat.
#[derive(Default)]
pub struct Joining(Mutex<Option<SecondServerRequest>>);

impl Joining {
    /// Wer das kennt, darf diesen Server als Server 2 verbinden.
    pub fn secret(&self) -> Option<[u8; 32]> {
        lock(&self.0).as_ref().map(|request| request.secret)
    }

    /// Die laufende Anfrage. Mit anderen Adressen beginnt eine neue, und die
    /// bisherige gilt nicht mehr.
    fn request(&self, address: String, first_address: String) -> SecondServerRequest {
        let mut current = lock(&self.0);
        match &*current {
            Some(request)
                if request.address == address && request.first_address == first_address =>
            {
                request.clone()
            }
            _ => {
                let request = SecondServerRequest {
                    address,
                    first_address,
                    secret: random_bytes(),
                };
                *current = Some(request.clone());
                info!("Dieser Server möchte Server 2 werden und fragt Server 1");
                request
            }
        }
    }

    /// `secret` gilt nicht mehr, außer es läuft schon eine andere Anfrage.
    fn forget(&self, secret: &[u8; 32]) {
        lock(&self.0).take_if(|request| request.secret == *secret);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    /// Der Einmalcode dieses neuen Servers.
    code: String,
    first_address: String,
    /// Unter dieser Adresse ist der neue Server selbst erreichbar.
    own_address: String,
}

/// Auf dem neuen Server. Auch dessen Website ruft das immer wieder auf, bis jemand
/// entschieden hat.
async fn join(
    State(state): State<AppState>,
    Body(join): Body<Join>,
) -> Result<Json<Answer>, ApiError> {
    check_new(&state, &join.code).await?;
    let first_address = read_address(&join.first_address)?;
    let own_address = read_address(&join.own_address)?;
    if is_same_address(&first_address, &own_address) {
        return Err(ApiError::OwnAddress);
    }
    let request = state.joining.request(own_address, first_address);
    let answer = ask_first(&state, &request).await?;
    if matches!(answer, Answer::Declined) {
        // Ein neuer Versuch ist eine neue Anfrage.
        state.joining.forget(&request.secret);
    }
    Ok(Json(answer))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {
    code: String,
}

/// Danach kann Server 1 diesen Server nicht mehr verbinden, auch wenn dort noch
/// jemand zustimmt.
async fn cancel(
    State(state): State<AppState>,
    Body(cancel): Body<Cancel>,
) -> Result<StatusCode, ApiError> {
    check_new(&state, &cancel.code).await?;
    if let Some(secret) = state.joining.secret() {
        state.joining.forget(&secret);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Ist dieser Server noch leer, und kennt die Person seinen Einmalcode?
async fn check_new(state: &AppState, code: &str) -> Result<(), ApiError> {
    if state.store.initial_setup().await?.local_admin().is_some()
        || state.store.server_list().await?.is_some()
    {
        return Err(SetupAlreadyCompleted.into());
    }
    if !state.auth.setup_code().matches(code) {
        return Err(ApiError::WrongSetupCode);
    }
    Ok(())
}

async fn ask_first(state: &AppState, request: &SecondServerRequest) -> Result<Answer, ApiError> {
    let url = format!("{}{ASK}", request.first_address);
    let question = Question {
        address: request.address.clone(),
        first_address: request.first_address.clone(),
        secret: Hex(request.secret),
    };
    let question = serde_json::to_vec(&question).map_err(|error| ApiError::internal(&error))?;
    let sent = state
        .deputy
        .http()
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .timeout(ASK_TIMEOUT)
        .body(question)
        .send();
    let mut response = sent.await.map_err(|error| {
        warn!(
            error = &error as &dyn std::error::Error,
            "Server 1 ist für die Anfrage nicht erreichbar"
        );
        refused("Unter der Adresse des ersten Servers antwortet niemand. Bitte prüf sie")
    })?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|_| unexpected(status))? {
        body.extend_from_slice(&part);
        if body.len() > MAX_ANSWER {
            return Err(unexpected(status));
        }
    }
    if status.is_success() {
        return serde_json::from_slice(&body).map_err(|_| unexpected(status));
    }
    #[derive(Deserialize)]
    struct Reason {
        error: String,
    }
    match serde_json::from_slice(&body) {
        Ok(Reason { error }) => Err(refused(&format!("Der erste Server meldet: {error}"))),
        Err(_) => Err(unexpected(status)),
    }
}

fn unexpected(status: StatusCode) -> ApiError {
    debug!(%status, "Server 1 antwortet unverständlich auf die Anfrage");
    refused(
        "Unter der Adresse des ersten Servers antwortet kein Event Planner, der Anfragen kennt. \
         Bitte prüf die Adresse und aktualisiere den ersten Server",
    )
}

fn refused(reason: &str) -> ApiError {
    ApiError::FirstServerRefused(reason.to_owned())
}
