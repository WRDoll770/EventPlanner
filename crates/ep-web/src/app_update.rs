//! Bietet in der Desktop-App ein Update an, wenn der Server eines hat.

use std::time::Duration;

use ep_web_store::{app, is_desktop_app};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::sleep,
    dialog::DialogFrame,
    state::{Dialog, app_state},
};

/// So oft fragt die App nach Updates.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Und so bald noch einmal, wenn der Server gerade nicht erreichbar ist.
const RETRY: Duration = Duration::from_secs(10 * 60);

/// Fragt beim Start und danach regelmäßig. Ohne Update ist hier nichts zu sehen.
#[component]
pub fn AppUpdateHint() -> impl IntoView {
    let state = app_state();
    let update = RwSignal::new(None);
    if is_desktop_app() {
        spawn_local(async move {
            loop {
                let answer = app::find_update().await;
                let pause = if answer.is_ok() { CHECK_EVERY } else { RETRY };
                // Klappt es nicht, bleibt ein schon gefundenes Update stehen.
                if let Ok(found) = answer
                    && update.try_set(found).is_some()
                {
                    return;
                }
                sleep(pause).await;
            }
        });
    }
    move || {
        let update = update.get()?;
        let commit = update.commit.map(|commit| format!(" ({commit})"));
        // Manche Dateien kennt nur diese Seite. Ein Neustart verlöre sie.
        let is_uploading = move || state.uploads.has_unsaved();
        Some(view! {
            <section class="update" aria-label="Update der App">
                <p>"Neue Version" {commit} ". Beim Update startet die App neu."</p>
                <Show when=is_uploading>
                    <p>"Das geht, sobald unter „Dateien“ und „GDTF“ nichts mehr hochlädt, das nicht auf diesem Rechner gespeichert ist."</p>
                </Show>
                <button
                    class="button"
                    disabled=is_uploading
                    on:click=move |_| state.dialog.set(Some(Dialog::AppUpdate))
                >
                    "Update"
                </button>
            </section>
        })
    }
}

/// Installiert das Update sofort. Solange das Fenster offen ist, kann niemand etwas
/// eingeben, das beim Neustart verloren ginge.
#[component]
pub fn AppUpdateDialog() -> impl IntoView {
    let state = app_state();
    let problem = RwSignal::new(None::<String>);
    let is_running = move || problem.with(Option::is_none);
    let install = move || {
        problem.set(None);
        spawn_local(async move {
            // Klappt es, startet die App neu, und diese Seite ist weg.
            if let Err(error) = app::install_update().await {
                problem.try_set(Some(error.to_string()));
            }
        });
    };
    install();
    let close = move || state.dialog.set(None);
    view! {
        <DialogFrame
            title="App aktualisieren"
            may_close=Callback::new(move |()| !is_running())
            on_close=move |()| close()
        >
            <p role="status">
                {move || {
                    is_running()
                        .then_some(
                            "Das Update wird geladen und installiert. Das kann ein paar Minuten \
                             dauern. Danach startet die App von selbst neu.",
                        )
                }}
            </p>
            <p role="alert" class="problem">{problem}</p>
            <p>"Deine Einträge bleiben erhalten, auch wenn sie noch nicht auf dem Server sind."</p>
            <Show when=move || !is_running()>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>
                        "Schließen"
                    </button>
                    <button type="button" class="button primary" on:click=move |_| install()>
                        "Noch einmal"
                    </button>
                </div>
            </Show>
        </DialogFrame>
    }
}
