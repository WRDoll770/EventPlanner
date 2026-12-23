use ep_core::{Id, ModelField, ModelStart, Project, ProjectModel, UpdateError};
use ep_web_store::{Model, Sending, Start, StoreError, is_desktop_app};
use js_sys::{ArrayBuffer, Uint8Array};
use leptos::{ev, html, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::{
    dialog::DialogFrame,
    field_history::FieldTools,
    format::file_size,
    model_viewer::Viewer,
    session::{Connection, Session, use_session},
    shared_model::{self, MAX_BYTES, from_current, to_own, to_shared},
    state::{AppState, app_state},
};

const FILE: &str = "model-file";

/// Was in diesem Browser liegt.
#[derive(Clone)]
struct Stored {
    /// Das eigene Modell, das andere noch nicht sehen.
    own: Option<Model>,
    /// Soll es zum Server?
    is_sending: bool,
    /// Die Kopie des gemeinsamen Modells. Es kann inzwischen ein neueres geben.
    kept: Option<ProjectModel>,
}

#[derive(Clone)]
enum Loaded {
    Loading,
    Ready(Stored),
    Failed(String),
}

/// Ein geöffnetes Modell.
#[derive(Clone)]
struct Opened {
    data: ArrayBuffer,
    /// `None` beim eigenen.
    shared: Option<ProjectModel>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Removal {
    Own,
    Shared,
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
        view! { <Models project /> }.into_any()
    }
}

/// Wählen, öffnen und entfernen.
#[component]
fn Models(project: Id) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let uploads = state.model_uploads;
    let shared =
        Memo::new(move |_| from_current(state, |current| ProjectModel::find(current, project)));
    let loaded = RwSignal::new_local(Loaded::Loading);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let opened = RwSignal::new_local(None::<Opened>);
    // So viele Bytes des gemeinsamen Modells sind schon geladen.
    let loading = RwSignal::new(None::<u64>);
    let asks_to_remove = RwSignal::new(None::<Removal>);
    Effect::new(move |_| {
        uploads.changed.track();
        let has_shared = shared.read().is_some();
        spawn_local(async move {
            let result = load(state, project, has_shared).await;
            // Wer schon weitergeblättert hat, braucht das Ergebnis nicht mehr.
            loaded.try_set(match result {
                Ok(stored) => Loaded::Ready(stored),
                Err(error) => Loaded::Failed(error.to_string()),
            });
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
        let seen = shared.get_untracked();
        spawn_local(async move {
            let result = save(state, session, project, seen.as_ref(), &file).await;
            busy.try_set(false);
            match result {
                Ok(()) => {
                    state.notify("Das Modell ist gespeichert.");
                    state.request_protection();
                    uploads.restart(state, session, project).await;
                }
                Err(text) => {
                    problem.try_set(Some(text));
                }
            }
        });
    };
    // Schickt das eigene Modell für alle los, auch noch einmal nach einem Fehler.
    let publish = move |_| {
        let seen = shared.get_untracked();
        problem.set(None);
        spawn_local(async move {
            match send_own(state, project, seen.as_ref()).await {
                Ok(()) => uploads.restart(state, session, project).await,
                Err(error) => {
                    problem.try_set(Some(error.to_string()));
                }
            }
        });
    };
    let open_shared = move |model: ProjectModel| {
        if loading.get_untracked().is_some() {
            return;
        }
        loading.set(Some(0));
        problem.set(None);
        spawn_local(async move {
            let report = |bytes| {
                loading.try_set(Some(bytes));
            };
            let result = shared_model::open(state, project, &model, report).await;
            loading.try_set(None);
            match result {
                Ok(data) => {
                    let shared = Some(model);
                    opened.try_set(Some(Opened { data, shared }));
                }
                Err(text) => {
                    problem.try_set(Some(text));
                }
            }
        });
    };
    let remove = move |_| {
        let Some(which) = asks_to_remove.get_untracked() else {
            return;
        };
        let seen = shared.get_untracked();
        spawn_local(async move {
            let result = match which {
                Removal::Own => remove_own(state, project).await,
                Removal::Shared => remove_shared(state, project, seen.as_ref()).await,
            };
            asks_to_remove.try_set(None);
            match result {
                Ok(()) => state.notify("Das Modell ist entfernt."),
                Err(text) => {
                    problem.try_set(Some(format!("Nicht entfernt. {text}")));
                }
            }
            uploads.restart(state, session, project).await;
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
    let remove_button = move |text: &'static str, which: Removal| {
        view! {
            <button class="button danger" on:click=move |_| asks_to_remove.set(Some(which))>
                {text}
            </button>
        }
    };

    let own_main = move |own: Model, is_sending: bool| {
        let name = own.file_name.clone();
        let size = u64::from(own.data.byte_length());
        let open = move |_| {
            opened.set(Some(Opened {
                data: own.data.clone(),
                shared: None,
            }));
        };
        let has_server = move || session.connection.get() != Connection::NoServer;
        let is_refused = move || uploads.problems.read().contains_key(&project);
        view! {
            <section>
                <div class="head"><h2>{name}</h2></div>
                <p class="soft">{file_size(size)}</p>
            </section>
            <div class="tools">
                <button class="button primary" on:click=open>"Modell öffnen"</button>
                <Show when=move || has_server() && (!is_sending || is_refused())>
                    <button class="button" on:click=publish>
                        {if is_sending { "Noch einmal hochladen" } else { "Für alle hochladen" }}
                    </button>
                </Show>
                {picker("Anderes Modell wählen", false)}
                {remove_button("Entfernen", Removal::Own)}
            </div>
            {is_sending
                .then(|| {
                    view! {
                        <p role="status" class:problem=is_refused>
                            {move || sending_text(state, session, project, size)}
                        </p>
                    }
                })}
            <p class="hint">
                "Das Modell liegt nur in diesem Browser. Andere im Projekt sehen es noch nicht."
            </p>
        }
        .into_any()
    };
    let shared_main = move |model: ProjectModel, stored: Stored| {
        let size = model.content.size;
        let is_kept = stored.kept.as_ref().map(|kept| kept.content) == Some(model.content);
        // Ohne Verbindung ist ein älteres besser als keines.
        let older = stored.kept.filter(|_| !is_kept);
        let can_load = move || is_kept || session.connection.get() == Connection::Online;
        let note = {
            let older = older.is_some();
            move || {
                if is_kept {
                    "Es ist auf diesem Gerät gespeichert und öffnet auch ohne Netz."
                } else if can_load() {
                    "Es wird beim ersten Öffnen geladen und ist danach auch ohne Netz da."
                } else if older {
                    "Dieses Modell ist hier noch nicht geladen. Ohne Verbindung lässt sich nur das vorige öffnen."
                } else {
                    "Dieses Modell ist hier noch nicht geladen. Öffnen geht erst mit Verbindung zum Server."
                }
            }
        };
        let name = model.name.as_str().to_owned();
        view! {
            <section>
                <div class="head">
                    <h2>{name}</h2>
                    <FieldTools object=Project::object(project) field=ModelField::Model.to_field() />
                </div>
                <p class="soft">{file_size(size)} ". Alle im Projekt sehen dieses Modell."</p>
            </section>
            <div class="tools">
                <button
                    class="button primary"
                    disabled=move || !can_load() || loading.get().is_some()
                    on:click=move |_| open_shared(model.clone())
                >
                    {move || match loading.get() {
                        Some(bytes) => format!("Lädt, {} von {}", file_size(bytes), file_size(size)),
                        None => "Modell öffnen".to_owned(),
                    }}
                </button>
                {older
                    .map(|older| {
                        let label = format!("„{}“ öffnen", older.name.as_str());
                        view! {
                            <Show when=move || !can_load()>
                                <button class="button" on:click={
                                    let older = older.clone();
                                    move |_| open_shared(older.clone())
                                }>{label.clone()}</button>
                            </Show>
                        }
                    })}
                {picker("Anderes Modell wählen", false)}
                {remove_button("Entfernen", Removal::Shared)}
            </div>
            <p class="hint">{note}</p>
            {stored
                .own
                .map(|own| {
                    let text = format!(
                        "„{}“ liegt nur in diesem Browser. Andere im Projekt sehen es nicht.",
                        own.file_name,
                    );
                    let data = own.data;
                    let open = move |_| {
                        opened.set(Some(Opened { data: data.clone(), shared: None }));
                    };
                    view! {
                        <section aria-label="Eigenes Modell">
                            <p>{text}</p>
                            <div class="tools">
                                <button class="button" on:click=publish>"Dieses für alle verwenden"</button>
                                <button class="button" on:click=open>"Eigenes Modell öffnen"</button>
                                {remove_button("Eigenes Modell verwerfen", Removal::Own)}
                            </div>
                        </section>
                    }
                })}
        }
        .into_any()
    };
    let nothing = move || {
        view! {
            <div class="empty">
                <h2>"Noch kein 3D-Modell"</h2>
                <p>"Wähle eine .glb-Datei der Location. Danach kannst du hindurchlaufen."</p>
            </div>
            <div class="tools">
                {picker("Modell wählen", true)}
                <FieldTools object=Project::object(project) field=ModelField::Model.to_field() />
            </div>
        }
        .into_any()
    };

    view! {
        {move || match (loaded.get(), shared.get()) {
            (Loaded::Loading, _) => view! { <p class="empty">"Wird geladen …"</p> }.into_any(),
            (Loaded::Failed(text), _) => {
                view! { <p role="alert" class="problem">{text}</p> }.into_any()
            }
            (Loaded::Ready(Stored { own: Some(own), is_sending, .. }), shared)
                if is_sending || shared.is_none() => own_main(own, is_sending),
            (Loaded::Ready(stored), Some(shared)) => shared_main(shared, stored),
            (Loaded::Ready(_), None) => nothing(),
        }}
        <p role="alert" class="problem">{problem}</p>
        {move || {
            opened
                .get()
                .map(|model| {
                    view! { <ModelWindow project model on_close=move |()| opened.set(None) /> }
                })
        }}
        {move || {
            asks_to_remove
                .get()
                .map(|which| {
                    let text = match which {
                        Removal::Own => {
                            "Es verschwindet aus diesem Browser. Die Datei auf deinem Gerät bleibt."
                        }
                        Removal::Shared => {
                            "Es verschwindet für alle im Projekt. Über den Verlauf lässt es sich zurückholen."
                        }
                    };
                    view! {
                        <DialogFrame title="Modell entfernen?" on_close=move |()| asks_to_remove.set(None)>
                            <p>{text}</p>
                            <div class="actions">
                                <button type="button" class="button" on:click=move |_| asks_to_remove.set(None)>
                                    "Abbrechen"
                                </button>
                                <button type="button" class="button danger" on:click=remove>"Entfernen"</button>
                            </div>
                        </DialogFrame>
                    }
                })
        }}
    }
}

/// Wie weit das Hochladen ist.
fn sending_text(state: AppState, session: Session, project: Id, size: u64) -> String {
    let uploads = state.model_uploads;
    if let Some(reason) = uploads.problems.read().get(&project) {
        return format!("Nicht hochgeladen. {reason}");
    }
    match uploads.progress.get() {
        Some((running, bytes)) if running == project => format!(
            "Wird für alle hochgeladen, {} von {}. Lass die Seite so lange offen.",
            file_size(bytes),
            file_size(size)
        ),
        _ if session.is_provisional.get() => {
            "Wird für alle hochgeladen, sobald Server 1 wieder da ist.".to_owned()
        }
        _ if session.connection.get() == Connection::Online => {
            "Wird gleich für alle hochgeladen.".to_owned()
        }
        _ => "Wird für alle hochgeladen, sobald die Verbindung zum Server steht.".to_owned(),
    }
}

/// Der Viewer über der ganzen Seite. So kommt ihm auf dem Handy kein Scrollen
/// in die Quere.
#[component]
fn ModelWindow(project: Id, model: Opened, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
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
            let Some(Opened { data, shared }) = model.try_get_value() else {
                return; // schon wieder geschlossen
            };
            let start = load_start(state, project, shared.as_ref()).await;
            let on_start = move |start| {
                let shared = shared.clone();
                spawn_local(async move {
                    if let Err(text) = save_start(state, project, shared.as_ref(), start).await {
                        state
                            .alert
                            .set(Some(format!("Startpunkt nicht gespeichert. {text}")));
                    }
                });
            };
            match Viewer::open(&host, &data, start.as_ref(), on_start).await {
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

async fn load(state: AppState, project: Id, has_shared: bool) -> Result<Stored, StoreError> {
    let store = state.models()?;
    if !has_shared && store.shared_model(project).await?.is_some() {
        // Jemand hat es für alle entfernt. Es wäre hier nicht mehr zu sehen und
        // belegte nur Platz.
        store.forget_shared_model(project).await?;
    }
    Ok(Stored {
        own: store.model(project).await?,
        is_sending: store.model_sending(project).await?.is_some(),
        kept: store.shared_model(project).await?,
    })
}

/// Der Startpunkt, sofern er zu diesem Modell gehört.
async fn load_start(state: AppState, project: Id, shared: Option<&ProjectModel>) -> Option<Start> {
    let Some(shared) = shared else {
        return state.models().ok()?.model_start(project).await.ok()?;
    };
    untrack(|| {
        from_current(state, |current| {
            ProjectModel::find(current, project).filter(|now| now.content == shared.content)?;
            ModelStart::find(current, project).map(to_own)
        })
    })
}

async fn save_start(
    state: AppState,
    project: Id,
    shared: Option<&ProjectModel>,
    start: Start,
) -> Result<(), String> {
    let text = |error: StoreError| error.to_string();
    let Some(shared) = shared else {
        let store = state.models().map_err(text)?;
        return store.set_model_start(project, &start).await.map_err(text);
    };
    let start = to_shared(start);
    let result = state.write(|current| {
        let now = ProjectModel::find(current, project);
        if now.is_none_or(|now| now.content != shared.content) {
            return Err("Das Projekt hat inzwischen ein anderes Modell.".to_owned());
        }
        Ok(start.save(current, project, shared.content))
    });
    result.await.map_err(text)?
}

async fn remove_own(state: AppState, project: Id) -> Result<(), String> {
    let store = state.models().map_err(|error| error.to_string())?;
    let removed = store.remove_model(project).await;
    removed.map_err(|error| error.to_string())
}

async fn remove_shared(
    state: AppState,
    project: Id,
    seen: Option<&ProjectModel>,
) -> Result<(), String> {
    let text = |error: StoreError| error.to_string();
    let result = state
        .write(|current| ProjectModel::replace(current, project, seen, None))
        .await;
    result.map_err(text)?.map_err(|error| match error {
        UpdateError::Deleted => "Das Projekt wurde inzwischen gelöscht.".to_owned(),
        UpdateError::ChangedMeanwhile(_) => {
            "Jemand anderes hat inzwischen ein anderes Modell gewählt.".to_owned()
        }
    })?;
    let store = state.models().map_err(text)?;
    store.forget_shared_model(project).await.map_err(text)
}

/// Merkt das eigene Modell zum Hochladen vor. Es soll `seen` ersetzen.
async fn send_own(
    state: AppState,
    project: Id,
    seen: Option<&ProjectModel>,
) -> Result<(), StoreError> {
    let sending = Sending::new(seen)?;
    let store = state.models()?;
    store.set_model_sending(project, Some(&sending)).await
}

/// Legt das Modell in diesen Browser. Gibt es einen Server, soll es danach für alle
/// dorthin.
async fn save(
    state: AppState,
    session: Session,
    project: Id,
    seen: Option<&ProjectModel>,
    file: &web_sys::File,
) -> Result<(), String> {
    if file.size() > MAX_BYTES as f64 {
        let megabytes = MAX_BYTES / (1024 * 1024);
        return Err(format!("Die Datei ist größer als {megabytes} MB."));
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
    let text = |error: StoreError| format!("Nicht gespeichert. {error}");
    let sending = match session.account() {
        Some(_) => Some(Sending::new(seen).map_err(text)?),
        None => None,
    };
    let store = state.models().map_err(text)?;
    let saved = store.set_model(project, &model, sending.as_ref()).await;
    saved.map_err(text)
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
