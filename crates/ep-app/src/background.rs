//! Weiter teilen, wenn das Fenster zu ist.
//!
//! Unter macOS und Windows verschwindet das Fenster, und ein Symbol neben der Uhr
//! zeigt, dass die App noch teilt. Unter Linux wird es nur klein: Manche
//! Oberflächen wie GNOME zeigen solche Symbole nicht, und dann gäbe es keinen
//! Hinweis mehr und keinen Weg zurück.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use keepawake::KeepAwake;
use tauri::{
    AppHandle, CloseRequestApi, Manager, WebviewWindow, async_runtime::block_on, menu::MenuEvent,
};

use crate::window::{Data, MAIN};

/// So oft sieht die App nach, ob noch jemand lädt.
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// So lange bleibt der Rechner nach dem letzten Download noch wach. Bricht das
/// Netz kurz weg, schliefe er sonst sofort ein und niemand könnte fortsetzen.
const LINGER: Duration = Duration::from_secs(90);

/// Kennungen in den Menüs der App.
const OPEN: &str = "open";
const QUIT: &str = "quit";
#[cfg(not(target_os = "linux"))]
const TRAY: &str = "sharing";

#[cfg(not(target_os = "linux"))]
const QUIT_LABEL: &str = "Event Planner beenden";

const TITLE: &str = "Event Planner";
const HINT: &str = "Event Planner teilt noch Dateien";

/// Ist das Fenster zu, obwohl die App weiterläuft?
#[derive(Default)]
pub struct Background(AtomicBool);

/// Antwort auf die Frage, ob die App wirklich zugehen soll.
#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAnswer {
    KeepOpen,
    ShareInBackground,
    Quit,
}

/// Die Person schließt das Fenster. Teilt sie noch etwas, fragt die Oberfläche
/// nach. Beim zweiten Mal läuft die App im Hintergrund weiter, damit das Fenster
/// auch dann zugeht, wenn die Oberfläche nicht antwortet.
pub fn close_requested(app: &AppHandle, api: &CloseRequestApi) {
    let Some(did_ask) = ask_if_sharing(app) else {
        return;
    };
    api.prevent_close();
    if did_ask && let Some(backend) = app.state::<Data>().opened() {
        block_on(backend.ask_to_close(false));
        hide(app);
    }
}

/// Die Person will die ganze App beenden. Auch hier zählt das zweite Mal.
fn quit_requested(app: &AppHandle) {
    match ask_if_sharing(app) {
        Some(false) => show(app),
        Some(true) | None => app.exit(0),
    }
}

/// `None`, wenn nichts abbräche. Sonst, ob die Frage schon da war.
fn ask_if_sharing(app: &AppHandle) -> Option<bool> {
    let data = app.state::<Data>();
    let backend = data.opened()?;
    block_on(async {
        match backend.is_sharing().await {
            true => Some(backend.ask_to_close(true).await),
            false => None,
        }
    })
}

pub async fn answer(app: &AppHandle, answer: CloseAnswer) {
    if let Some(backend) = app.state::<Data>().opened() {
        backend.ask_to_close(false).await;
    }
    match answer {
        CloseAnswer::KeepOpen => {}
        CloseAnswer::ShareInBackground => hide(app),
        CloseAnswer::Quit => app.exit(0),
    }
}

fn hide(app: &AppHandle) {
    let hiding = app.clone();
    // Fenster und Symbole gehören unter macOS dem ersten Thread.
    let _ = app.run_on_main_thread(move || {
        let Some(window) = hiding.get_webview_window(MAIN) else {
            return;
        };
        hiding.state::<Background>().0.store(true, Ordering::SeqCst);
        if hide_behind_icon(&hiding, &window).is_err() {
            let _ = window.set_title(HINT);
            let _ = window.minimize();
        }
    });
}

