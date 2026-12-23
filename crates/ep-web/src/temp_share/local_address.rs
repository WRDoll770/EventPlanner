//! Hier tragen Admins ein, unter welcher Adresse der Server im lokalen Netz
//! erreichbar ist.

use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::local_address,
    dialog::DialogFrame,
    form::{Field, described, focus},
    state::app_state,
};

const INSTRUCTIONS: &str = "https://github.com/WRDoll770/EventPlanner/blob/main/docs/server.md\
                            #adresse-im-lokalen-netz";
const ADDRESS: &str = "local-address";

#[component]
pub fn LocalAddressSection() -> impl IntoView {
    // `None`, solange der Server noch nicht geantwortet hat.
    let saved = RwSignal::new(None::<Option<String>>);
    let problem = RwSignal::new(None::<String>);
    let is_editing = RwSignal::new(false);
    let load = move || {
        spawn_local(async move {
            // Die Seite kann inzwischen zu sein.
            match local_address::load().await {
                Ok(address) => {
                    problem.try_set(None);
                    saved.try_set(Some(address));
                }
                Err(error) => {
                    problem.try_set(Some(error.text()));
                }
            }
        });
    };
    load();
    let content = move || match saved.get() {
        None => problem.get().map(|text| {
            view! {
                <div class="alert" role="alert">
                    <p>{text}</p>
                    <button class="button" on:click=move |_| load()>"Noch einmal versuchen"</button>
                </div>
            }
            .into_any()
        }),
        Some(address) => {
            let label = if address.is_some() {
                "Adresse ändern"
            } else {
                "Adresse eintragen"
            };
            let current = match address {
                Some(address) => {
                    view! { <p>"Eingetragen ist " <code>{address}</code></p> }.into_any()
                }
                None => view! { <p>"Noch ist keine eingetragen."</p> }.into_any(),
            };
            let view = view! {
                {current}
                <div>
                    <button class="button" on:click=move |_| is_editing.set(true)>{label}</button>
                </div>
            };
            Some(view.into_any())
        }
    };
    view! {
        <section class="local-address">
            <h2>"Adresse im lokalen Netz"</h2>
            <p class="soft">
                "Steht der Server im selben Netz wie eure Geräte, laufen große Dateien damit nicht über "
                "das Internet. Beim Teilen gibt es dann den Code „Hier im Netz“. Nur Admins sehen diesen "
                "Abschnitt."
            </p>
            {content}
            <Show when=move || is_editing.get()>
                <EditDialog saved is_editing />
            </Show>
        </section>
    }
}

#[component]
fn EditDialog(
    saved: RwSignal<Option<Option<String>>>,
    is_editing: RwSignal<bool>,
) -> impl IntoView {
    let state = app_state();
    let before = StoredValue::new(saved.get_untracked().flatten().unwrap_or_default());
    let address = RwSignal::new(before.get_value());
    let error = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || is_editing.set(false);
    let is_dirty = move |()| before.get_value() != address.get_untracked();
    let send = move |new: Option<String>| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        error.set(None);
        spawn_local(async move {
            let result = match new {
                Some(new) => local_address::save(&new).await.map(Some),
                None => local_address::remove().await.map(|()| None),
            };
            match result {
                Ok(address) => {
                    state.notify(if address.is_some() {
                        "Gespeichert. Beim Teilen gibt es jetzt den Code „Hier im Netz“."
                    } else {
                        "Die Adresse ist entfernt."
                    });
                    saved.try_set(Some(address));
                    is_editing.try_set(false);
                }
                Err(problem) => {
                    sending.try_set(false);
                    error.try_set(Some(format!("Nicht gespeichert. {}", problem.text())));
                    focus(ADDRESS);
                }
            }
        });
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        send(Some(address.get_untracked()));
    };
    let has_address = !before.read_value().is_empty();
    view! {
        <DialogFrame title="Adresse im lokalen Netz" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <p>
                    "Unter dieser Adresse muss der Server im lokalen Netz über HTTPS erreichbar sein. Der "
                    "Event Planner prüft nur, ob sie richtig geschrieben ist."
                </p>
                <div>
                    <a class="button" href=INSTRUCTIONS target="_blank" rel="noreferrer">
                        "So richtest du sie ein"
                    </a>
                </div>
                <Field id=ADDRESS label="Adresse, zum Beispiel https://lan.example.com" error>
                    <input
                        id=ADDRESS
                        type="url"
                        autocomplete="off"
                        {..described(ADDRESS, error.into())}
                        bind:value=address
                    />
                </Field>
                <div class="actions">
                    {has_address.then(|| view! {
                        <button
                            type="button"
                            class="button danger"
                            disabled=sending
                            on:click=move |_| send(None)
                        >
                            "Entfernen"
                        </button>
                    })}
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=sending>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}
