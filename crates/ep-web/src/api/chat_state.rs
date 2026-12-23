//! Gelesene und stumme Chats der angemeldeten Person.

use ep_core::ChatState;
use js_sys::{Object, Reflect};
use wasm_bindgen::JsValue;

use super::{ApiError, field, send, text};

/// Schickt, was sich hier geändert hat, und liefert die Version des Servers und den
/// Stand dazu. Der fehlt, wenn es noch der mit der Version `known` ist.
pub async fn exchange(
    known: Option<&str>,
    news: Option<&ChatState>,
) -> Result<(String, Option<ChatState>), ApiError> {
    let unreachable = |_: JsValue| ApiError::Unreachable;
    let state = match news {
        None => JsValue::NULL,
        Some(ChatState { read, muted }) => {
            let state = Object::new();
            for (name, value) in [("read", read.to_string()), ("muted", muted.to_string())] {
                Reflect::set(&state, &name.into(), &value.into()).map_err(unreachable)?;
            }
            state.into()
        }
    };
    let known = known.map_or(JsValue::NULL, JsValue::from);
    let body = [("known", known), ("state", state)];
    let answer = send("PUT", "api/chat/state", &body).await?;
    let version = text(&answer, "version").ok_or(ApiError::Unreachable)?;
    let state = match field(&answer, "state") {
        None => None,
        Some(state) if state.is_null() => None,
        Some(state) => Some(read_state(&state).ok_or(ApiError::Unreachable)?),
    };
    Ok((version, state))
}

fn read_state(state: &JsValue) -> Option<ChatState> {
    Some(ChatState {
        read: text(state, "read")?.parse().ok()?,
        muted: text(state, "muted")?.parse().ok()?,
    })
}
