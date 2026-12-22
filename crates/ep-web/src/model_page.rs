use ep_core::Id;
use ep_web_store::{Model, StoreError, is_desktop_app};
use js_sys::{ArrayBuffer, Uint8Array};
use leptos::{ev, html, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::{
    dialog::DialogFrame,
    format::megabytes,
    model_viewer::Viewer,
    state::{AppState, app_state},
};

const FILE: &str = "model-file";
/// Größere Modelle bringen Handys zum Absturz.
const MAX_MEGABYTES: f64 = 200.0;

#[derive(Clone)]
enum Stored {
    Loading,
    Nothing,
    Here(Model),
    Failed(String),
}

/// Das 3D-Modell der Location.
#[component]
pub fn ModelPage(project: Id) -> impl IntoView {
    if is_desktop_app() {
        view! {
            <div class="empty">
                <h2>"3D-Modelle gibt es in der Desktop-App noch nicht"</h2>
                <p>"Im Browser auf der Website kannst du schon eines wählen und hindurchlaufen."</p>
            </div>
        }
        .into_any()
    } else {
        view! { <StoredModel project /> }.into_any()
    }
}

/// Wählen, öffnen und entfernen. Das Modell liegt nur in diesem Browser.
#[component]
fn StoredModel(project: Id) -> impl IntoView {
    let state = app_state();
    let stored = RwSignal::new_local(Stored::Loading);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let is_open = RwSignal::new(false);
    let asks_to_remove = RwSignal::new(false);
    spawn_local(async move {
        let result = load(state, project).await;
        // Wer schon weitergeblättert hat, braucht das Ergebnis nicht mehr.
        stored.try_set(match result {
            Ok(Some(model)) => Stored::Here(model),
            Ok(None) => Stored::Nothing,
            Err(error) => Stored::Failed(error.to_string()),
        });
    });

    let on_file = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return;
        };
        // Sonst meldet der Browser dieselbe Datei beim nächsten Mal nicht.
        input.set_value("");
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = save(state, project, &file).await;
            busy.try_set(false);
            match result {
                Ok(model) => {
                    stored.try_set(Stored::Here(model));
                    state.notify("Das Modell ist gespeichert.");
                }
                Err(text) => {
                    problem.try_set(Some(text));
                }
            }
        });
    };
    let remove = move |_| {
        spawn_local(async move {
            let result = match state.models() {
                Ok(store) => store.remove_model(project).await,
                Err(error) => Err(error),
            };
            asks_to_remove.try_set(false);
            match result {
                Ok(()) => {
                    stored.try_set(Stored::Nothing);
                    state.notify("Das Modell ist entfernt.");
                }
                Err(error) => {
                    problem.try_set(Some(format!("Nicht entfernt. {error}")));
                }
            }
        });
    };
    let picker = move |text: &'static str, primary: bool| {
        view! {
            <label class="button file" class:primary=primary>
                {move || if busy.get() { "Wird gespeichert …" } else { text }}
                <input
                    id=FILE
                    type="file"
                    accept=".glb"
                    class="visually-hidden"
                    disabled=busy
                    on:change=on_file
                />
            </label>
        }
    };

    view! {
        {move || match stored.get() {
            Stored::Loading => view! { <p class="empty">"Wird geladen …"</p> }.into_any(),
            Stored::Failed(text) => {
                view! { <p role="alert" class="problem">{text}</p> }.into_any()
            }
            Stored::Nothing => {
                view! {
                    <div class="empty">
                        <h2>"Noch kein 3D-Modell"</h2>
                        <p>"Wähle eine .glb-Datei der Location. Danach kannst du hindurchlaufen."</p>
                    </div>
                    <div class="tools">{picker("Modell wählen", true)}</div>
                }
                .into_any()
            }
            Stored::Here(model) => {
                let size = megabytes(f64::from(model.data.byte_length()));
                view! {
                    <section>
                        <div class="head"><h2>{model.file_name}</h2></div>
                        <p class="soft">{size}</p>
                    </section>
                    <div class="tools">
                        <button class="button primary" on:click=move |_| is_open.set(true)>
                            "Modell öffnen"
                        </button>
                        {picker("Anderes Modell wählen", false)}
                        <button class="button danger" on:click=move |_| asks_to_remove.set(true)>
                            "Entfernen"
                        </button>
                    </div>
                }
                .into_any()
            }
        }}
        <p role="alert" class="problem">{problem}</p>
        <p class="hint">
            "Das Modell liegt nur in diesem Browser. Andere im Projekt sehen es noch nicht."
        </p>
        {move || {
            is_open
                .get()
                .then(|| match stored.get_untracked() {
                    Stored::Here(model) => {
                        Some(view! { <ModelWindow project model on_close=move |()| is_open.set(false) /> })
                    }
                    _ => None,
                })
        }}
        <Show when=move || asks_to_remove.get()>
            <DialogFrame title="Modell entfernen?" on_close=move |()| asks_to_remove.set(false)>
                <p>"Es verschwindet aus diesem Browser. Die Datei auf deinem Gerät bleibt."</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| asks_to_remove.set(false)>
                        "Abbrechen"
                    </button>
                    <button type="button" class="button danger" on:click=remove>"Entfernen"</button>
                </div>
            </DialogFrame>
        </Show>
    }
}

