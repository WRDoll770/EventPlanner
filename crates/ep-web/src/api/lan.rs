//! Anfragen an den temporären Server, von dem diese Seite im lokalen Netz stammt.

use ep_web_store::lan::{LAN_API, LanAnswer};
use js_sys::JSON;
use wasm_bindgen::JsValue;

use super::{ApiError, send};

/// Wartet ein paar Sekunden, ob sich seit der Nummer `seen` etwas geändert hat. Bei
/// 0 kommt die Antwort sofort.
pub async fn look(seen: u64) -> Result<LanAnswer, ApiError> {
    read(&send("GET", &format!("{LAN_API}?seen={seen}"), &[]).await?)
}

/// Bittet darum, mitlesen zu dürfen. Der Browser merkt sich dabei ein Cookie.
pub async fn ask(name: &str) -> Result<LanAnswer, ApiError> {
    read(&send("POST", LAN_API, &[("name", name.into())]).await?)
}

fn read(answer: &JsValue) -> Result<LanAnswer, ApiError> {
    let text = JSON::stringify(answer).map_err(|_| ApiError::Unreachable)?;
    LanAnswer::from_json(&String::from(text)).ok_or(ApiError::Unreachable)
}
