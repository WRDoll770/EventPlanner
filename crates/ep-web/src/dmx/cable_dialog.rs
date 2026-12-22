use std::collections::BTreeSet;

use ep_core::Id;
use ep_planner::{Place, connect, line_changes, load, place_of, places};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::{
    dmx::universes_of,
    model::{Fixture, Line},
};

use super::full_name;
use crate::{
    dialog::DialogFrame,
    power::{
        plan_of,
        save::{Failure, not_saved, write},
    },
    state::app_state,
};

/// Das Kabel in einem Universum: was die Person gesehen hat und was sie will.
#[derive(Clone, Copy)]
struct Cable {
    universe: u32,
    seen: StoredValue<Option<Place>>,
    chosen: RwSignal<Option<Place>>,
}

/// Hängt ein Gerät um, ohne in der Draufsicht zu ziehen.
#[component]
pub fn CableDialog(project: Id, fixture: Fixture) -> impl IntoView {
    let state = app_state();
    let plan = plan_of(state, project);
    let title = full_name(&fixture);
    let id = StoredValue::new(fixture.id.clone());
    let cables: Vec<Cable> = plan.with_untracked(|plan| {
        let kind = plan.types.iter().find(|kind| kind.id == fixture.type_id);
        let mut universes: BTreeSet<u32> = kind
            .map(|kind| universes_of(&fixture, kind))
            .unwrap_or_default();
        // Hängt es schon irgendwo, obwohl dort die Adresse fehlt, muss man es lösen können.
        let wired = |line: &&Line| line.fixtures.contains(&fixture.id);
        universes.extend(plan.lines.iter().filter(wired).map(|line| line.universe));
        let cable = |universe| {
            let place = place_of(plan, &fixture.id, universe);
            Cable {
                universe,
                seen: StoredValue::new(place.clone()),
                chosen: RwSignal::new(place),
            }
        };
        universes.into_iter().map(cable).collect()
    });
    let has_cables = !cables.is_empty();
    let cables = StoredValue::new(cables);
    let changed = move || {
        let cables = cables.get_value().into_iter();
        cables
            .map(|cable| {
                (
                    cable.universe,
                    cable.seen.get_value(),
                    cable.chosen.get_untracked(),
                )
            })
            .filter(|(_, seen, chosen)| seen != chosen)
            .collect::<Vec<_>>()
    };
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if saving.get_untracked() {
            return;
        }
        let changed = changed();
        if changed.is_empty() {
            close();
            return;
        }
        saving.set(true);
        problem.set(None);
        spawn_local(async move {
            let id = id.get_value();
            let result = write::<()>(state, project, |history| {
                let before = load(history, project);
                let mut after = before.clone();
                for (universe, seen, chosen) in &changed {
                    if place_of(&before, &id, *universe) != *seen {
                        return Err(not_saved(
                            "Das Kabel wurde inzwischen geändert. Schließ das Fenster und sieh es dir noch einmal an.",
                        ));
                    }
                    after.lines = connect(&after, &id, *universe, chosen.as_ref()).map_err(not_saved)?;
                }
                line_changes(project, &before.lines, &after.lines, new_id).map_err(not_saved)
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Kabel gespeichert.");
                }
                Err(Failure::Text(text)) => problem.set(Some(text)),
                Err(Failure::Changed(..)) => {}
            }
        });
    };

    let selects = cables.get_value().into_iter().map(move |cable| {
        let options = Memo::new(move |_| places(&plan.read(), &id.get_value(), cable.universe));
        view! {
            <label class="stacked">
                {format!("Kabel in Universum {}", cable.universe)}
                <select on:change=move |event| {
                    let index = event_target_value(&event).parse::<usize>().ok();
                    let options = options.read_untracked();
                    let place = index.and_then(|index| options.get(index));
                    cable.chosen.set(place.map(|(place, _)| place.clone()));
                }>
                    <option value="" prop:selected=move || cable.chosen.read().is_none()>
                        "Nicht verkabelt"
                    </option>
                    {move || {
                        let options = options.get().into_iter().enumerate();
                        options
                            .map(|(index, (place, text))| {
                                let on = move || cable.chosen.read().as_ref() == Some(&place);
                                view! {
                                    <option value=index.to_string() prop:selected=on>{text}</option>
                                }
                            })
                            .collect_view()
                    }}
                </select>
            </label>
        }
    });

    view! {
        <DialogFrame
            title="Kabel umhängen"
            is_dirty=move |()| !changed().is_empty()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <p><b>{title}</b></p>
                {selects.collect_view()}
                <p class="soft">
                    {if has_cables {
                        "Nur dieses Gerät zieht um. Die anderen an der alten Linie bleiben verbunden."
                    } else {
                        "Dieses Gerät hat noch keine Adresse. Trag zuerst eine ein oder berechne einen Vorschlag."
                    }}
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=move || saving.get() || !has_cables>
                        "Speichern"
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}
