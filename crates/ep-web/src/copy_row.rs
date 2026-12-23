//! Eine Angabe mit Knopf zum Kopieren.

use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::copy,
    state::{AppState, app_state},
};

/// Gehört in eine `<dl class="copy-rows">`.
#[component]
pub fn CopyRow(name: &'static str, value: String) -> impl IntoView {
    let state = app_state();
    let text = value.clone();
    view! {
        <div>
            <dt>{name}</dt>
            <dd>
                <code>{value}</code>
            </dd>
            <button
                class="button small"
                aria-label=format!("{name} kopieren")
                on:click=move |_| copy_and_tell(state, name, text.clone())
            >
                "Kopieren"
            </button>
        </div>
    }
}

/// Kopiert den Text und sagt, ob es geklappt hat.
pub fn copy_and_tell(state: AppState, name: &'static str, text: String) {
    spawn_local(async move {
        state.notify(if copy(&text).await {
            format!("{name} kopiert.")
        } else {
            format!("Kopieren geht hier nicht. Bitte markier und kopier es selbst: {name}.")
        });
    });
}
