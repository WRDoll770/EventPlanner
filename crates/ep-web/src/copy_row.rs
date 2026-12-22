//! Eine Angabe mit Knopf zum Kopieren.

use leptos::{prelude::*, task::spawn_local};

use crate::{browser::copy, state::app_state};

/// Gehört in eine `<dl class="copy-rows">`.
#[component]
pub fn CopyRow(name: &'static str, value: String) -> impl IntoView {
    let state = app_state();
    let text = value.clone();
    let on_click = move |_| {
        let text = text.clone();
        spawn_local(async move {
            state.notify(if copy(&text).await {
                format!("{name} kopiert.")
            } else {
                format!("Kopieren geht hier nicht. Bitte markier und kopier es selbst: {name}.")
            });
        });
    };
    view! {
        <div>
            <dt>{name}</dt>
            <dd>
                <code>{value}</code>
            </dd>
            <button class="button small" aria-label=format!("{name} kopieren") on:click=on_click>
                "Kopieren"
            </button>
        </div>
    }
}
