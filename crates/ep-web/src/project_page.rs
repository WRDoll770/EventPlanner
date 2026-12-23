use ep_core::{Area, ChatTarget, Id, Permission, Project, ProjectField};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::today,
    calendar::ExportButton,
    chat_page::ChatView,
    checklist::ProjectChecklistView,
    dmx::DmxPage,
    field_history::{FieldTools, has_history},
    files::FilesPage,
    format,
    model_page::ModelPage,
    packing_list::PackingList,
    power::PowerPage,
    project_access_page::ProjectAccessPage,
    project_list::{display_name, location_text},
    rights::{RightsHint, may_in},
    route::Route,
    session::use_session,
    state::{Data, Deletion, Dialog, app_state},
};

/// Bereich innerhalb eines Projekts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Overview,
    PackingList,
    Power,
    Dmx,
    Model,
    /// Dateien, ganz oben oder in diesem Ordner.
    Files(Option<Id>),
    Chat,
    /// Wer hier was darf. Nur für Owner und Admins.
    Access,
}

#[component]
pub fn ProjectPage(id: Id, tab: Tab) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let project = Memo::new(move |_| {
        state
            .projects
            .with(|projects| projects.iter().find(|project| project.id == id).cloned())
    });
    let exists = Memo::new(move |_| project.read().is_some());
    // Wer ein Projekt anlegt, wird Owner, sobald der Server es kennt.
    let is_waiting = Memo::new(move |_| {
        let object = Project::object(id);
        state.data.with(
            |data| matches!(data, Data::Ready(snapshot) if snapshot.waiting.contains(&object)),
        )
    });
    Effect::new(move |_| {
        if session.account_id().is_some() && !is_waiting.get() {
            spawn_local(session.recheck());
        }
    });
    view! {
        <a class="back" href=Route::Projects.to_string()>"Alle Projekte"</a>
        <Show when=move || exists.get() fallback=move || view! { <Missing id /> }>
            {move || project.get().map(|project| view! { <Head project /> })}
            // Dateien und der Chat haben eigene Rechte und sagen sie selbst.
            {(!matches!(tab, Tab::Files(_) | Tab::Chat | Tab::Access))
                .then(|| view! { <RightsHint area=Area::Projects project=id /> })}
            <nav class="tabs" aria-label="Bereiche des Projekts">
                <TabLink route=Route::Project(id) text="Überblick" on=tab == Tab::Overview />
                <TabLink route=Route::PackingList(id) text="Packliste" on=tab == Tab::PackingList />
                <TabLink route=Route::Power(id) text="Strom" on=tab == Tab::Power />
                <TabLink route=Route::Dmx(id) text="DMX" on=tab == Tab::Dmx />
                <TabLink route=Route::Model(id) text="3D" on=tab == Tab::Model />
                <TabLink route=Route::Files(id, None) text="Dateien" on=matches!(tab, Tab::Files(_)) />
                {state.chat.me().map(|_| view! {
                    <TabLink route=Route::ProjectChat(id) text="Chat" on=tab == Tab::Chat />
                })}
                <Show when=move || session.manages(id)>
                    <TabLink route=Route::Access(id) text="Zugriff" on=tab == Tab::Access />
                </Show>
            </nav>
            {match tab {
                Tab::Overview => view! {
                    {move || project.get().map(|project| view! { <Overview project /> })}
                    <ProjectChecklistView project=id />
                }
                .into_any(),
                Tab::PackingList => view! { <PackingList project=id /> }.into_any(),
                Tab::Power => view! { <PowerPage project=id /> }.into_any(),
                Tab::Dmx => view! { <DmxPage project=id /> }.into_any(),
                Tab::Model => view! { <ModelPage project=id /> }.into_any(),
                Tab::Files(folder) => view! { <FilesPage project=id folder /> }.into_any(),
                Tab::Access => view! { <ProjectAccessPage project=id /> }.into_any(),
                Tab::Chat => view! { <ChatView chat=ChatTarget::Project(id) /> }.into_any(),
            }}
        </Show>
    }
}

#[component]
fn TabLink(route: Route, text: &'static str, on: bool) -> impl IntoView {
    view! {
        <a href=route.to_string() class:on=on aria-current=on.then_some("page")>{text}</a>
    }
}

#[component]
fn Head(project: Project) -> impl IntoView {
    let state = app_state();
    let name = display_name(&project);
    document().set_title(&format!("{name}, Event Planner"));
    let id = project.id;
    let (for_edit, for_delete) = (project.clone(), project);
    let may_write = may_in(id, Permission::EditProjects);
    view! {
        <div class="head">
            <h1>{name}</h1>
            <Show when=move || may_write.get()>
                <button class="button primary" on:click=move |_| {
                    state.dialog.set(Some(Dialog::Plan(id)));
                }>"Material einplanen"</button>
                <button class="button" on:click={
                    let project = for_edit.clone();
                    move |_| state.dialog.set(Some(Dialog::EditProject(project.clone())))
                }>"Bearbeiten"</button>
                <button class="button danger" on:click={
                    let deletion = Deletion::Project(for_delete.clone());
                    move |_| state.dialog.set(Some(Dialog::Delete(deletion.clone())))
                }>"Löschen"</button>
            </Show>
        </div>
    }
}

#[component]
fn Overview(project: Project) -> impl IntoView {
    let state = app_state();
    let object = Project::object(project.id);
    let tools = move |field: ProjectField| {
        view! { <dd class="field-tools"><FieldTools object field=field.to_field() /></dd> }
    };
    // Auch eine geleerte Notiz bleibt stehen, sonst käme niemand an ihren Verlauf.
    let shows_note =
        !project.note.is_empty() || has_history(state, object, &ProjectField::Note.to_field());
    let note = if project.note.is_empty() {
        "Leer".to_owned()
    } else {
        project.note.clone()
    };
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
    view! {
        <dl class="facts">
            {has_history(state, object, &ProjectField::Name.to_field())
                .then(|| {
                    view! {
                        <div>
                            <dt>"Name"</dt>
                            <dd>{display_name(&project)}</dd>
                            {tools(ProjectField::Name)}
                        </div>
                    }
                })}
            <div>
                <dt>"Location"</dt>
                <dd>{location_text(&project)}</dd>
                {tools(ProjectField::Location)}
            </div>
            <div><dt>"Dauer mit Auf- und Abbau"</dt>{duration}{tools(ProjectField::Period)}</div>
            {shows_note
                .then(|| {
                    view! {
                        <div>
                            <dt>"Notiz"</dt>
                            <dd class="note-text">{note}</dd>
                            {tools(ProjectField::Note)}
                        </div>
                    }
                })}
        </dl>
        <div><ExportButton project=project.id /></div>
    }
}

#[component]
fn Missing(id: Id) -> impl IntoView {
    document().set_title("Projekt nicht gefunden, Event Planner");
    view! {
        <h1>"Dieses Projekt gibt es hier nicht"</h1>
        <p>"Es wurde gelöscht oder in einem anderen Browser angelegt."</p>
        <RightsHint area=Area::Projects project=id />
    }
}
