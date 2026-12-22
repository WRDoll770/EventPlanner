use ep_core::{Id, ObjectRef};
use ep_planner::object;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::{Fixture, de};

use super::{
    page::{plan_of, report_of},
    remove::Remove,
    save::{edit, not_saved, show_failure, write},
};
use crate::{dialog::DialogFrame, form::Field, state::app_state};

const CIRCUIT: &str = "fixture-circuit";

/// Hängt ein Gerät an einen anderen Stromkreis.
#[component]
pub fn FixtureDialog(project: Id, fixture: Fixture) -> impl IntoView {
    let state = app_state();
    let plan = plan_of(state, project);
    let report = report_of(plan);
    let title = fixture.name.clone();
    let removable = fixture.clone();
    let chosen = RwSignal::new(fixture.circuit.clone().unwrap_or_default());
    let locked = RwSignal::new(fixture.circuit_locked);
    let type_id = fixture.type_id.clone();
    let original = StoredValue::new((chosen.get_untracked(), fixture.circuit_locked));
    let seen = StoredValue::new(fixture);
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    // Je Zuleitung die Stromkreise, an die das Gerät passt.
    let groups = Memo::new(move |_| {
        let plan = plan.read();
        let kind = plan.types.iter().find(|kind| kind.id == type_id);
        let three_phase = kind.is_some_and(|kind| kind.three_phase);
        report.with(|report| {
            plan.feeds
                .iter()
                .map(|feed| {
                    let circuits = report.circuits.iter().filter(|one| one.feed == feed.id);
                    let options: Vec<(String, String)> = circuits
                        .filter(|one| one.phase.is_none() == three_phase)
                        .map(|one| {
                            let name = match one.phase {
                                Some(phase) => format!("L{}.{}", phase + 1, one.number),
                                None => format!("Drehstrom {}", one.number),
                            };
                            let free = de((one.usable - one.load).max(0.0));
                            (
                                one.id.clone(),
                                format!("{} {name}, {free} A frei", feed.name),
                            )
                        })
                        .collect();
                    (feed.name.clone(), options)
                })
                .collect::<Vec<_>>()
        })
    });

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        let before = seen.get_value();
        let circuit = Some(chosen.get_untracked()).filter(|circuit| !circuit.is_empty());
        let new = Fixture {
            circuit_locked: circuit.is_some() && locked.get_untracked(),
            circuit,
            ..before.clone()
        };
        spawn_local(async move {
            let id = before.id.parse().unwrap_or(Id::from_u128(0));
            let object = ObjectRef {
                project,
                object: id,
            };
            let result = write(state, project, |history| {
                let plan = ep_planner::load(history, project);
                let exists = |circuit: &String| ep_planner::circuit_label(&plan, circuit).is_some();
                if new.circuit.as_ref().is_some_and(|circuit| !exists(circuit)) {
                    return Err(not_saved("Diesen Stromkreis gibt es nicht mehr."));
                }
                edit(history, object, &before, &new)
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Gerät umgehängt.");
                }
                Err(failure) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, id, |merged| {
                        chosen.set(merged.circuit.clone().unwrap_or_default());
                        locked.set(merged.circuit_locked);
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    view! {
        <DialogFrame
            title="Gerät umhängen"
            is_dirty=move |()| (chosen.get_untracked(), locked.get_untracked()) != original.get_value()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <p><b>{title}</b></p>
                <Field id=CIRCUIT label="Stromkreis" error=Signal::stored(None::<String>)>
                    <select id=CIRCUIT on:change=move |event| {
                        chosen.set(event_target_value(&event));
                        // Wer selbst wählt, will die Wahl meist auch behalten.
                        locked.set(true);
                    }>
                        <option value="" prop:selected=move || chosen.read().is_empty()>
                            "Kein Stromkreis"
                        </option>
                        {move || {
                            groups
                                .get()
                                .into_iter()
                                .map(|(feed, options)| {
                                    let options = options
                                        .into_iter()
                                        .map(|(id, text)| {
                                            let value = id.clone();
                                            view! {
                                                <option value=value prop:selected=move || *chosen.read() == id>
                                                    {text}
                                                </option>
                                            }
                                        })
                                        .collect_view();
                                    view! { <optgroup label=feed>{options}</optgroup> }
                                })
                                .collect_view()
                        }}
                    </select>
                </Field>
                <label class="check">
                    <input type="checkbox" bind:checked=locked />
                    <span class="row-text">
                        <b>"Hier lassen"</b>
                        <span>"Ein neuer Vorschlag hängt das Gerät dann nicht um"</span>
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
                                    question="Das Gerät verschwindet aus dem Plan."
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
