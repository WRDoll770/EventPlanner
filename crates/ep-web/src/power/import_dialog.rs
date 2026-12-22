use ep_core::Id;
use ep_planner::{Merged, merge};
use ep_web_store::new_id;
use js_sys::Uint8Array;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::import::{Import, import_mvr};
use wasm_bindgen_futures::JsFuture;

use super::save::{Failure, not_saved, write};
use crate::{dialog::DialogFrame, form::Field, format::count, state::app_state};

const FILE: &str = "import-file";
/// Größere Dateien passen im Browser nicht sicher in den Speicher.
const MAX_MEGABYTES: f64 = 300.0;

/// Liest eine MVR-Datei und übernimmt nach einem Blick darauf ihre Geräte.
#[component]
pub fn ImportDialog(project: Id) -> impl IntoView {
    let state = app_state();
    let import = RwSignal::new(None::<Import>);
    let file_error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_file = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        import.set(None);
        file_error.set(None);
        problem.set(None);
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let result = read(&file).await;
            // Inzwischen kann eine andere Datei gewählt sein.
            let chosen = input.files().and_then(|files| files.get(0));
            if chosen.as_ref() != Some(&file) {
                return;
            }
            busy.set(false);
            match result {
                Ok(found) => import.set(Some(found)),
                Err(text) => file_error.set(Some(text)),
            }
        });
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let Some(found) = import.get_untracked() else {
            file_error.set(Some("Bitte wähle zuerst eine Datei.".to_owned()));
            return;
        };
        busy.set(true);
        problem.set(None);
        spawn_local(async move {
            let mut report = String::new();
            let result = write::<()>(state, project, |history| {
                let merged = merge(history, project, &found, new_id).map_err(not_saved)?;
                report = outcome(&merged);
                Ok(merged.changes)
            })
            .await;
            busy.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify(report);
                }
                Err(Failure::Text(text)) => problem.set(Some(text)),
                Err(Failure::Changed(..)) => {}
            }
        });
    };

    view! {
        <DialogFrame
            title="Geräte aus MVR laden"
            is_dirty=move |()| import.read_untracked().is_some()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=FILE label="MVR-Datei" error=file_error>
                    <input id=FILE type="file" accept=".mvr" on:change=on_file aria-describedby="import-file-error" />
                </Field>
                <p class="soft">
                    "Die Leistung in Watt steht nicht in der Datei oder nur manchmal in den Geräteprofilen. "
                    "Tongeräte fehlen meist ganz."
                </p>
                <p role="status">
                    {move || match import.read().as_ref() {
                        Some(import) => summary(import),
                        None if busy.get() => "Wird gelesen …".to_owned(),
                        None => String::new(),
                    }}
                </p>
                {move || {
                    let notes = import.read().as_ref().map(|import| import.notes.clone());
                    let notes = notes.unwrap_or_default();
                    (!notes.is_empty())
                        .then(|| {
                            let notes = notes.into_iter();
                            view! {
                                <div class="warning">
                                    <p>"Hinweise zur Datei"</p>
                                    <ul>{notes.map(|note| view! { <li>{note}</li> }).collect_view()}</ul>
                                </div>
                            }
                        })
                }}
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button
                        type="submit"
                        class="button primary"
                        disabled=move || busy.get() || import.read().is_none()
                    >
                        "Übernehmen"
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

async fn read(file: &web_sys::File) -> Result<Import, String> {
    if file.size() > MAX_MEGABYTES * 1024.0 * 1024.0 {
        return Err(format!("Die Datei ist größer als {MAX_MEGABYTES} MB."));
    }
    let buffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| "Die Datei ließ sich nicht öffnen.".to_owned())?;
    let import = import_mvr(&Uint8Array::new(&buffer).to_vec())?;
    if import.fixtures.is_empty() {
        return Err("In der Datei sind keine Geräte.".to_owned());
    }
    Ok(import)
}

fn summary(import: &Import) -> String {
    let fixtures = count(import.fixtures.len() as i64, "Gerät", "Geräte");
    let types = count(import.types.len() as i64, "Gerätetyp", "Gerätetypen");
    let missing = import.types.iter().filter(|kind| kind.watts.is_none());
    let missing = match missing.count() {
        0 => String::new(),
        types => format!(" Bei {types} davon fehlt die Leistung."),
    };
    let lines = match import.lines.len() as i64 {
        0 => String::new(),
        lines => format!(" Dazu {}.", count(lines, "DMX-Linie", "DMX-Linien")),
    };
    format!("{fixtures} von {types} gefunden.{missing}{lines}")
}

fn outcome(merged: &Merged) -> String {
    let added = count(merged.added as i64, "Gerät", "Geräte");
    let mut text = match merged.known {
        0 => format!("{added} übernommen."),
        known => {
            format!("{added} übernommen. {known} waren schon da und bleiben, wie sie sind.")
        }
    };
    if merged.lines > 0 {
        let lines = count(merged.lines as i64, "DMX-Linie", "DMX-Linien");
        text += &format!(" Dazu {lines}.");
    }
    if merged.known_lines > 0 {
        let lines = count(merged.known_lines as i64, "DMX-Linie", "DMX-Linien");
        text += &format!(" {lines} ausgelassen, weil Geräte darin schon verkabelt sind.");
    }
    text
}
