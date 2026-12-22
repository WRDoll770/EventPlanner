//! Was die Oberfläche direkt vom Browser braucht.

use std::time::Duration;

use ep_core::{Date, Day, WallTime};
use ep_web_store::is_desktop_app;
use js_sys::Reflect;
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{format, route::Route};

/// Der heutige Tag dort, wo das Gerät gerade ist.
pub fn today() -> Day {
    // Außerhalb der Jahre 1 bis 9999 ist die Uhr ohnehin unbrauchbar.
    local_day(&js_sys::Date::new_0()).unwrap_or(Day::from_days_since_1970(0))
}

/// Zum Beispiel „22. Dez. 2026 um 9:05 Uhr“ in der Zeitzone dieses Geräts.
/// `None`, wenn der Zeitpunkt außerhalb des Kalenders liegt.
pub fn local_time(time: WallTime) -> Option<String> {
    let date = js_sys::Date::new(&(time.as_unix_millis() as f64).into());
    let day = format::day(local_day(&date)?);
    let (hours, minutes) = (date.get_hours(), date.get_minutes());
    Some(format!("{day} um {hours}:{minutes:02} Uhr"))
}

/// Nur die Uhrzeit, zum Beispiel „3:00“.
pub fn local_clock(time: WallTime) -> String {
    let date = js_sys::Date::new(&(time.as_unix_millis() as f64).into());
    format!("{}:{:02}", date.get_hours(), date.get_minutes())
}

fn local_day(date: &js_sys::Date) -> Option<Day> {
    let date = Date {
        year: date.get_full_year() as i32,
        month: date.get_month() as u8 + 1,
        day: date.get_date() as u8,
    };
    date.to_day()
}

pub async fn sleep(duration: Duration) {
    let millis = i32::try_from(duration.as_millis()).unwrap_or(i32::MAX);
    let done = js_sys::Promise::new(&mut |resolve, _| {
        // Scheitert laut Standard nie.
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, millis);
    });
    let _ = JsFuture::from(done).await;
}

pub fn current_route() -> Route {
    Route::parse(&window().location().hash().unwrap_or_default())
}

pub fn go_to(route: Route) {
    // Scheitert laut Standard nur bei ungültigen Adressen.
    let _ = window().location().set_hash(&route.to_string());
}

/// Tippt die Person auf dem Bildschirm statt auf einer echten Tastatur?
pub fn has_touch_keyboard() -> bool {
    let query = window().match_media("(pointer: coarse)");
    query.ok().flatten().is_some_and(|query| query.matches())
}

/// Bleibt eine Anmeldung bestehen? Das Cookie dafür behält der Browser nur über
/// HTTPS oder auf dem eigenen Rechner. In der Desktop-App meldet sich nicht die
/// Seite an, sondern die App.
pub fn keeps_sign_in() -> bool {
    is_desktop_app() || window().is_secure_context()
}

/// Legt Text in die Zwischenablage und sagt, ob das geklappt hat.
pub async fn copy(text: &str) -> bool {
    // Ohne HTTPS gibt es die Zwischenablage im Browser nicht.
    if !window().is_secure_context() {
        return false;
    }
    let done = window().navigator().clipboard().write_text(text);
    JsFuture::from(done).await.is_ok()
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
    let navigator = window().navigator();
    if has(&navigator, "serviceWorker") && !is_desktop_app() {
        // Ohne ihn läuft die Seite normal weiter, nur nicht ohne Netz. Den
        // Fehler zeigt der Browser in der Konsole.
        let _ = navigator.service_worker().register("sw.js");
    }
}
