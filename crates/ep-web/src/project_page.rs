use ep_core::{Id, Project};
use leptos::prelude::*;

use crate::{
    browser::today,
    format,
    project_list::{display_name, location_text},
    route::Route,
    state::{Dialog, app_state},
};

#[component]
pub fn ProjectPage(id: Id) -> impl IntoView {
    let state = app_state();
    let project = Memo::new(move |_| {
        state
            .projects
            .with(|projects| projects.iter().find(|project| project.id == id).cloned())
    });
    view! {
        <a class="back" href=Route::Projects.to_string()>"Alle Projekte"</a>
        {move || match project.get() {
            Some(project) => view! { <Overview project /> }.into_any(),
            None => view! { <Missing /> }.into_any(),
        }}
    }
}

#[component]
fn Overview(project: Project) -> impl IntoView {
    let state = app_state();
    let name = display_name(&project);
    document().set_title(&format!("{name}, Event Planner"));
    let duration = project.period.map_or(
        view! { <dd>"Fehlt, bitte eintragen"</dd> }.into_any(),
        |period| {
            view! {
                <dd>
                    {format::period(period)} " (" {format::length(period)} ")"
                    <span class="soft">{format::progress(period, today())}</span>
                </dd>
            }
            .into_any()
        },
    );
    let (for_edit, for_delete) = (project.clone(), project.clone());
    view! {
        <div class="head">
            <h1>{name}</h1>
            <button class="button" on:click=move |_| {
                state.dialog.set(Some(Dialog::Edit(for_edit.clone())));
            }>"Bearbeiten"</button>
            <button class="button danger" on:click=move |_| {
                state.dialog.set(Some(Dialog::Delete(for_delete.clone())));
            }>"Löschen"</button>
        </div>
        <dl class="facts">
            <div><dt>"Location"</dt><dd>{location_text(&project)}</dd></div>
            <div><dt>"Dauer mit Auf- und Abbau"</dt>{duration}</div>
            {(!project.note.is_empty())
                .then(|| {
                    view! {
                        <div><dt>"Notiz"</dt><dd class="note-text">{project.note.clone()}</dd></div>
                    }
                })}
        </dl>
    }
}

#[component]
fn Missing() -> impl IntoView {
    document().set_title("Projekt nicht gefunden, Event Planner");
    view! {
        <h1>"Dieses Projekt gibt es hier nicht"</h1>
        <p>"Es wurde gelöscht oder in einem anderen Browser angelegt."</p>
    }
}
