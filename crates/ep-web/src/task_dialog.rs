//! Eigene Aufgaben anlegen und umbenennen.

use ep_core::{Id, Project, Task, TaskTitle, UpdateError};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    form::{Field, changed_text, described, focus},
    state::{Deletion, Dialog, app_state, on},
};

const NEW_TASK: &str = "new-task";
const TITLE: &str = "task-title";

/// Eingabezeile unter den Aufgaben. Der Fokus bleibt darin, damit man mehrere
/// hintereinander eintippen kann.
#[component]
pub fn NewTask(project: Id) -> impl IntoView {
    let state = app_state();
    let text = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let entered = text.get_untracked();
        let title = match TaskTitle::new(&entered) {
            Ok(title) => title,
            Err(problem) => {
                error.set(Some(problem.to_string()));
                focus(NEW_TASK);
                return;
            }
        };
        saving.set(true);
        error.set(None);
        spawn_local(async move {
            let result = match new_id() {
                Err(error) => Err(error),
                Ok(id) => {
                    state
                        .write(|history| {
                            if Project::find(history, project).is_none() {
                                return Err("Das Projekt wurde inzwischen gelöscht.");
                            }
                            Ok(on(Task::object(project, id), title.create()))
                        })
                        .await
                }
            };
            // Die Seite kann inzwischen gewechselt haben, dann gibt es das Feld
            // nicht mehr.
            let _ = saving.try_set(false);
            let problem = match result {
                Ok(Ok(())) => {
                    // Schon weitergetippt? Dann bleibt das stehen.
                    if text.try_get_untracked().as_ref() == Some(&entered) {
                        text.set(String::new());
                    }
                    focus(NEW_TASK);
                    return;
                }
                Ok(Err(text)) => text.to_owned(),
                Err(problem) => problem.to_string(),
            };
            let _ = error.try_set(Some(format!("Nicht gespeichert. {problem}")));
        });
    };
    view! {
        <form class="new-task" novalidate on:submit=on_submit>
            <Field id=NEW_TASK label="Neue Aufgabe" error=error>
                <input id=NEW_TASK bind:value=text autocomplete="off" {..described(NEW_TASK, error.into())} />
            </Field>
            <button type="submit" class="button">"Hinzufügen"</button>
        </form>
    }
}

#[component]
pub fn TaskDialog(project: Id, task: Task) -> impl IntoView {
    let state = app_state();
    let text = RwSignal::new(task.title.clone());
    // Der Stand, den die Person gesehen hat.
    let seen = RwSignal::new(task);
    let error = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let is_dirty = move |()| text.read_untracked().trim() != seen.read_untracked().title;

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let title = match TaskTitle::new(&text.read_untracked()) {
            Ok(title) => title,
            Err(problem) => {
                error.set(Some(problem.to_string()));
                focus(TITLE);
                return;
            }
        };
        saving.set(true);
        error.set(None);
        spawn_local(async move {
            let before = seen.get_untracked();
            let result = state
                .write(|history| {
                    let now = Task::find(history, project, before.id);
                    let actions = title
                        .rename(&before, now.as_ref())
                        .map_err(|problem| (problem, now))?;
                    Ok(on(Task::object(project, before.id), actions))
                })
                .await;
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify("Aufgabe gespeichert.");
                }
                Ok(Err((UpdateError::ChangedMeanwhile(_), Some(now)))) => {
                    error.set(Some(changed_text([("Aufgabe", now.title.clone())])));
                    seen.set(now);
                }
                Ok(Err(_)) => error.set(Some("Die Aufgabe wurde inzwischen gelöscht.".to_owned())),
                Err(problem) => error.set(Some(format!("Nicht gespeichert. {problem}"))),
            }
        });
    };

    view! {
        <DialogFrame title="Aufgabe bearbeiten" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field id=TITLE label="Aufgabe" error=error>
                    <input id=TITLE bind:value=text autocomplete="off" {..described(TITLE, error.into())} />
                </Field>
                <div class="actions">
                    <button type="button" class="button danger" on:click=move |_| {
                        let deletion = Deletion::Task(project, seen.get_untracked());
                        state.dialog.set(Some(Dialog::Delete(deletion)));
                    }>"Löschen"</button>
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}
