//! Was die Oberfläche direkt vom Browser braucht.

use std::time::Duration;

use ep_core::{Date, Day};
use js_sys::Reflect;
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};

use crate::route::Route;

/// Der heutige Tag dort, wo das Gerät gerade ist.
pub fn today() -> Day {
    let now = js_sys::Date::new_0();
    let date = Date {
        year: now.get_full_year() as i32,
        month: now.get_month() as u8 + 1,
        day: now.get_date() as u8,
    };
    // Außerhalb der Jahre 1 bis 9999 ist die Uhr ohnehin unbrauchbar.
    date.to_day().unwrap_or(Day::from_days_since_1970(0))
}

pub fn current_route() -> Route {
    Route::parse(&window().location().hash().unwrap_or_default())
}

pub fn go_to(route: Route) {
    // Scheitert laut Standard nur bei ungültigen Adressen.
    let _ = window().location().set_hash(&route.to_string());
}

/// Bietet einen im Browser erzeugten Text als Datei zum Herunterladen an.
pub fn download(name: &str, media_type: &str, text: &str) -> Result<(), JsValue> {
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(media_type);
    let parts = js_sys::Array::of1(&text.into());
    let file = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options)?;
    let address = web_sys::Url::create_object_url_with_blob(&file)?;
    let link: web_sys::HtmlAnchorElement = document().create_element("a")?.unchecked_into();
    link.set_href(&address);
    link.set_download(name);
    link.click();
    // Der Browser liest die Datei erst nach dem Klick. Gibt man sie zu früh
    // frei, bricht das Herunterladen in manchen Browsern ab.
    let release = move || {
        let _ = web_sys::Url::revoke_object_url(&address);
    };
    set_timeout(release, Duration::from_secs(60));
    Ok(())
}

/// Lässt die Seite nach dem ersten Besuch ohne Netz starten.
///
/// In der Desktop-App liegen die Dateien schon auf dem Rechner. Ohne HTTPS
/// bietet der Browser die Funktion nicht an.
pub fn register_service_worker() {
    let has = |object: &JsValue, name: &str| {
        Reflect::get(object, &name.into()).is_ok_and(|value| !value.is_undefined())
    };
    let window = window();
    let navigator = window.navigator();
    if has(&navigator, "serviceWorker") && !has(&window, "__TAURI_INTERNALS__") {
        // Ohne ihn läuft die Seite normal weiter, nur nicht ohne Netz. Den
        // Fehler zeigt der Browser in der Konsole.
        let _ = navigator.service_worker().register("sw.js");
    }
}
