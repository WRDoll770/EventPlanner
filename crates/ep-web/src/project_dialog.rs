use ep_core::{
    Date, Day, Project, ProjectDetails, ProjectDraft, ProjectError, ProjectField, UpdateError,
};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    browser::go_to,
    dialog::DialogFrame,
    route::Route,
    state::{AppState, app_state},
};

/// Legt ein Projekt an oder bearbeitet `project`.
#[component]
pub fn ProjectDialog(project: Option<Project>) -> impl IntoView {
    let state = app_state();
    let is_new = project.is_none();
    let form = Form::new(project.as_ref());
    // Der Stand, den die Person gesehen hat.
    let seen = RwSignal::new(project);
    let errors = RwSignal::new(Vec::<ProjectError>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let asks_to_discard = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_escape = move |()| {
        let original = seen
            .get_untracked()
            .as_ref()
            .map_or_else(ProjectDraft::default, ProjectDraft::from);
        let is_unchanged = form.draft() == original;
        asks_to_discard.set(!is_unchanged);
        is_unchanged
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        asks_to_discard.set(false);
        let details = match form.draft().check() {
            Ok(details) => details,
            Err(found) => {
                let first = found.first().copied();
                errors.set(found);
                if let Some(input) = first.map(input_id) {
                    focus(input);
                }
                return;
            }
        };
        errors.set(Vec::new());
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            match save(state, seen.get_untracked(), details).await {
                Ok(()) => close(),
                Err(Problem::Text(text)) => problem.set(Some(text)),
                Err(Problem::Changed(now, fields)) => {
                    if let Some(before) = seen.get_untracked() {
                        let mut draft = form.draft();
                        draft.rebase(&before, &now);
                        form.fill(&draft);
                    }
                    problem.set(Some(changed_text(&now, &fields)));
                    seen.set(Some(*now));
                }
            }
            saving.set(false);
        });
    };

    let error_for = move |matches: fn(ProjectError) -> bool| {
        Signal::derive(move || {
            let errors = errors.read();
            let error = errors.iter().copied().find(|error| matches(*error));
            error.map(|error| error.to_string())
        })
    };
    let name_error = error_for(|error| input_id(error) == NAME);
    let location_error = error_for(|error| input_id(error) == LOCATION);
    let first_error = error_for(|error| input_id(error) == FIRST);
    let last_error = error_for(|error| input_id(error) == LAST);
    let note_error = error_for(|error| input_id(error) == NOTE);

    view! {
        <DialogFrame
            title=if is_new { "Neues Projekt" } else { "Projekt bearbeiten" }
            on_escape
            on_close=move |()| close()
        >
            // Eigene Prüfung, damit alle Hinweise deutsch und gleichzeitig dastehen.
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=name_error>
                    <input id=NAME autocomplete="off" bind:value=form.name {..described(NAME, name_error)} />
                </Field>
                <Field id=LOCATION label="Location (kann später folgen)" error=location_error>
                    <input id=LOCATION autocomplete="off" bind:value=form.location {..described(LOCATION, location_error)} />
                </Field>
                <div class="pair">
                    <Field id=FIRST label="Von, mit Aufbau" error=first_error>
                        <input id=FIRST type="date" max="9999-12-31" bind:value=form.first {..described(FIRST, first_error)} />
                    </Field>
                    <Field id=LAST label="Bis, mit Abbau" error=last_error>
                        // Der Kalender öffnet sich dadurch gleich im richtigen Monat.
                        <input id=LAST type="date" min=form.first max="9999-12-31" bind:value=form.last {..described(LAST, last_error)} />
                    </Field>
                </div>
                <Field id=NOTE label="Notiz" error=note_error>
                    <textarea id=NOTE rows="3" bind:value=form.note {..described(NOTE, note_error)}></textarea>
                </Field>
                <p role="alert" class="problem">
                    {problem}
                    {move || asks_to_discard.get().then_some("Deine Eingaben sind noch nicht gespeichert.")}
                </p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>
                        {move || if asks_to_discard.get() { "Verwerfen" } else { "Abbrechen" }}
                    </button>
                    <button type="submit" class="button primary" disabled=saving>
                        {if is_new { "Anlegen" } else { "Speichern" }}
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

const NAME: &str = "project-name";
const LOCATION: &str = "project-location";
const FIRST: &str = "project-first";
const LAST: &str = "project-last";
const NOTE: &str = "project-note";

/// Das Eingabefeld, zu dem ein Fehler gehört.
fn input_id(error: ProjectError) -> &'static str {
    match error {
        ProjectError::NameMissing | ProjectError::TooLong(ProjectField::Name) => NAME,
        ProjectError::TooLong(ProjectField::Location) => LOCATION,
        ProjectError::FirstDayMissing => FIRST,
        ProjectError::LastDayMissing
        | ProjectError::EndsBeforeStart
        | ProjectError::TooLong(ProjectField::Period) => LAST,
        ProjectError::TooLong(ProjectField::Note) => NOTE,
    }
}

