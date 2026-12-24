use ep_web_store::is_desktop_app;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    api, browser::go_to, dialog::DialogFrame, format::count, route::Route, session,
    state::app_state, temp_share::use_sharing,
};

/// Meldet ab und warnt vorher, wenn noch nicht alles auf dem Server ist.
#[component]
pub fn SignOutDialog() -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let close = move || state.dialog.set(None);

    let sign_out = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            match api::sign_out().await {
                Ok(()) => {
                    session::forget_everywhere();
                    // Die nächste Person soll nicht auf derselben Seite landen.
                    go_to(Route::Projects);
                    let _ = window().location().reload();
                }
                Err(error) => {
                    sending.set(false);
                    problem.set(Some(format!("Du bist noch angemeldet. {}", error.text())));
                }
            }
        });
    };
    // Was Server 2 schon hat, gibt er später selbst an Server 1.
    let only_here = move || state.waiting.get().saturating_sub(state.on_second.get());
    let warning = move || match only_here() {
        0 => None,
        waiting => {
            let waiting = i64::try_from(waiting).unwrap_or(i64::MAX);
            let entries = count(waiting, "Eintrag ist", "Einträge sind");
            let files = match state.uploads.waiting() + state.handed.waiting() {
                0 => String::new(),
                files => {
                    let files = i64::try_from(files).unwrap_or(i64::MAX);
                    let files = count(files, "Datei", "Dateien");
                    format!(", darunter {files} für Projekte")
                }
            };
            Some(view! {
                <p class="warning">
                    {entries}
                    " noch nicht auf dem Server"
                    {files}
                    ". Niemand sonst kann das sehen, und du selbst erst "
                    {if is_desktop_app() {
                        "wieder, wenn du dich auf diesem Rechner anmeldest."
                    } else {
                        "wieder, wenn du dich in diesem Browser anmeldest. Lösch bis dahin keine \
                         Browserdaten."
                    }}
                </p>
            })
        }
    };
    let sharing = use_sharing();
    let share_warning = move || {
        sharing.is_busy().then(|| {
            view! { <p class="warning">"Du teilst gerade Dateien. Beim Abmelden endet das."</p> }
        })
    };
    let upload_warning = move || {
        state.uploads.has_unsaved().then(|| {
            view! {
                <p class="warning">
                    "Es werden noch Dateien hochgeladen. Beim Abmelden bricht das ab, und du musst sie neu auswählen."
                </p>
            }
        })
    };
    let offline_hint = move || {
        state.offline.has_any().then(|| {
            view! {
                <p>
                    "Deine Offline-Dateien löscht die App dabei von diesem Rechner. Meldest du dich hier wieder an, lädt sie sie neu."
                </p>
            }
        })
    };
    let has_waiting = move || only_here() > 0;
    view! {
        <DialogFrame title="Abmelden?" on_close=move |()| close()>
            {warning}
            {upload_warning}
            {share_warning}
            {offline_hint}
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button
                    type="button"
                    class="button"
                    class:danger=has_waiting
                    class:primary=move || !has_waiting()
                    disabled=sending
                    on:click=sign_out
                >
                    {move || if has_waiting() { "Trotzdem abmelden" } else { "Abmelden" }}
                </button>
            </div>
        </DialogFrame>
    }
}
