//! Benachrichtigungen des Betriebssystems.

use std::{
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use notify_rust::{Notification, NotificationResponse};
use tauri::{AppHandle, Manager};
use tokio::sync::oneshot;

/// Je offener Benachrichtigung wartet ein Thread auf den Klick. macOS meldet nicht
/// immer, dass eine weg ist. Weitere erscheinen darum nur noch, ohne Klick.
const MAX_WAITING: usize = 32;
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// Zeigt eine Benachrichtigung. `true` heißt, die Person hat sie angeklickt.
pub type Notify = fn(&AppHandle, &str, &str) -> Reply;
type Reply = Result<bool, String>;

/// Wartet, bis die Benachrichtigung angeklickt oder weg ist. Nach einem Klick
/// kommt das Fenster nach vorn.
pub async fn show(app: AppHandle, notify: Notify, title: String, text: String) -> Reply {
    let (sender, receiver) = oneshot::channel();
    let handle = app.clone();
    // Kein Thread von Tokio, denn auf den wartete die App beim Beenden.
    thread::Builder::new()
        .name("notification".to_owned())
        .spawn(move || {
            let _ = sender.send(notify(&handle, &title, &text));
        })
        .map_err(|error| error.to_string())?;
    let is_clicked = receiver.await.unwrap_or(Ok(false))?;
    if is_clicked && let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    Ok(is_clicked)
}

/// Blockiert, bis die Person reagiert oder das System die Benachrichtigung schließt.
pub fn show_with_system(app: &AppHandle, title: &str, text: &str) -> Reply {
    let mut notification = Notification::new();
    notification.summary(title).body(&for_system(text));
    set_sender(&mut notification, app);
    // Ohne diese Aktion meldet Linux keinen Klick. Anderswo wäre sie ein Knopf.
    #[cfg(all(unix, not(target_os = "macos")))]
    notification.action("default", "Öffnen");

    let handle = notification.show().map_err(|error| error.to_string())?;
    let _place = Place::take();
    if WAITING.load(Ordering::Relaxed) > MAX_WAITING {
        return Ok(false);
    }
    let is_clicked = Cell::new(false);
    handle
        .wait_for_response(|response: &NotificationResponse| {
            is_clicked.set(matches!(response, NotificationResponse::Default));
        })
        .map_err(|error| error.to_string())?;
    Ok(is_clicked.get())
}

struct Place;

impl Place {
    fn take() -> Self {
        WAITING.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Unter welchem Namen und Symbol sie erscheint. macOS und Windows kennen nur
/// installierte Apps. Beim Entwickeln steht dort ein anderes Programm.
#[cfg_attr(target_os = "macos", expect(unused_variables))]
fn set_sender(notification: &mut Notification, app: &AppHandle) {
    #[cfg(target_os = "macos")]
    if !tauri::is_dev() {
        // Gilt für die ganze App. Beim zweiten Mal kommt ein Fehler, der nichts macht.
        let _ = notify_rust::set_application(&app.config().identifier);
    }
    #[cfg(windows)]
    if !tauri::is_dev() {
        notification.app_id(&app.config().identifier);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let name = app.config().product_name.as_deref();
        notification
            .appname(name.unwrap_or("Event Planner"))
            .auto_icon();
    }
}

/// Unter Linux dürfen Benachrichtigungen Verweise und Bilder enthalten. Der Text
/// stammt aber von anderen Personen und soll nur Text sein.
#[cfg(all(unix, not(target_os = "macos")))]
fn for_system(text: &str) -> String {
    let capabilities = notify_rust::get_capabilities().unwrap_or_default();
    if capabilities.iter().any(|one| one == "body-markup") {
        escape(text)
    } else {
        text.to_owned()
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn for_system(text: &str) -> String {
    text.to_owned()
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_in_messages_stays_text() {
        assert_eq!(
            escape(r#"<a href="https://example.com">1 & 2</a> &lt;"#),
            r#"&lt;a href="https://example.com"&gt;1 &amp; 2&lt;/a&gt; &amp;lt;"#
        );
    }
}
