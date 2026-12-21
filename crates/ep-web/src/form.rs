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
