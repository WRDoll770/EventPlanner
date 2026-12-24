//! Übergibt Projekte, die ohne Server entstanden sind, an den Server. Das gibt
//! es nur in der Desktop-App.

use std::collections::BTreeSet;

use ep_core::{Id, Project};
use ep_web_store::app;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    desktop::local_projects,
    dialog::DialogFrame,
    format::count,
    project_list::{display_name, period_text},
    session::use_session,
    shared_model,
    state::{Dialog, app_state},
};

fn text(number: usize, one: &str, many: &str) -> String {
    count(i64::try_from(number).unwrap_or(i64::MAX), one, many)
}

/// Weist auf Projekte hin, die nur auf diesem Rechner liegen.
#[component]
pub fn LocalProjectsHint() -> impl IntoView {
    let state = app_state();
    move || {
        let number = state.local_projects.read().len();
        (number > 0).then(|| {
            view! {
                <div class="local-projects">
                    <p>{text(number, "Projekt liegt", "Projekte liegen")} " nur auf diesem Rechner."</p>
                    <button class="button" on:click=move |_| {
                        state.dialog.set(Some(Dialog::HandOver));
                    }>"Projekte auswählen"</button>
                </div>
            }
        })
    }
}

#[component]
pub fn HandOverDialog() -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let chosen = RwSignal::new(BTreeSet::<Id>::new());
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let today = crate::browser::today();

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        let projects = chosen.get_untracked();
        if projects.is_empty() {
            problem.set(Some("Wähl mindestens ein Projekt aus.".to_owned()));
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = app::hand_over(&projects).await;
            state.local_projects.set(local_projects().await);
            state.reload().await;
            sending.set(false);
            match result {
                Ok(()) => {
                    let models = shared_model::take_over(state, session, &projects).await;
                    if let Err(error) = models {
                        state.alert.set(Some(format!(
                            "Die 3D-Modelle sind nicht mitgekommen. Wähl sie in den Projekten \
                             unter „3D“ noch einmal aus. {error}"
                        )));
                    }
                    close();
                    let projects = text(projects.len(), "Projekt", "Projekte");
                    state.notify(format!("{projects} übernommen."));
                }
                Err(error) => problem.set(Some(format!("Nicht übernommen. {error}"))),
            }
        });
    };
    let row = move |project: Project| {
        let id = project.id;
        view! {
            <li>
                <label class="check">
                    <input
                        type="checkbox"
                        prop:checked=move || chosen.read().contains(&id)
                        on:change=move |event| {
                            let is_chosen = event_target_checked(&event);
                            chosen
                                .update(|chosen| {
                                    if is_chosen {
                                        chosen.insert(id);
                                    } else {
                                        chosen.remove(&id);
                                    }
                                });
                        }
                    />
                    <span class="row-text">
                        <b>{display_name(&project)}</b>
                        <span>{period_text(project.period, today)}</span>
                    </span>
                </label>
            </li>
        }
    };
    // Nur der Stand beim Öffnen, sonst verschwänden Zeilen beim Ankreuzen.
    let rows: Vec<_> = state
        .local_projects
        .get_untracked()
        .into_iter()
        .map(row)
        .collect();
    view! {
        <DialogFrame title="Welche Projekte sollen auf den Server?" on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <p>
                    "Alle, die auf dem Server angemeldet sind, sehen sie danach. Das Material von "
                    "ihren Packlisten kommt mit, und ihre Dateien laden danach nach und nach hoch."
                </p>
                <ul class="rows">{rows}</ul>
                <p class="hint">
                    "Ohne Server findest du sie danach unter „Gelöschtes“. Was du nicht auswählst, "
                    "bleibt nur auf diesem Rechner."
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=sending>"Übernehmen"</button>
                </div>
            </form>
        </DialogFrame>
    }
}
