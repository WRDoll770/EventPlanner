//! Stürzt die Anzeige ab, bliebe das Fenster leer. Darum lädt die App sie neu.
//!
//! Unter Linux und macOS zeichnet ein eigener Prozess des Systems das Fenster. Die App
//! selbst und ihre Daten sind von seinem Ende nicht betroffen. Unter Windows meldet
//! Tauri so einen Absturz nicht.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use tauri::{AppHandle, Manager, Webview};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// So viele Abstürze in [`WINDOW`] sind kein Zufall mehr.
const TOO_MANY: usize = 3;
const WINDOW: Duration = Duration::from_secs(60);

const TITLE: &str = "Event Planner";
const PROBLEM: &str = "Die Anzeige ist mehrmals hintereinander abgestürzt. \
    Deine gespeicherten Daten sind noch da. Starte die App neu. Hilft das nicht, starte \
    den Rechner neu und installiere Updates für dein System.";

/// Die letzten Abstürze.
#[derive(Debug, Default)]
pub struct Crashes(VecDeque<Instant>);

impl Crashes {
    /// Hält einen Absturz fest. `true`, wenn Neuladen noch sinnvoll ist.
    fn may_reload(&mut self, now: Instant) -> bool {
        self.0
            .retain(|then| now.saturating_duration_since(*then) < WINDOW);
        self.0.push_back(now);
        self.0.len() < TOO_MANY
    }
}

/// Bringt die Oberfläche nach einem Absturz zurück oder sagt, was los ist.
pub fn recover(webview: &Webview, crashes: &mut Crashes) {
    if crashes.may_reload(Instant::now()) && webview.reload().is_ok() {
        return;
    }
    explain(webview.app_handle());
}

/// Das kann nur ein Fenster des Systems, das eigene ist ja leer.
fn explain(app: &AppHandle) {
    let buttons = MessageDialogButtons::OkCancelCustom("Neu starten".into(), "Beenden".into());
    let restarting = app.clone();
    app.dialog()
        .message(PROBLEM)
        .title(TITLE)
        .kind(MessageDialogKind::Error)
        .buttons(buttons)
        .show(move |restarts| {
            if restarts {
                restarting.request_restart();
            } else {
                restarting.exit(0);
            }
        });
}

/// Ruft [`recover`] auf, sobald `WebKitGTK` das Ende seines Prozesses meldet.
#[cfg(target_os = "linux")]
pub fn watch(webview: &Webview) {
    use std::cell::RefCell;

    use webkit2gtk::WebViewExt;

    let own = webview.clone();
    // Klappt das nicht, gibt es das Fenster schon nicht mehr.
    let _ = webview.with_webview(move |platform| {
        let crashes = RefCell::new(Crashes::default());
        platform
            .inner()
            .connect_web_process_terminated(move |_, _| {
                recover(&own, &mut crashes.borrow_mut());
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_crashes_reload_but_repeated_ones_stop() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut crashes = Crashes::default();
        assert!(crashes.may_reload(start));
        assert!(crashes.may_reload(after(59)));
        // Der erste zählt nicht mehr.
        assert!(crashes.may_reload(after(60)));
        assert!(!crashes.may_reload(after(61)));
        assert!(!crashes.may_reload(after(62)));
        assert!(crashes.may_reload(after(200)));
    }
}
