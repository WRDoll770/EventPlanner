use ep_core::{Id, ObjectRef};
use ep_planner::{MAX_OUTPUTS, NodeDraft, Problem, create, field, object, read_count};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::Node;

use super::position::{Position, PositionFields};
use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    power::{
        remove::Remove,
        save::{edit, error_for, not_saved, show_failure, write},
    },
    state::{app_state, on},
};

const NAME: &str = "node-name";
const COUNT: &str = "node-outputs";

/// Legt einen Node an oder bearbeitet ihn.
#[component]
pub fn NodeDialog(project: Id, node: Node, is_new: bool) -> impl IntoView {
    let state = app_state();
    let removable = (!is_new).then(|| node.clone());
    let original = StoredValue::new(NodeDraft::from(&node));
    let form = Form::new(&original.get_value());
    let seen = StoredValue::new(node);
    let problems = RwSignal::new(Vec::<Problem>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let checked = form.draft().check();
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
            let before = seen.get_value();
            let id = if is_new {
                new_id()
            } else {
                Ok(before.id.parse().unwrap_or(Id::from_u128(0)))
            };
            let result = match id {
                Err(error) => Err((Id::from_u128(0), not_saved(error))),
                Ok(id) => write(state, project, |history| {
                    let object = ObjectRef {
                        project,
                        object: id,
                    };
                    if is_new {
                        Ok(on(object, create(&new)))
                    } else {
                        edit(history, object, &before, &new)
                    }
                })
                .await
                .map_err(|failure| (id, failure)),
            };
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Node gespeichert.");
                }
                Err((id, failure)) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, id, |node| {
                        form.fill(&node.into());
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    let name_error = error_for(problems, field::NODE_NAME);
    let outputs_error = error_for(problems, field::NODE_OUTPUTS);

    view! {
        <DialogFrame
            title=if is_new { "Neuer Node" } else { "Node bearbeiten" }
            is_dirty=move |()| form.draft() != original.get_value()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=name_error>
                    <input id=NAME autocomplete="off" placeholder="Zum Beispiel Node Traverse 1" bind:value=form.name {..described(NAME, name_error)} />
                </Field>
                <PositionFields position=form.position problems />
                <Field id=COUNT label="Anzahl Ausgänge" error=outputs_error>
                    <input
                        id=COUNT
                        inputmode="numeric"
                        autocomplete="off"
                        prop:value=form.count
                        on:input=move |event| form.set_count(event_target_value(&event))
                        {..described(COUNT, outputs_error)}
                    />
                </Field>
                <details open=form.has_fixed()>
                    <summary>"Universen fest einstellen"</summary>
                    <p class="soft">
                        "Leer lassen, wenn der Vorschlag das Universum wählen darf."
                    </p>
                    <div class="outputs">
                        <For
                            each=move || 0..form.outputs.read().len()
                            key=|index| *index
                            let:index
                        >
                            <label>
                                {format!("Ausgang {}", index + 1)}
                                <input
                                    inputmode="numeric"
                                    autocomplete="off"
                                    placeholder="frei"
                                    prop:value=move || form.outputs.read().get(index).cloned()
                                    on:input=move |event| {
                                        if let Some(output) = form.outputs.write().get_mut(index) {
                                            *output = event_target_value(&event);
                                        }
                                    }
                                />
                            </label>
                        </For>
                    </div>
                </details>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    {removable
                        .and_then(|node| {
                            let object = object(project, &node.id)?;
                            Some(view! {
                                <Remove
                                    project
                                    object
                                    seen=node
                                    question="Linien an diesem Node bleiben und brauchen danach einen anderen Ausgang."
                                    others=move |()| Vec::new()
                                />
                            })
                        })}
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
    name: RwSignal<String>,
    position: Position,
    count: RwSignal<String>,
    outputs: RwSignal<Vec<String>>,
}

impl Form {
    fn new(draft: &NodeDraft) -> Self {
        Self {
            name: RwSignal::new(draft.name.clone()),
            position: Position::new(&draft.position),
            count: RwSignal::new(draft.outputs.len().to_string()),
            outputs: RwSignal::new(draft.outputs.clone()),
        }
    }

    fn fill(self, draft: &NodeDraft) {
        self.name.set(draft.name.clone());
        self.position.fill(&draft.position);
        self.count.set(draft.outputs.len().to_string());
        self.outputs.set(draft.outputs.clone());
    }

    fn has_fixed(self) -> bool {
        let outputs = self.outputs.read_untracked();
        outputs.iter().any(|output| !output.is_empty())
    }

    fn set_count(self, text: String) {
        // Beim Tippen ist das Feld zwischendurch leer. Die Universen bleiben
        // dann stehen, und erst beim Speichern gibt es einen Fehler.
        if let Some(count) = read_count(&text, MAX_OUTPUTS).filter(|count| *count > 0) {
            self.outputs
                .update(|outputs| outputs.resize(count as usize, String::new()));
        }
        self.count.set(text);
    }

    fn draft(self) -> NodeDraft {
        let is_valid = read_count(&self.count.read_untracked(), MAX_OUTPUTS).unwrap_or(0) > 0;
        NodeDraft {
            name: self.name.get_untracked(),
            position: self.position.texts(),
            outputs: if is_valid {
                self.outputs.get_untracked()
            } else {
                Vec::new()
            },
        }
    }
}
