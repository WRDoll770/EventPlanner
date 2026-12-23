//! Gleicht zwischen den Geräten einer Person ab, was sie im Chat gelesen und
//! stummgeschaltet hat. Andere erfahren davon nichts, auch kein Admin.

use axum::{Json, extract::State, http::Method};
use ep_core::{ChatState, Mutes, ReadMarks};
use ep_store::ContentHash;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::{
    auth::{Body, SignedIn, now},
    error::ApiError,
    server::{AppState, Endpoint},
};

pub const PATH: &str = "/api/chat/state";

/// Nur eine Adresse zum Schreiben. Springt Server 2 ein, lehnt er sie ab. Er weiß
/// nicht, was gelesen ist, und dürfte es deshalb auch nicht behaupten.
pub fn endpoint() -> Endpoint {
    Endpoint::new(Method::PUT, PATH, exchange)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FromDevice {
    /// Die Version, die das Gerät schon hat.
    known: Option<String>,
    /// Fehlt, wenn sich auf dem Gerät nichts geändert hat.
    state: Option<StateText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateText {
    #[serde(deserialize_with = "parse")]
    read: ReadMarks,
    #[serde(deserialize_with = "parse")]
    muted: Mutes,
}

#[derive(Serialize)]
struct Answer {
    version: String,
    /// Fehlt, wenn das Gerät diese Version schon hat.
    state: Option<AnswerState>,
}

#[derive(Serialize)]
struct AnswerState {
    read: String,
    muted: String,
}

async fn exchange(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(FromDevice { known, state: sent }): Body<FromDevice>,
) -> Result<Json<Answer>, ApiError> {
    let account = signed_in.person.account().id();
    let merged = match sent {
        None => state.store.chat_state(account).await?,
        Some(StateText { read, muted }) => {
            let from_device = ChatState { read, muted };
            state
                .store
                .merge_chat_state(account, &from_device, now())
                .await?
        }
    };
    let (read, muted) = (merged.read.to_string(), merged.muted.to_string());
    let version = ContentHash::of(format!("{read}\n\n{muted}").as_bytes()).to_string();
    let is_new = known.as_ref() != Some(&version);
    Ok(Json(Answer {
        version,
        state: is_new.then_some(AnswerState { read, muted }),
    }))
}

fn parse<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: std::str::FromStr<Err: std::fmt::Display>,
{
    String::deserialize(deserializer)?
        .parse()
        .map_err(D::Error::custom)
}