/// Holt das Fenster zurück.
pub fn show(app: &AppHandle) {
    let showing = app.clone();
    let _ = app.run_on_main_thread(move || {
        is_back(&showing);
        if let Some(window) = showing.get_webview_window(MAIN) {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    });
}

/// Das Fenster ist wieder da, vielleicht auch ohne [`show`].
pub fn is_back(app: &AppHandle) {
    if !app.state::<Background>().0.swap(false, Ordering::SeqCst) {
        return;
    }
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.set_title(TITLE);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = app.remove_tray_by_id(TRAY);
}

#[cfg(target_os = "linux")]
fn hide_behind_icon(_: &AppHandle, _: &WebviewWindow) -> Result<(), tauri::Error> {
    // Das Fenster wird stattdessen klein, siehe oben.
    Err(tauri::Error::WindowNotFound)
}

#[cfg(not(target_os = "linux"))]
fn hide_behind_icon(app: &AppHandle, window: &WebviewWindow) -> Result<(), tauri::Error> {
    use tauri::{
        menu::{Menu, MenuItem},
        tray::TrayIconBuilder,
    };

    let open = MenuItem::with_id(app, OPEN, "Fenster öffnen", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, QUIT_LABEL, true, None::<&str>)?;
    let mut icon = TrayIconBuilder::with_id(TRAY)
        .tooltip(HINT)
        .menu(&Menu::with_items(app, &[&open, &quit])?);
    if let Some(image) = app.default_window_icon() {
        icon = icon.icon(image.clone());
    }
    icon.build(app)?;
    // Erst jetzt, sonst wäre bei einem Fehler nichts mehr zu sehen.
    window.hide()
}

/// Das Menü von macOS. „Beenden“ gehört dort der App selbst, denn das des Systems
/// beendet sie ohne Rückfrage.
#[cfg(target_os = "macos")]
pub fn menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind};

    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(own)) = menu.items()?.first() {
        if let Some(quit) = own.items()?.last() {
            own.remove(quit)?;
        }
        own.append(&MenuItem::with_id(
            app,
            QUIT,
            QUIT_LABEL,
            true,
            Some("Cmd+Q"),
        )?)?;
    }
    Ok(menu)
}

pub fn menu_clicked(app: &AppHandle, event: &MenuEvent) {
    match event.id().as_ref() {
        OPEN => show(app),
        QUIT => quit_requested(app),
        _ => {}
    }
}

/// Hält den Rechner wach, solange jemand lädt, und beendet die App im Hintergrund,
/// sobald es dort nichts mehr zu tun gibt.
pub fn watch(app: AppHandle) {
    thread::spawn(move || {
        let mut downloads = Downloads::default();
        // Unter Windows gilt das Wachhalten nur für den Thread, der es anfordert.
        let mut awake = None;
        loop {
            thread::sleep(CHECK_EVERY);
            let data = app.state::<Data>();
            let Some(backend) = data.opened() else {
                continue;
            };
            if !downloads.need_awake(block_on(backend.is_loading()), Instant::now()) {
                awake = None;
            } else if awake.is_none() {
                // Geht es nicht, läuft das Teilen trotzdem. Beim nächsten Mal
                // versucht es die App wieder.
                awake = stay_awake().ok();
            }
            let is_hidden = app.state::<Background>().0.load(Ordering::SeqCst);
            if is_hidden
                && !block_on(async { backend.is_sharing().await || backend.is_loading().await })
            {
                app.exit(0);
            }
        }
    });
}

fn stay_awake() -> Result<KeepAwake, keepawake::Error> {
    keepawake::Builder::default()
        // Der Bildschirm darf ausgehen.
        .display(false)
        .idle(true)
        // GNOME beachtet nur dies, wenn es den Rechner von selbst schlafen legt.
        .sleep(cfg!(target_os = "linux"))
        .reason("Eine geteilte Datei wird übertragen")
        .app_name(TITLE)
        .app_reverse_domain("io.github.wrdoll770.eventplanner")
        .create()
}

#[derive(Debug, Default)]
struct Downloads {
    last_seen: Option<Instant>,
}

impl Downloads {
    fn need_awake(&mut self, is_loading: bool, now: Instant) -> bool {
        if is_loading {
            self.last_seen = Some(now);
        }
        self.last_seen
            .is_some_and(|last| now.duration_since(last) < LINGER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_interruption_does_not_let_the_computer_sleep() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut downloads = Downloads::default();
        assert!(!downloads.need_awake(false, start));
        assert!(downloads.need_awake(true, after(5)));
        assert!(downloads.need_awake(false, after(94)));
        assert!(downloads.need_awake(true, after(94)));
        assert!(downloads.need_awake(false, after(183)));
        assert!(!downloads.need_awake(false, after(184)));
    }
}
