//! Spricht mit der Desktop-App (`ep-app`), in deren Fenster die Seite läuft.

use ep_core::{Action, History, ObjectRef};
use ep_json::{Answer, WriteRequest};
use js_sys::{Function, JSON, Object, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{Snapshot, StoreError};

/// Läuft die Seite in der Desktop-App statt im Browser?
pub fn is_desktop_app() -> bool {
    api().is_some()
}

/// Was Tauri der Seite zum Aufrufen der App bereitstellt.
fn api() -> Option<JsValue> {
    let window = web_sys::window()?;
    let tauri = Reflect::get(&window, &"__TAURI__".into()).ok()?;
    let core = Reflect::get(&tauri, &"core".into()).ok()?;
    (!core.is_undefined()).then_some(core)
}

pub async fn load() -> Result<Snapshot, StoreError> {
    snapshot(call("load", &Object::new()).await?)
}

pub async fn write<E>(
    plan: impl Fn(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
) -> Result<Result<Snapshot, E>, StoreError> {
    let mut known = load().await?;
    loop {
        let actions = match plan(&known.history) {
            Ok(actions) => actions,
            Err(error) => return Ok(Err(error)),
        };
        let request = WriteRequest::new(&known.history, &actions);
        let request = serde_json::to_string(&request)
            .map_err(|error| StoreError::App(error.to_string()))?;
        let arguments = Object::new();
        Reflect::set(&arguments, &"request".into(), &JSON::parse(&request)?)?;
        let answer = call("write", &arguments).await?;
        let is_done = answer.done;
        known = snapshot(answer)?;
        if is_done {
            return Ok(Ok(known));
        }
    }
}

fn snapshot(answer: Answer) -> Result<Snapshot, StoreError> {
    Snapshot::decode(answer.entries.into_iter().map(Some))
}

async fn call(command: &str, arguments: &Object) -> Result<Answer, StoreError> {
    let api = api().ok_or(StoreError::Unavailable)?;
    let invoke: Function = Reflect::get(&api, &"invoke".into())?.unchecked_into();
    let answer: Promise = invoke
        .call2(&api, &command.into(), arguments)?
        .unchecked_into();
    let answer = JsFuture::from(answer).await.map_err(|error| {
        StoreError::App(error.as_string().unwrap_or_else(|| format!("{error:?}")))
    })?;
    let answer = String::from(JSON::stringify(&answer)?);
    serde_json::from_str(&answer).map_err(|error| StoreError::App(error.to_string()))
}
