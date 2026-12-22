//! Kleinster nötiger Zugriff auf IndexedDB.

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbObjectStoreParameters, IdbRequest, IdbTransaction};

use crate::StoreError;

const NAME: &str = "event-planner";
const VERSION: u32 = 1;
/// Änderungen als Text, in der Reihenfolge des Speicherns nummeriert.
pub const CHANGES: &str = "changes";
/// Einzelne Werte zu diesem Browser.
pub const SETTINGS: &str = "settings";

pub async fn open() -> Result<IdbDatabase, StoreError> {
    let factory = web_sys::window()
        .and_then(|window| window.indexed_db().ok().flatten())
        .ok_or(StoreError::Unavailable)?;
    let request = factory.open_with_u32(NAME, VERSION)?;
    let for_upgrade = request.clone();
    let on_upgrade = Closure::once_into_js(move || {
        // Scheitert etwas davon, bricht der Browser das Öffnen mit Fehler ab.
        let database: IdbDatabase = for_upgrade.result()?.unchecked_into();
        let numbered = IdbObjectStoreParameters::new();
        numbered.set_auto_increment(true);
        database.create_object_store_with_optional_parameters(CHANGES, &numbered)?;
        database.create_object_store(SETTINGS)?;
        Ok::<(), JsValue>(())
    });
    request.set_onupgradeneeded(Some(on_upgrade.unchecked_ref()));
    let database: IdbDatabase = finished(&request).await?.unchecked_into();

    // Will ein Tab mit neuerer Version die Datenbank umbauen, darf dieser ihn
    // nicht blockieren. Danach meldet jeder Zugriff hier `Outdated`.
    let for_close = database.clone();
    let on_version_change = Closure::once_into_js(move || for_close.close());
    database.set_onversionchange(Some(on_version_change.unchecked_ref()));
    Ok(database)
}

/// Beginnt einen Zugriff, der erst nach dem Schreiben auf das Laufwerk als
/// fertig gilt.
///
/// Solange er läuft, wartet jeder andere schreibende Zugriff, auch aus anderen
/// Tabs. Wird auf etwas anderes als die Datenbank gewartet, endet er vorzeitig.
pub fn begin_write(database: &IdbDatabase) -> Result<IdbTransaction, StoreError> {
    // `web-sys` bietet die Einstellung `durability` noch nicht fest an. Browser,
    // die sie nicht kennen, übergehen sie.
    let options = Object::new();
    Reflect::set(&options, &"durability".into(), &"strict".into())?;
    let stores = Array::of2(&CHANGES.into(), &SETTINGS.into());
    let transaction: Function = Reflect::get(database, &"transaction".into())?.unchecked_into();
    Ok(transaction
        .call3(database, &stores, &"readwrite".into(), &options)?
        .unchecked_into())
}

/// Wartet auf das Ergebnis einer einzelnen Anfrage.
pub async fn finished(request: &IdbRequest) -> Result<JsValue, StoreError> {
    let done = Promise::new(&mut |resolve, reject| {
        request.set_onsuccess(Some(&resolve));
        request.set_onerror(Some(&reject));
    });
    JsFuture::from(done).await?;
    Ok(request.result()?)
}

/// Ergibt sich, sobald alles gespeichert ist. Muss vor dem ersten Warten
/// angelegt werden, sonst kann das Ereignis schon vorbei sein.
pub fn committed(transaction: &IdbTransaction) -> JsFuture {
    JsFuture::from(Promise::new(&mut |resolve, reject| {
        transaction.set_oncomplete(Some(&resolve));
        transaction.set_onabort(Some(&reject));
    }))
}