/// Der Viewer über der ganzen Seite. So kommt ihm auf dem Handy kein Scrollen
/// in die Quere.
#[component]
fn ModelWindow(project: Id, model: Model, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let state = app_state();
    let dialog = NodeRef::<html::Dialog>::new();
    let host = NodeRef::<html::Div>::new();
    let viewer = StoredValue::new_local(None::<Viewer>);
    let failure = RwSignal::new(None::<&'static str>);
    let model = StoredValue::new_local(model);
    Effect::new(move || {
        let (Some(dialog), Some(host)) = (dialog.get(), host.get()) else {
            return;
        };
        // Schlägt nur fehl, wenn das Fenster schon offen ist.
        let _ = dialog.show_modal();
        spawn_local(async move {
            let start = match state.models() {
                Ok(store) => store.model_start(project).await.ok().flatten(),
                Err(_) => None,
            };
            let Some(model) = model.try_get_value() else {
                return; // schon wieder geschlossen
            };
            let on_start = move |start| {
                spawn_local(async move {
                    let result = match state.models() {
                        Ok(store) => store.set_model_start(project, &start).await,
                        Err(error) => Err(error),
                    };
                    if let Err(error) = result {
                        state
                            .alert
                            .set(Some(format!("Startpunkt nicht gespeichert. {error}")));
                    }
                });
            };
            match Viewer::open(&host, &model, start.as_ref(), on_start).await {
                // Ist das Fenster schon zu, räumt der Viewer hier gleich wieder auf.
                Ok(opened) => drop(viewer.try_set_value(Some(opened))),
                Err(error) => {
                    leptos::logging::error!("{error:?}");
                    failure.try_set(Some(
                        "Der Viewer ließ sich nicht laden. Prüfe die Verbindung und versuche es noch einmal.",
                    ));
                }
            }
        });
    });
    on_cleanup(move || {
        viewer.try_set_value(None);
        if let Some(dialog) = dialog.get_untracked() {
            dialog.close();
        }
    });
    view! {
        <dialog
            class="model-window"
            aria-label="3D-Modell"
            node_ref=dialog
            on:close=move |_| on_close.run(())
        >
            <div class="model-host" node_ref=host></div>
            <p class="problem empty" role="alert">{failure}</p>
            <button type="button" class="button" on:click=move |_| on_close.run(())>
                "Schließen"
            </button>
        </dialog>
    }
}

async fn load(state: AppState, project: Id) -> Result<Option<Model>, StoreError> {
    state.models()?.model(project).await
}

async fn save(state: AppState, project: Id, file: &web_sys::File) -> Result<Model, String> {
    if file.size() > MAX_MEGABYTES * 1024.0 * 1024.0 {
        return Err(format!("Die Datei ist größer als {MAX_MEGABYTES} MB."));
    }
    let data: ArrayBuffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| "Die Datei ließ sich nicht öffnen.".to_owned())?
        .unchecked_into();
    let head = Uint8Array::new(&data);
    if !is_glb(&head.subarray(0, 8).to_vec()) {
        return Err(
            "Das ist keine .glb-Datei. Die meisten 3D-Programme können ein Modell als glTF binär (.glb) exportieren."
                .to_owned(),
        );
    }
    let model = Model {
        file_name: file.name(),
        data,
    };
    let store = state.models().map_err(|error| error.to_string())?;
    let saved = store.set_model(project, &model).await;
    saved.map_err(|error| format!("Nicht gespeichert. {error}"))?;
    Ok(model)
}

/// Jede Datei dieser Art beginnt mit „glTF“ und der Version 2.
fn is_glb(head: &[u8]) -> bool {
    head.starts_with(b"glTF\x02\0\0\0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_binary_gltf_2_counts() {
        assert!(is_glb(b"glTF\x02\0\0\0"));
        for wrong in [
            &b""[..],
            b"glTF",
            b"glTF\x01\0\0\0",
            b"PK\x03\x04\0\0\0\0",
            b"{\"asset\"",
        ] {
            assert!(!is_glb(wrong), "{wrong:?}");
        }
    }
}
