//! Verbindung zur Anzeige für PDF in `pdf-viewer/`.

use js_sys::{ArrayBuffer, Function, Promise, Reflect};
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlElement;

use crate::browser::run_script;

const ADDRESS: &str = "pdf-viewer/pdf-viewer.js";
/// So heißt die Anzeige im Fenster, siehe `pdf-viewer/src/index.js`.
const GLOBAL: &str = "pdfViewer";

/// Ein geöffnetes PDF. Es belegt viel Speicher, bis man es schließt.
pub struct PdfViewer(Function);

impl PdfViewer {
    /// Zeichnet alle Seiten untereinander in `host`.
    pub async fn open(host: &HtmlElement, data: &ArrayBuffer) -> Result<Self, JsValue> {
        let library = library().await?;
        let show: Function = Reflect::get(&library, &"show".into())?.dyn_into()?;
        let shown: Promise = show.call2(&library, host, data)?.dyn_into()?;
        Ok(Self(JsFuture::from(shown).await?.dyn_into()?))
    }
}

impl Drop for PdfViewer {
    fn drop(&mut self) {
        // Beim Schließen lässt sich nichts mehr retten. Den Fehler zeigt die Konsole.
        if let Err(error) = self.0.call0(&JsValue::UNDEFINED) {
            leptos::logging::error!("{error:?}");
        }
    }
}

/// Braucht das PDF ein Passwort?
pub fn needs_password(error: &JsValue) -> bool {
    let name = Reflect::get(error, &"name".into());
    name.is_ok_and(|name| name == "PasswordException")
}

/// Lädt die Anzeige beim ersten Mal. Die meisten Besuche brauchen sie nicht.
async fn library() -> Result<JsValue, JsValue> {
    let window = window();
    let loaded = Reflect::get(&window, &GLOBAL.into())?;
    if !loaded.is_undefined() {
        return Ok(loaded);
    }
    run_script(ADDRESS, "module").await?;
    Reflect::get(&window, &GLOBAL.into())
}
