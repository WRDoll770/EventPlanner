//! Benachrichtigungen des Browsers und in der Desktop-App die des
//! Betriebssystems. Sie erscheinen auch, wenn gerade ein anderes
//! Programm vorn ist, aber nur, solange die Seite irgendwo offen ist.

use std::cell::Cell;

use ep_web_store::{app, is_desktop_app};
use js_sys::{Date, Reflect};
use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    MessageEvent, MessagePort, NotificationOptions, NotificationPermission,
    ServiceWorkerRegistration, VisibilityState,
};

use crate::route::Route;

/// So lange gilt eine Meldung dieser Seite als die zu einer gerade eingetroffenen
/// Nachricht. Der Dienst des Browsers weckt das Gerät etwas später.
const RECENT_MILLIS: f64 = 30_000.0;

/// Die Testnachricht, siehe `push_test.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Test {
    None,
    Expected,
    Arrived,
}

thread_local! {
    /// Wann diese Seite zuletzt selbst etwas gezeigt hat.
    static LAST_SHOWN: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static TEST: Cell<Test> = const { Cell::new(Test::None) };
}

pub struct Notification {
    pub title: String,
    pub text: String,
    /// Gleiche Kennungen zeigt der Browser nur einmal.
    pub tag: String,
    /// Wohin ein Klick führt.
    pub route: Route,
}

/// Darf diese Seite benachrichtigen?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// In der Desktop-App entscheiden die Einstellungen des Betriebssystems.
    DesktopApp,
    /// Browser bieten sie nur über HTTPS oder auf dem eigenen Rechner an.
    NeedsHttps,
    /// Zum Beispiel auf iPhone und iPad, solange die Seite nicht auf dem
    /// Home-Bildschirm liegt.
    Unsupported,
    NotAsked,
    Granted,
    Denied,
}

impl Permission {
    pub fn current() -> Self {
        if is_desktop_app() {
            Self::DesktopApp
        } else if !window().is_secure_context() {
            Self::NeedsHttps
        } else if !has(&window(), "Notification") {
            Self::Unsupported
        } else {
            match web_sys::Notification::permission() {
                NotificationPermission::Granted => Self::Granted,
                NotificationPermission::Denied => Self::Denied,
                _ => Self::NotAsked,
            }
        }
    }

    /// Fragt die Person. Browser erlauben das nur direkt nach einem Klick.
    pub async fn request() -> Self {
        if let Ok(answer) = web_sys::Notification::request_permission() {
            let _ = JsFuture::from(answer).await;
        }
        Self::current()
    }
}

pub fn has(object: &JsValue, name: &str) -> bool {
    Reflect::get(object, &name.into()).is_ok_and(|value| !value.is_undefined())
}

/// Das Nächste, womit der Dienst dieses Gerät weckt, gilt als Testnachricht.
pub fn expect_test() {
    TEST.set(Test::Expected);
}

/// Ab jetzt ist es wieder eine echte Nachricht.
pub fn stop_expecting_test() {
    TEST.set(Test::None);
}

pub fn has_test_arrived() -> bool {
    TEST.get() == Test::Arrived
}

/// Sieht die Person diese Seite gerade?
pub fn is_page_in_use() -> bool {
    document().visibility_state() == VisibilityState::Visible
        && document().has_focus().unwrap_or(true)
}

/// Zeigt sie, sofern erlaubt. Sonst steht im Menü, dass es Neues gibt.
pub fn show(notification: Notification) {
    match Permission::current() {
        Permission::DesktopApp => return show_in_app(notification),
        Permission::Granted => {}
        _ => return,
    }
    spawn_local(async move {
        let options = NotificationOptions::new();
        options.set_body(&notification.text);
        options.set_tag(&notification.tag);
        options.set_data(&notification.route.to_string().into());
        // Unter Android geht es nur über den Service Worker. Er kümmert sich
        // auch um den Klick, siehe `sw.js`.
        let title = &notification.title;
        if let Some(worker) = service_worker().await {
            if let Ok(shown) = worker.show_notification_with_options(title, &options)
                && JsFuture::from(shown).await.is_ok()
            {
                LAST_SHOWN.set(Date::now());
            }
        } else if let Ok(shown) = web_sys::Notification::new_with_options(title, &options) {
            let route = notification.route;
            let on_click = Closure::<dyn FnMut()>::new(move || {
                let _ = window().focus();
                crate::browser::go_to(route);
            });
            shown.set_onclick(Some(on_click.into_js_value().unchecked_ref()));
        }
    });
}

fn show_in_app(notification: Notification) {
    spawn_local(async move {
        let Notification {
            title, text, route, ..
        } = notification;
        // Gelingt es nicht, zeigt immer noch das Menü, dass es Neues gibt.
        if app::show_notification(&title, &text).await == Ok(true) {
            crate::browser::go_to(route);
        }
    });
}

pub async fn service_worker() -> Option<ServiceWorkerRegistration> {
    let navigator = window().navigator();
    if !has(&navigator, "serviceWorker") {
        return None;
    }
    let found = JsFuture::from(navigator.service_worker().get_registration()).await;
    let worker: ServiceWorkerRegistration = found.ok()?.dyn_into().ok()?;
    worker.active().is_some().then_some(worker)
}

/// Öffnet den Chat, wenn jemand auf eine Benachrichtigung klickt, und sagt `sw.js` auf
/// Nachfrage, ob diese Seite sich um das Neue schon gekümmert hat.
pub fn listen_to_service_worker() {
    let navigator = window().navigator();
    if !has(&navigator, "serviceWorker") {
        return;
    }
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        if let Ok(port) = event.ports().get(0).dyn_into::<MessagePort>() {
            let is_test = TEST.get() == Test::Expected;
            if is_test {
                TEST.set(Test::Arrived);
            }
            let has_reported = Date::now() - LAST_SHOWN.get() < RECENT_MILLIS;
            let answer = if is_page_in_use() {
                if is_test { "test" } else { "in-use" }
            } else if has_reported {
                "reported"
            } else if is_test {
                "test"
            } else {
                "nothing"
            };
            let _ = port.post_message(&answer.into());
        } else if let Some(address) = event.data().as_string() {
            crate::browser::go_to(Route::parse(&address));
        }
    });
    // Anders als `addEventListener` beginnt das auch sofort mit dem Empfangen.
    let on_message = on_message.into_js_value();
    navigator
        .service_worker()
        .set_onmessage(Some(on_message.unchecked_ref()));
}
