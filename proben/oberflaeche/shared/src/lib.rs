//! Teile, die alle Proben gleich nutzen, damit der Vergleich nur das Framework misst.

mod storage;

pub use storage::{load, save};

use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, WebGl2RenderingContext as Gl};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: u32,
    pub title: String,
    pub location: String,
}

/// Prüft die Eingaben des Formulars und entfernt Leerzeichen am Rand.
pub fn validate(title: &str, location: &str) -> Result<(String, String), String> {
    let (title, location) = (title.trim(), location.trim());
    if title.is_empty() {
        return Err("Bitte gib einen Titel ein.".into());
    }
    if location.is_empty() {
        return Err("Bitte gib eine Location ein.".into());
    }
    Ok((title.into(), location.into()))
}

/// Meldet den Service Worker an. In Tauri liegen die Dateien schon in der App,
/// dort ist er unnötig und wird vom eigenen Protokoll nicht unterstützt.
pub fn register_service_worker() {
    let window = web_sys::window().expect("Browserfenster");
    let is_tauri = js_sys::Reflect::has(&window, &"__TAURI_INTERNALS__".into()).unwrap_or(false);
    let navigator = window.navigator();
    let supported = js_sys::Reflect::has(&navigator, &"serviceWorker".into()).unwrap_or(false);
    if !is_tauri && supported {
        let registration = navigator.service_worker().register("sw.js");
        wasm_bindgen_futures::spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(registration).await;
        });
    }
}

/// Füllt eine Zeichenfläche über WebGL2. Das zeigt, dass eine spätere
/// 3D-Ansicht direkt an das Canvas-Element des Frameworks kommt.
pub fn draw_webgl(canvas: &HtmlCanvasElement) -> bool {
    let Some(gl) = canvas
        .get_context("webgl2")
        .ok()
        .flatten()
        .and_then(|context| context.dyn_into::<Gl>().ok())
    else {
        return false;
    };
    gl.clear_color(0.0, 0.5, 0.5, 1.0);
    gl.clear(Gl::COLOR_BUFFER_BIT);
    true
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn trims_whitespace() {
        assert_eq!(
            validate(" Sommerfest ", " Halle 1"),
            Ok(("Sommerfest".into(), "Halle 1".into()))
        );
    }

    #[test]
    fn rejects_empty_fields() {
        assert!(validate("  ", "Halle 1").is_err());
        assert!(validate("Sommerfest", "").is_err());
    }
}
