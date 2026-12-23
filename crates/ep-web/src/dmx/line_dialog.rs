use ep_core::{Id, ObjectRef};
use ep_planner::{Place, load, object, output_label, places};
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::{Line, devices};

use crate::{
    dialog::DialogFrame,
    form::Field,
    power::{
        plan_of,
        remove::Remove,
        save::{edit, not_saved, show_failure, write},
    },
    state::app_state,
};

const OUTPUT: &str = "line-output";

type Output = (String, usize);

/// Hängt eine ganze Linie an einen anderen Ausgang.
#[component]
pub fn LineDialog(project: Id, line: Line) -> impl IntoView {
    let state = app_state();
    let plan = plan_of(state, project);
    let universe = line.universe;
    let removable = line.clone();
    let chosen = RwSignal::<Output>::new((line.node.clone(), line.port));
    let locked = RwSignal::new(line.locked);
    let original = StoredValue::new((chosen.get_untracked(), line.locked));
    let title = format!("Universum {universe}, {}", devices(line.fixtures.len()));
    let own = StoredValue::new(chosen.get_untracked());
    let seen = StoredValue::new(line);
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let options = Memo::new(move |_| {
        let plan = plan.read();
        let own = own.get_value();
        let text = output_label(&plan, &own.0, own.1);
        let mut options = vec![(own, text)];
        for (place, text) in places(&plan, "", universe) {
            if let Place::Output { node, port } = place {
                options.push(((node, port), text));
            }
        }
        options
    });

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        let before = seen.get_value();
        let (node, port) = chosen.get_untracked();
        let new = Line {
            node,
            port,
            locked: locked.get_untracked(),
            ..before.clone()
        };
        spawn_local(async move {
            let id = before.id.parse().unwrap_or(Id::from_u128(0));
            let object = ObjectRef {
                project,
                object: id,
            };
            let result = write(state, project, |history| {
                let plan = load(history, project);
                let same = |line: &Line| (&line.node, line.port) == (&new.node, new.port);
                let is_taken = plan
                    .lines
                    .iter()
                    .any(|line| line.id != new.id && same(line));
                if !same(&before) && is_taken {
                    return Err(not_saved("Dieser Ausgang ist inzwischen belegt."));
                }
                edit(history, object, &before, &new)
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Linie gespeichert.");
                }
                Err(failure) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, id, |merged| {
                        chosen.set((merged.node.clone(), merged.port));
                        locked.set(merged.locked);
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    view! {
        <DialogFrame
            title="DMX-Linie bearbeiten"
            is_dirty=move |()| (chosen.get_untracked(), locked.get_untracked()) != original.get_value()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <p><b>{title}</b></p>
                <Field id=OUTPUT label="Ausgang" error=Signal::stored(None::<String>)>
                    <select id=OUTPUT on:change=move |event| {
                        let index = event_target_value(&event).parse::<usize>().unwrap_or(0);
                        if let Some((output, _)) = options.read_untracked().get(index) {
                            chosen.set(output.clone());
                            // Wer selbst wählt, will die Wahl meist auch behalten.
                            locked.set(true);
                        }
                    }>
                        {move || {
                            let options = options.get().into_iter().enumerate();
                            options
                                .map(|(index, (output, text))| {
                                    let on = move || *chosen.read() == output;
                                    view! {
                                        <option value=index.to_string() prop:selected=on>{text}</option>
                                    }
                                })
                                .collect_view()
                        }}
                    </select>
                </Field>
                <label class="check">
                    <input type="checkbox" bind:checked=locked />
                    <span class="row-text">
                        <b>"So lassen"</b>
                        <span>"Ein neuer Vorschlag ändert diese Linie dann nicht"</span>
                    </span>
                </label>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    {object(project, &removable.id)
                        .map(|object| {
                            view! {
                                <Remove
                                    project
                                    object
                                    seen=removable
                                    question="Die Geräte bleiben und sind danach nicht verkabelt."
                                    others=move |()| Vec::new()
                                />
                            }
                        })}
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}