fn focus(id: &str) {
    use wasm_bindgen::JsCast;
    let input = document()
        .get_element_by_id(id)
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(input) = input {
        let _ = input.focus();
    }
}

#[component]
fn Field(
    id: &'static str,
    label: &'static str,
    error: Signal<Option<String>>,
    children: Children,
) -> impl IntoView {
    view! {
        <div class="field">
            <label for=id>{label}</label>
            {children()}
            <p id=error_id(id) class="problem">{error}</p>
        </div>
    }
}

fn error_id(input: &str) -> String {
    format!("{input}-error")
}

/// Verbindet ein Eingabefeld für Screenreader mit seinem Fehlertext.
fn described(
    input: &'static str,
    error: Signal<Option<String>>,
) -> impl leptos::attr::Attribute + Clone {
    view! {
        <{..}
            aria-describedby=error_id(input)
            aria-invalid=move || error.read().is_some().then_some("true")
        />
    }
}

/// Die Texte in den Eingabefeldern.
#[derive(Clone, Copy)]
struct Form {
    name: RwSignal<String>,
    location: RwSignal<String>,
    first: RwSignal<String>,
    last: RwSignal<String>,
    note: RwSignal<String>,
}

impl Form {
    fn new(project: Option<&Project>) -> Self {
        let form = Self {
            name: RwSignal::default(),
            location: RwSignal::default(),
            first: RwSignal::default(),
            last: RwSignal::default(),
            note: RwSignal::default(),
        };
        if let Some(project) = project {
            form.fill(&project.into());
        }
        form
    }

    fn fill(self, draft: &ProjectDraft) {
        let text =
            |day: Option<Day>| day.map_or_else(String::new, |day| Date::from(day).to_string());
        self.name.set(draft.name.clone());
        self.location.set(draft.location.clone());
        self.first.set(text(draft.first));
        self.last.set(text(draft.last));
        self.note.set(draft.note.clone());
    }

    fn draft(self) -> ProjectDraft {
        let day = |text: RwSignal<String>| Date::from_iso(&text.read_untracked())?.to_day();
        ProjectDraft {
            name: self.name.get_untracked(),
            location: self.location.get_untracked(),
            first: day(self.first),
            last: day(self.last),
            note: self.note.get_untracked(),
        }
    }
}

enum Problem {
    Text(String),
    /// Der jetzige Stand und die Angaben, die sich überschneiden.
    Changed(Box<Project>, Vec<ProjectField>),
}

async fn save(
    state: AppState,
    seen: Option<Project>,
    details: ProjectDetails,
) -> Result<(), Problem> {
    let not_saved =
        |error: &dyn std::fmt::Display| Problem::Text(format!("Nicht gespeichert. {error}"));
    let id = match &seen {
        Some(project) => project.id,
        None => new_id().map_err(|error| not_saved(&error))?,
    };
    let result = state
        .write(Project::object(id), |history| match &seen {
            None => Ok(details.create()),
            Some(before) => {
                let now = Project::find(history, id).map(Box::new);
                details
                    .update(before, now.as_deref())
                    .map_err(|error| (error, now))
            }
        })
        .await
        .map_err(|error| not_saved(&error))?;
    match result {
        Ok(()) if seen.is_none() => {
            state.notify("Projekt angelegt.");
            go_to(Route::Project(id));
            Ok(())
        }
        Ok(()) => {
            state.notify("Projekt gespeichert.");
            Ok(())
        }
        Err((UpdateError::ChangedMeanwhile(fields), Some(now))) => {
            Err(Problem::Changed(now, fields))
        }
        Err(_) => Err(Problem::Text(
            "Nicht gespeichert. Das Projekt wurde inzwischen gelöscht.".to_owned(),
        )),
    }
}

/// Zeigt, was jemand anderes eingetragen hat, bevor es überschrieben wird.
fn changed_text(now: &Project, fields: &[ProjectField]) -> String {
    let values: Vec<String> = fields
        .iter()
        .map(|field| {
            let (label, value) = match field {
                ProjectField::Name => ("Name", now.name.clone()),
                ProjectField::Location => ("Location", now.location.clone()),
                ProjectField::Period => (
                    "Dauer",
                    now.period.map(crate::format::period).unwrap_or_default(),
                ),
                ProjectField::Note => ("Notiz", now.note.clone()),
            };
            if value.is_empty() {
                format!("{label}: leer")
            } else {
                format!("{label}: „{value}“")
            }
        })
        .collect();
    format!(
        "Noch nicht gespeichert, denn inzwischen wurde etwas anderes eingetragen. {}. \
         Mit „Speichern“ gelten deine Angaben.",
        values.join(", ")
    )
}
