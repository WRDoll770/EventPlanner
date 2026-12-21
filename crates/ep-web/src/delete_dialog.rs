use ep_core::{Action, Project};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::go_to, dialog::DialogFrame, project_list::display_name, route::Route, state::app_state,
};

#[component]
pub fn DeleteDialog(project: Project) -> impl IntoView {
    let state = app_state();
    let saving = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let close = move || state.dialog.set(None);
    let project = RwSignal::new(project);

    let delete = move |_| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        let shown = project.get_untracked();
        spawn_local(async move {
            let result = state
                .write(Project::object(shown.id), |history| {
                    match Project::find(history, shown.id) {
                        // Schon in einem anderen Tab gelöscht.
                        None => Ok(Vec::new()),
                        Some(now) if now == shown => Ok(vec![Action::Delete]),
                        Some(now) => Err(now),
                    }
                })
                .await;
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify(format!("„{}“ ist gelöscht.", display_name(&shown)));
                    go_to(Route::Projects);
                }
                Ok(Err(now)) => {
                    project.set(now);
                    problem.set(Some(
                        "Das Projekt wurde inzwischen geändert. Möchtest du es trotzdem löschen?"
                            .to_owned(),
                    ));
                }
                Err(error) => problem.set(Some(format!("Nicht gelöscht. {error}"))),
            }
        });
    };

    view! {
        <DialogFrame title="Projekt löschen?" on_escape=|()| true on_close=move |()| close()>
            <p>
                {move || {
                    format!(
                        "„{}“ verschwindet mit allen Angaben. Wiederherstellen geht noch nicht.",
                        display_name(&project.read()),
                    )
                }}
            </p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button type="button" class="button danger" disabled=saving on:click=delete>
                    "Löschen"
                </button>
            </div>
        </DialogFrame>
    }
}
