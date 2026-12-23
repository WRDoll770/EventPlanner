use ep_core::{Id, Project};
use ep_planner::{LimitsDraft, Problem, field};
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::Settings;

use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    power::{
        plan_of,
        save::{edit, error_for, show_failure, write},
    },
    state::app_state,
};

const MAX_PER_LINE: &str = "dmx-max-per-line";
const MAX_LENGTH: &str = "dmx-max-length";
const SLACK: &str = "dmx-slack";

/// Ändert, ab wann eine DMX-Linie als zu lang gilt.
#[component]
pub fn LimitsDialog(project: Id) -> impl IntoView {
    let state = app_state();
    let before = plan_of(state, project).with_untracked(|plan| plan.settings.clone());
    let form = Form::new(&(&before).into());
    let seen = StoredValue::new(before);
    let problems = RwSignal::new(Vec::<Problem>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let before = seen.get_value();
        let checked = form.draft().check(&before);
        problems.set(checked.as_ref().err().cloned().unwrap_or_default());
        let Ok(new) = checked else {
            problem.set(Some("Bitte prüf die markierten Angaben.".to_owned()));
            return;
        };
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let object = Project::object(project);
            let result = write(state, project, |history| {
                edit(history, object, &before, &new)
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Grenzen gespeichert.");
                }
                Err(failure) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, project, |merged| {
                        form.fill(&merged.into());
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    let count_error = error_for(problems, field::MAX_PER_LINE);
    let length_error = error_for(problems, field::MAX_LINE_LENGTH);
    let slack_error = error_for(problems, field::CABLE_SLACK);

    view! {
        <DialogFrame
            title="Grenzen für DMX-Linien"
            is_dirty=move |()| form.draft() != LimitsDraft::from(&seen.get_value())
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <div class="pair">
                    <Field id=MAX_PER_LINE label="Höchstens Geräte je Linie" error=count_error>
                        <input id=MAX_PER_LINE inputmode="numeric" autocomplete="off" bind:value=form.max_per_line {..described(MAX_PER_LINE, count_error)} />
                    </Field>
                    <Field id=MAX_LENGTH label="Höchstens Meter je Linie" error=length_error>
                        <input id=MAX_LENGTH inputmode="decimal" autocomplete="off" bind:value=form.max_line_m {..described(MAX_LENGTH, length_error)} />
                    </Field>
                    <Field id=SLACK label="Zugabe je Kabel in m" error=slack_error>
                        <input id=SLACK inputmode="decimal" autocomplete="off" bind:value=form.slack_m {..described(SLACK, slack_error)} />
                    </Field>
                </div>
                <p class="soft">
                    "Mehr Geräte je Linie sind möglich, dann erscheint eine Warnung. Der Vorschlag nutzt das nur, wenn sonst Ausgänge fehlen."
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| {
                        form.fill(&(&Settings::default()).into());
                    }>"Vorgaben einsetzen"</button>
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

/// Die Eingaben im Fenster.
#[derive(Clone, Copy)]
struct Form {
    max_per_line: RwSignal<String>,
    max_line_m: RwSignal<String>,
    slack_m: RwSignal<String>,
}

impl Form {
    fn new(draft: &LimitsDraft) -> Self {
        Self {
            max_per_line: RwSignal::new(draft.max_per_line.clone()),
            max_line_m: RwSignal::new(draft.max_line_m.clone()),
            slack_m: RwSignal::new(draft.slack_m.clone()),
        }
    }

    fn fill(self, draft: &LimitsDraft) {
        self.max_per_line.set(draft.max_per_line.clone());
        self.max_line_m.set(draft.max_line_m.clone());
        self.slack_m.set(draft.slack_m.clone());
    }

    fn draft(self) -> LimitsDraft {
        LimitsDraft {
            max_per_line: self.max_per_line.get_untracked(),
            max_line_m: self.max_line_m.get_untracked(),
            slack_m: self.slack_m.get_untracked(),
        }
    }
}
