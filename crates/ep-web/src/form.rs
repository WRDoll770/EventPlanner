//! Bausteine für Formulare.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

/// Setzt den Tastaturfokus in ein Eingabefeld.
pub fn focus(id: &str) {
    let input = document()
        .get_element_by_id(id)
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(input) = input {
        let _ = input.focus();
    }
}

/// Steht im Feld etwas, das der Browser nicht versteht, etwa ein halbes Datum?
/// Der Wert ist dann leer, als hätte die Person nichts eingegeben.
pub fn is_unreadable(id: &str) -> bool {
    document()
        .get_element_by_id(id)
        .and_then(|element| element.dyn_into::<web_sys::HtmlInputElement>().ok())
        .is_some_and(|input| input.validity().bad_input())
}

#[component]
pub fn Field(
    id: &'static str,
    label: &'static str,
    #[prop(into)] error: Signal<Option<String>>,
    children: Children,
) -> impl IntoView {
    view! {
        <div class="field">
            <label for=id>{label}</label>
            {children()}
            <p id=error_id(id) class="problem">{error}</p>
        </div>
    }
}

const NEW_PASSWORD: &str = "new-password";
const REPEATED_PASSWORD: &str = "new-password-repeated";

/// Ein neues Passwort, zur Sicherheit zweimal eingegeben.
#[derive(Clone, Copy, Default)]
pub struct NewPassword {
    password: RwSignal<String>,
    repeated: RwSignal<String>,
    error: RwSignal<Option<String>>,
}

impl NewPassword {
    pub fn is_empty(self) -> bool {
        self.password.read_untracked().is_empty() && self.repeated.read_untracked().is_empty()
    }

    /// Das Passwort, wenn beide Eingaben gleich sind. Die Länge prüft der Server.
    pub fn check(self) -> Option<String> {
        let password = self.password.get_untracked();
        let differs = password != self.repeated.get_untracked();
        self.error
            .set(differs.then(|| "Die Passwörter sind verschieden.".to_owned()));
        if differs {
            focus(REPEATED_PASSWORD);
            return None;
        }
        Some(password)
    }

    /// Geht auch, wenn das Formular inzwischen zu ist.
    pub fn clear(self) {
        self.password.try_set(String::new());
        self.repeated.try_set(String::new());
    }
}

#[component]
pub fn NewPasswordFields(input: NewPassword) -> impl IntoView {
    let NewPassword {
        password,
        repeated,
        error,
    } = input;
    let no_error = Signal::derive(|| None::<String>);
    view! {
        <Field id=NEW_PASSWORD label="Neues Passwort, mindestens 12 Zeichen" error=no_error>
            <input id=NEW_PASSWORD type="password" autocomplete="new-password" bind:value=password />
        </Field>
        <Field id=REPEATED_PASSWORD label="Neues Passwort wiederholen" error=error>
            <input id=REPEATED_PASSWORD type="password" autocomplete="new-password" {..described(REPEATED_PASSWORD, error.into())} bind:value=repeated />
        </Field>
    }
}

fn error_id(input: &str) -> String {
    format!("{input}-error")
}

/// Verbindet ein Eingabefeld für Screenreader mit seinem Fehlertext.
pub fn described(
    input: &'static str,
    error: Signal<Option<String>>,
) -> impl leptos::attr::Attribute + Clone {
    view! {
        <{..}
            aria-describedby=error_id(input)
            aria-invalid=move || error.read().is_some().then_some("true")
        />
    }
}

/// Text für „Inzwischen wurde etwas anderes eingetragen“.
pub fn changed_text(values: impl IntoIterator<Item = (&'static str, String)>) -> String {
    let values: Vec<String> = values
        .into_iter()
        .map(|(label, value)| {
            if value.is_empty() {
                format!("{label}: leer")
            } else {
                format!("{label}: „{value}“")
            }
        })
        .collect();
    format!(
        "Noch nicht gespeichert, denn inzwischen wurde etwas anderes eingetragen. {}. \
         Mit „Speichern“ gelten deine Angaben.",
        values.join(", ")
    )
}
