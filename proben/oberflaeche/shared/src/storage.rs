//! Kleinster nötiger Zugriff auf IndexedDB. Fehler gehen immer an den Aufrufer,
//! damit die Oberfläche sie anzeigen kann.

use js_sys::{Array, Object, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    IdbDatabase, IdbObjectStoreParameters, IdbRequest, IdbTransaction, IdbTransactionMode,
};

use crate::Project;

const DB_NAME: &str = "probe";
const STORE: &str = "projects";

/// Liest alle gespeicherten Projekte.
pub async fn load() -> Result<Vec<Project>, String> {
    let db = open().await.map_err(message)?;
    let result = async {
        let tx = db.transaction_with_str(STORE)?;
        request_done(&tx.object_store(STORE)?.get_all()?).await
    }
    .await;
    db.close();
    let rows: Array = result.map_err(message)?.unchecked_into();
    rows.iter().map(|row| from_js(&row)).collect()
}

/// Speichert ein neues Projekt. Erst nach `Ok` ist es wirklich gesichert.
pub async fn save(title: String, location: String) -> Result<Project, String> {
    let db = open().await.map_err(message)?;
    let result = async {
        let row = Object::new();
        Reflect::set(&row, &"title".into(), &title.as_str().into())?;
        Reflect::set(&row, &"location".into(), &location.as_str().into())?;
        let tx = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)?;
        let done = transaction_done(&tx);
        let request = tx.object_store(STORE)?.add(&row)?;
        JsFuture::from(done).await?;
        request.result()
    }
    .await;
    db.close();
    let id = result
        .map_err(message)?
        .as_f64()
        .ok_or("Unerwartete Projektnummer")? as u32;
    Ok(Project {
        id,
        title,
        location,
    })
}

async fn open() -> Result<IdbDatabase, JsValue> {
    let factory = web_sys::window()
        .ok_or("Kein Browserfenster")?
        .indexed_db()?
        .ok_or("Dieser Browser kann nichts speichern")?;
    let request = factory.open_with_u32(DB_NAME, 1)?;
    let for_upgrade = request.clone();
    let on_upgrade = Closure::once_into_js(move || {
        let db: IdbDatabase = for_upgrade.result().unwrap().unchecked_into();
        let options = IdbObjectStoreParameters::new();
        options.set_key_path(&"id".into());
        options.set_auto_increment(true);
        db.create_object_store_with_optional_parameters(STORE, &options)
            .unwrap();
    });
    request.set_onupgradeneeded(Some(on_upgrade.unchecked_ref()));
    Ok(request_done(&request).await?.unchecked_into())
}

async fn request_done(request: &IdbRequest) -> Result<JsValue, JsValue> {
    let promise = Promise::new(&mut |resolve, reject| {
        request.set_onsuccess(Some(&resolve));
        request.set_onerror(Some(&reject));
    });
    JsFuture::from(promise).await?;
    request.result()
}

fn transaction_done(tx: &IdbTransaction) -> Promise {
    Promise::new(&mut |resolve, reject| {
        tx.set_oncomplete(Some(&resolve));
        tx.set_onerror(Some(&reject));
        tx.set_onabort(Some(&reject));
    })
}

fn from_js(row: &JsValue) -> Result<Project, String> {
    let text = |key: &str| {
        Reflect::get(row, &key.into())
            .ok()
            .and_then(|value| value.as_string())
            .ok_or_else(|| format!("Feld „{key}“ fehlt"))
    };
    let id = Reflect::get(row, &"id".into())
        .ok()
        .and_then(|value| value.as_f64())
        .ok_or("Feld „id“ fehlt")? as u32;
    Ok(Project {
        id,
        title: text("title")?,
        location: text("location")?,
    })
}

fn message(error: JsValue) -> String {
    let from_event = Reflect::get(&error, &"target".into())
        .and_then(|target| Reflect::get(&target, &"error".into()))
        .unwrap_or(JsValue::UNDEFINED);
    [error, from_event]
        .iter()
        .find_map(|value| {
            value.as_string().or_else(|| {
                value
                    .dyn_ref::<web_sys::DomException>()
                    .map(web_sys::DomException::message)
            })
        })
        .unwrap_or_else(|| "Unbekannter Fehler".into())
}
