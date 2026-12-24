//! Kleinster nötiger Zugriff auf IndexedDB.

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbObjectStoreParameters, IdbRequest, IdbTransaction};

use crate::{StoreError, saving::Saving};

/// Version 2 brachte [`DECISIONS`], Version 3 [`MODELS`]. Seit Version 4 stehen
/// Bestätigungen des Hauptservers in den Einträgen. Umzubauen gibt es dafür
/// nichts, aber Tabs mit älterem Stand könnten diese Einträge nicht lesen und
/// müssen neu laden.
const VERSION: u32 = 4;
/// Änderungen als Text, in der Reihenfolge des Speicherns nummeriert.
pub const CHANGES: &str = "changes";
/// Entscheidungen zu Konflikten als Text, ebenso nummeriert.
pub const DECISIONS: &str = "decisions";
/// Einzelne Werte zu diesem Browser.
pub const SETTINGS: &str = "settings";
/// 3D-Modelle. Sie sind groß und werden darum nie mit dem Rest zusammen gelesen.
pub const MODELS: &str = "models";

pub async fn open(name: &str) -> Result<IdbDatabase, StoreError> {
    open_with(name, VERSION, |database| {
        let numbered = IdbObjectStoreParameters::new();
        numbered.set_auto_increment(true);
        let existing = database.object_store_names();
        for name in [CHANGES, DECISIONS] {
            if !existing.contains(name) {
                database.create_object_store_with_optional_parameters(name, &numbered)?;
            }
        }
        for name in [SETTINGS, MODELS] {
            if !existing.contains(name) {
                database.create_object_store(name)?;
            }
        }
        Ok(())
    })
    .await
}

/// Öffnet eine Datenbank. `upgrade` legt an, was in dieser Version neu ist.
pub async fn open_with(
    name: &str,
    version: u32,
    upgrade: impl FnOnce(&IdbDatabase) -> Result<(), JsValue> + 'static,
) -> Result<IdbDatabase, StoreError> {
    let factory = web_sys::window()
        .and_then(|window| window.indexed_db().ok().flatten())
        .ok_or(StoreError::Unavailable)?;
    let request = factory.open_with_u32(name, version)?;
    let for_upgrade = request.clone();
    let on_upgrade = Closure::once_into_js(move || {
        // Scheitert etwas davon, bricht der Browser das Öffnen mit Fehler ab.
        let database: IdbDatabase = for_upgrade.result()?.unchecked_into();
        upgrade(&database)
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

/// Alles, woraus der Stand der App entsteht.
fn all_stores() -> Array {
    Array::of3(&CHANGES.into(), &DECISIONS.into(), &SETTINGS.into())
}

/// Beginnt einen Zugriff, der nur liest.
pub fn begin_read(database: &IdbDatabase) -> Result<IdbTransaction, StoreError> {
    Ok(database.transaction_with_str_sequence(&all_stores())?)
}

/// Beginnt einen Zugriff, der erst nach dem Schreiben auf das Laufwerk als
/// fertig gilt.
///
/// Solange er läuft, wartet jeder andere schreibende Zugriff, auch aus anderen
/// Tabs. Wird auf etwas anderes als die Datenbank gewartet, endet er vorzeitig.
pub fn begin_write(database: &IdbDatabase) -> Result<IdbTransaction, StoreError> {
    begin_write_in(database, &all_stores())
}

/// Wie [`begin_write`], aber nur in [`MODELS`].
pub fn begin_model_write(database: &IdbDatabase) -> Result<IdbTransaction, StoreError> {
    begin_write_in(database, &Array::of1(&MODELS.into()))
}

pub fn begin_write_in(
    database: &IdbDatabase,
    stores: &Array,
) -> Result<IdbTransaction, StoreError> {
    // `web-sys` bietet die Einstellung `durability` noch nicht fest an. Browser,
    // die sie nicht kennen, übergehen sie.
    let options = Object::new();
    Reflect::set(&options, &"durability".into(), &"strict".into())?;
    let transaction: Function = Reflect::get(database, &"transaction".into())?.unchecked_into();
    Ok(transaction
        .call3(database, stores, &"readwrite".into(), &options)?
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
pub fn committed(
    transaction: &IdbTransaction,
) -> impl Future<Output = Result<JsValue, JsValue>> + use<> {
    let saving = Saving::begin();
    let done = JsFuture::from(Promise::new(&mut |resolve, reject| {
        transaction.set_oncomplete(Some(&resolve));
        transaction.set_onabort(Some(&reject));
    }));
    async move {
        let _saving = saving;
        done.await
    }
}
