//! Schutz davor, dass der Browser gespeicherte Daten von sich aus löscht.
//!
//! Browser räumen auf, wenn der Platz knapp wird. Safari löscht außerdem, was
//! eine länger nicht geöffnete Website gespeichert hat. Davon ausgenommen ist
//! nur „dauerhafter Speicher“, und ob es den gibt, entscheidet der Browser.

use ep_web_store::is_desktop_app;
use js_sys::{Promise, Reflect};
use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::state::{AppState, app_state};

/// Darf der Browser die Daten von sich aus löschen?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    /// Der Browser hat noch nicht geantwortet.
    Unknown,
    Protected,
    AtRisk,
}

impl Protection {
    /// Wie es gerade ist. Fragt die Person nichts.
    pub async fn current() -> Self {
        Self::ask(web_sys::StorageManager::persisted).await
    }

    /// Bittet um dauerhaften Speicher. Manche Browser fragen dafür die Person,
    /// andere entscheiden selbst, etwa danach, ob die Seite als App
    /// installiert ist.
    pub async fn request() -> Self {
        Self::ask(web_sys::StorageManager::persist).await
    }

    /// Ohne klare Zusage gilt nichts als geschützt.
    async fn ask(question: fn(&web_sys::StorageManager) -> Result<Promise, JsValue>) -> Self {
        // Die Desktop-App speichert in ihrer eigenen Datei.
        if is_desktop_app() {
            return Self::Protected;
        }
        let Some(manager) = storage_manager() else {
            return Self::AtRisk;
        };
        let answer = match question(&manager) {
            Ok(promise) => JsFuture::from(promise).await,
            Err(error) => Err(error),
        };
        if answer.is_ok_and(|answer| answer.is_truthy()) {
            Self::Protected
        } else {
            Self::AtRisk
        }
    }

    /// Gewarnt wird nur, wenn es etwas zu verlieren gibt.
    fn needs_warning(self, waiting: usize) -> bool {
        self == Self::AtRisk && waiting > 0
    }
}

/// Fehlt in alten Browsern und ohne HTTPS.
fn storage_manager() -> Option<web_sys::StorageManager> {
    let storage = Reflect::get(&window().navigator(), &"storage".into()).ok()?;
    (!storage.is_undefined()).then(|| storage.unchecked_into())
}

/// Gibt es etwas zu warnen?
pub fn is_needed(state: AppState) -> Memo<bool> {
    Memo::new(move |_| state.protection.get().needs_warning(state.waiting.get()))
}

/// Warnt, solange Änderungen nur hier liegen und der Browser sie löschen darf.
#[component]
pub fn ProtectionHint() -> impl IntoView {
    let state = app_state();
    let is_shown = is_needed(state);
    let was_refused = RwSignal::new(false);
    let ask_again = move |_| {
        was_refused.set(false);
        spawn_local(async move {
            let answer = Protection::request().await;
            state.protection.set(answer);
            if answer == Protection::Protected {
                state.notify("Deine Daten sind jetzt geschützt.");
            } else {
                was_refused.set(true);
            }
        });
    };
    view! {
        <Show when=move || is_shown.get()>
            <details class="warning">
                <summary>"Dein Browser darf deine Einträge löschen. Was hilft?"</summary>
                <p>
                    "Sie liegen nur in diesem Browser. Er kann sie löschen, wenn der Speicher "
                    "knapp wird oder du die Seite länger nicht öffnest."
                </p>
                <ul>
                    <li>
                        "Erlaube dauerhaften Speicher, falls dein Browser danach fragt."
                    </li>
                    <li>
                        "Installiere die Seite über das Menü des Browsers als App. In Safari "
                        "beginnt die App leer, installiere sie dort also vor dem Eintragen."
                    </li>
                    <li>"Öffne die Seite regelmäßig und lösche keine Browserdaten."</li>
                </ul>
                <button class="button" on:click=ask_again>"Schutz anfragen"</button>
                <p role="status">
                    {move || {
                        was_refused.get().then_some("Der Browser hat den Schutz abgelehnt.")
                    }}
                </p>
            </details>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_only_about_changes_that_can_get_lost() {
        assert!(Protection::AtRisk.needs_warning(1));
        assert!(!Protection::AtRisk.needs_warning(0));
        assert!(!Protection::Protected.needs_warning(1));
        assert!(!Protection::Unknown.needs_warning(1));
    }
}
