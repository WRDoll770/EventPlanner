//! Was die Oberfläche direkt vom Browser braucht.

use std::time::Duration;

use ep_core::{Date, Day, WallTime};
use ep_web_store::is_desktop_app;
use futures_channel::oneshot;
use js_sys::{Array, ArrayBuffer, Function, Promise, Reflect};
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, future_to_promise};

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

/// Zum Beispiel „2026-12-22 15.03.09“, ohne Doppelpunkte, weil Windows sie in Namen
/// nicht erlaubt. So schreibt auch der Server die Zeit in Dateinamen.
pub fn time_in_file_name(time: WallTime) -> String {
    let date = js_sys::Date::new(&(time.as_unix_millis() as f64).into());
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
        date.get_full_year(),
        date.get_month() + 1,
        date.get_date(),
        date.get_hours(),
        date.get_minutes(),
        date.get_seconds()
    )
}

/// Zum Beispiel „Europe/Berlin“. Kennt der Browser keinen solchen Namen, ist es „UTC“.
pub fn time_zone() -> String {
    let format = js_sys::Intl::DateTimeFormat::new(&Array::new(), &js_sys::Object::new());
    let zone = Reflect::get(&format.resolved_options(), &"timeZone".into());
    let zone = zone.ok().and_then(|zone| zone.as_string());
    // „Etc/Unknown“ und reine Abstände wie „+02:00“ kennt der Server nicht.
    zone.filter(|zone| zone != "Etc/Unknown" && !zone.starts_with(['+', '-']))
        .unwrap_or_else(|| "UTC".to_owned())
}

/// Der Zeitpunkt, zu dem dieser Tag auf diesem Gerät beginnt.
pub fn start_of_day(day: Date) -> WallTime {
    let date = js_sys::Date::new_0();
    // Anders als der Konstruktor versteht das auch die Jahre vor 100 richtig.
    date.set_full_year_with_month_date(day.year as u32, i32::from(day.month) - 1, day.day.into());
    date.set_hours(0);
    date.set_minutes(0);
    date.set_seconds(0);
    date.set_milliseconds(0);
    WallTime::from_unix_millis(date.get_time().max(0.0) as u64)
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
    let done = Promise::new(&mut |resolve, _| {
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

/// Unterbricht lange Arbeit oft genug, damit die Seite dabei auf Klicks reagiert.
/// Ohne Threads steht sie sonst still.
pub fn breather() -> impl AsyncFnMut() {
    const LONGEST_WORK: f64 = 30.0;
    let mut start = js_sys::Date::now();
    async move || {
        if js_sys::Date::now() - start >= LONGEST_WORK {
            sleep(Duration::ZERO).await;
            start = js_sys::Date::now();
        }
    }
}

/// Lädt ein Skript dieser Website und wartet, bis es gelaufen ist. `kind` ist
/// `module` oder leer.
pub async fn run_script(address: &str, kind: &str) -> Result<(), JsValue> {
    let script: web_sys::HtmlScriptElement = document().create_element("script")?.unchecked_into();
    script.set_type(kind);
    script.set_src(address);
    let done = Promise::new(&mut |resolve, reject| {
        script.set_onload(Some(&resolve));
        script.set_onerror(Some(&reject));
    });
    let head = document().head().ok_or("Die Seite hat keinen Kopf")?;
    head.append_child(&script)?;
    let result = JsFuture::from(done).await;
    script.remove();
    result.map(|_| ())
}

/// Eine Adresse, unter der die Seite einen Inhalt anzeigen kann. Sie gilt, bis
/// dieser Wert verschwindet.
#[derive(Debug)]
pub struct ObjectUrl(String);

impl ObjectUrl {
    pub fn of(data: &web_sys::Blob) -> Result<Self, JsValue> {
        web_sys::Url::create_object_url_with_blob(data).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for ObjectUrl {
    fn drop(&mut self) {
        let _ = web_sys::Url::revoke_object_url(&self.0);
    }
}

/// Macht aus Bytes etwas, das der Browser als `media_type` behandelt.
pub fn blob(bytes: &ArrayBuffer, media_type: &str) -> Result<web_sys::Blob, JsValue> {
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(media_type);
    web_sys::Blob::new_with_buffer_source_sequence_and_options(&Array::of1(bytes), &options)
}

/// Wo etwas liegt, das nur dieses Gerät kennt.
pub fn here() -> &'static str {
    if is_desktop_app() {
        "auf diesem Rechner"
    } else {
        "in diesem Browser"
    }
}

/// Solange es diesen Wert gibt, arbeitet kein anderer Tab an derselben Sache.
#[derive(Debug)]
pub struct TabLock {
    /// Schließt sich der Kanal, gibt der Browser die Sperre frei.
    _release: oneshot::Sender<()>,
}

impl TabLock {
    /// Wartet, bis die Sperre frei ist. `None`, wenn der Browser keine anbietet, so
    /// wie ohne HTTPS.
    pub async fn acquire(name: &str) -> Option<Self> {
        // `web-sys` bietet die Sperren noch nicht fest an.
        let locks = Reflect::get(&window().navigator(), &"locks".into()).ok()?;
        let request: Function = Reflect::get(&locks, &"request".into())
            .ok()?
            .dyn_into()
            .ok()?;
        let (granted, is_granted) = oneshot::channel();
        let (release, released) = oneshot::channel::<()>();
        let hold = Closure::once_into_js(move |_: JsValue| -> Promise {
            let _ = granted.send(());
            future_to_promise(async move {
                let _ = released.await;
                Ok(JsValue::UNDEFINED)
            })
        });
        let done: Promise = request
            .call2(&locks, &name.into(), &hold)
            .ok()?
            .dyn_into()
            .ok()?;
        // Lehnt der Browser ab, endet auch das Warten darunter.
        let _ = done;
        is_granted.await.ok()?;
        Some(Self { _release: release })
    }
}

/// Bietet einen im Browser erzeugten Text als Datei zum Herunterladen an.
pub fn download(name: &str, media_type: &str, text: &str) -> Result<(), JsValue> {
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(media_type);
    let parts = Array::of1(&text.into());
    let file = web_sys::Blob::new_with_str_sequence_and_options(&parts, &options)?;
    download_blob(name, &file)
}

/// Bietet einen Inhalt als Datei zum Herunterladen an.
pub fn download_blob(name: &str, file: &web_sys::Blob) -> Result<(), JsValue> {
    let address = web_sys::Url::create_object_url_with_blob(file)?;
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

/// Setzt den Tastaturfokus an den Anfang der Seite, wenn das Element mit dem
/// Fokus gleich verschwindet.
pub fn focus_main() {
    let main = document().query_selector("main").ok().flatten();
    if let Some(main) = main.and_then(|main| main.dyn_into::<web_sys::HtmlElement>().ok()) {
        let _ = main.focus();
    }
}
