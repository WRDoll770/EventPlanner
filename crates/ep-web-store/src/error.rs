use std::{error::Error, fmt};

use js_sys::Reflect;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::DomException;

/// Warum der Browser nichts speichern oder lesen konnte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Der Browser bietet keinen Speicher an, etwa wegen seiner Einstellungen.
    Unavailable,
    /// Kein Platz mehr.
    Full,
    /// Ein anderer Tab hat die Datenbank für eine neuere Version übernommen,
    /// oder sie stammt schon aus einer neueren.
    Outdated,
    /// Ein gespeicherter Eintrag ist unlesbar.
    Damaged { number: usize },
    /// Alles andere, mit der Meldung des Browsers.
    Browser(String),
    /// Die Desktop-App meldet einen Fehler, schon fertig formuliert.
    App(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str(
                "Dieser Browser erlaubt der Seite nicht, etwas zu speichern. \
                 Prüfe seine Einstellungen oder ob ein privates Fenster offen ist.",
            ),
            Self::Full => f.write_str(
                "Der Speicher für diese Seite ist voll. Schaffe Platz und versuche es noch einmal.",
            ),
            Self::Outdated => {
                f.write_str("Es gibt eine neuere Version dieser Seite. Lade sie neu.")
            }
            Self::Damaged { number } => write!(
                f,
                "Der gespeicherte Eintrag Nummer {number} ist beschädigt und lässt sich nicht lesen."
            ),
            Self::Browser(message) => write!(f, "Der Browser meldet: {message}"),
            Self::App(message) => f.write_str(message),
        }
    }
}

impl Error for StoreError {}

impl From<JsValue> for StoreError {
    fn from(value: JsValue) -> Self {
        // Fehler der Datenbank kommen als Ereignis an, der Grund steckt in dessen Ziel.
        let from_event = Reflect::get(&value, &"target".into())
            .and_then(|target| Reflect::get(&target, &"error".into()))
            .unwrap_or(JsValue::UNDEFINED);
        for candidate in [&value, &from_event] {
            if let Some(exception) = candidate.dyn_ref::<DomException>() {
                return match exception.name().as_str() {
                    "QuotaExceededError" => Self::Full,
                    "SecurityError" => Self::Unavailable,
                    // Die Verbindung ist zu, siehe `database::open`.
                    "InvalidStateError" | "VersionError" => Self::Outdated,
                    name => Self::Browser(format!("{name}: {}", exception.message())),
                };
            }
        }
        Self::Browser(value.as_string().unwrap_or_else(|| format!("{value:?}")))
    }
}
