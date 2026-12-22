//! Was die Oberfläche direkt vom Browser braucht.

use ep_core::{Date, Day};
use js_sys::Reflect;
use leptos::prelude::*;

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

/// Lässt die Seite nach dem ersten Besuch ohne Netz starten.
///
/// In der Desktop-App liegen die Dateien schon auf dem Rechner. Ohne HTTPS
/// bietet der Browser die Funktion nicht an.
pub fn register_service_worker() {
    let has = |object: &wasm_bindgen::JsValue, name: &str| {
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
