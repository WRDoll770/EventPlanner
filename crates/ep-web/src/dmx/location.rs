//! Das 3D-Modell der Location hinter dem Plan. Seine Ausrichtung gilt für alle, ob
//! es zu sehen ist, entscheidet jede Person für sich.

use std::convert::Infallible;

use ep_core::{Id, ModelPlacement, ProjectModel};
use ep_web_store::{Placement, StoreError, is_desktop_app};
use leptos::{ev, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;
use web_sys::HtmlInputElement;

use super::{map::Marks, space::PlanView};
use crate::{
    shared_model::{self, Source, from_current, source},
    state::{AppState, app_state},
};

type Part = fn(&mut Placement) -> &mut f64;

/// Beschriftung, Schrittweite und Wert der Eingaben.
const FIELDS: [(&str, &str, Part); 4] = [
    ("Location quer in m", "0.5", |one| &mut one.x),
    ("Location Tiefe in m", "0.5", |one| &mut one.y),
    ("Location Höhe in m", "0.5", |one| &mut one.z),
    ("Location drehen in Grad", "5", |one| &mut one.turn),
];

/// Blendet das Modell ein und richtet es aus. Ohne Modell steht hier nichts.
#[component]
pub fn Location(
    project: Id,
    marks: Memo<Marks>,
    space: StoredValue<Option<PlanView>, LocalStorage>,
) -> impl IntoView {
    let state = app_state();
    let shared =
        Memo::new(move |_| from_current(state, |current| ProjectModel::find(current, project)));
    let aligned =
        Memo::new(move |_| from_current(state, |current| ModelPlacement::find(current, project)));
    // Welches Modell hier gilt. Ohne eines steht hier nichts.
    let model = RwSignal::new(None::<Source>);
    // Dieses Modell steht im Plan oder wird gerade dafür geladen.
    let drawn = StoredValue::new(None::<Source>);
    let placement = RwSignal::new(None::<Placement>);
    let is_loading = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);

    let draw = move |new: &Placement| {
        space.try_with_value(|space| space.iter().for_each(|space| space.place_location(new)));
    };
    let load = move || {
        let wanted = model.get_untracked();
        if is_loading.get_untracked() || drawn.get_value() == wanted {
            return;
        }
        let Some(source) = wanted else { return };
        drawn.set_value(Some(source.clone()));
        is_loading.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = show(state, project, &source, drawn, space).await;
            is_loading.try_set(false);
            if let Err(text) = result {
                problem.try_set(Some(text));
                drawn.try_set_value(None);
            }
        });
    };
    let change = move |new: Placement| {
        let Some(source) = model.get_untracked() else {
            return;
        };
        let old = placement.get_untracked();
        placement.set(Some(new));
        draw(&new);
        spawn_local(async move {
            if let Err(error) = save(state, project, &source, old, &new).await {
                problem.try_set(Some(format!("Ausrichtung nicht gespeichert. {error}")));
            }
        });
    };

    if !is_desktop_app() {
        // Auch wenn jemand anderes das Modell wechselt oder neu ausrichtet.
        Effect::new(move |_| {
            state.model_uploads.changed.track();
            let (shared, aligned) = (shared.get(), aligned.get());
            spawn_local(async move {
                let found = match stored(state, project, shared, aligned).await {
                    Ok(found) => found,
                    Err(error) => {
                        problem.try_set(Some(error.to_string()));
                        return;
                    }
                };
                let source = found.as_ref().map(|found| found.source.clone());
                let is_other = model.try_get_untracked().is_some_and(|old| old != source);
                if model.try_set(source).is_some() {
                    return; // schon weitergeblättert
                }
                if is_other {
                    drawn.set_value(None);
                    problem.set(None);
                }
                let Some(found) = found else {
                    placement.set(None);
                    hide(space);
                    return;
                };
                let start = Placement {
                    is_shown: found.is_shown,
                    ..found
                        .placement
                        .unwrap_or_else(|| below(&marks.read_untracked()))
                };
                placement.set(Some(start));
                draw(&start);
                if start.is_shown {
                    load();
                }
            });
        });
        // Kam während des Ladens ein anderes Modell, ist es jetzt an der Reihe.
        Effect::new(move |_| {
            let is_shown = placement.get_untracked().is_some_and(|one| one.is_shown);
            if !is_loading.get() && is_shown && problem.read_untracked().is_none() {
                load();
            }
        });
    }

    let on_toggle = move |event: ev::Event| {
        let is_shown = event_target_checked(&event);
        let Some(old) = placement.get_untracked() else {
            return;
        };
        change(Placement { is_shown, ..old });
        if is_shown {
            load();
        } else {
            drawn.set_value(None);
            hide(space);
        }
    };
    let field = move |(label, step, part): (&'static str, &'static str, Part)| {
        let value = move || placement.get().map(|mut one| part(&mut one).to_string());
        let on_change = move |event: ev::Event| {
            let input: HtmlInputElement =
                event_target::<web_sys::EventTarget>(&event).unchecked_into();
            let Some(mut new) = placement.get_untracked() else {
                return;
            };
            let number = input.value_as_number();
            if number.is_finite() {
                *part(&mut new) = number;
                change(new);
            } else {
                input.set_value(&part(&mut new).to_string());
            }
        };
        view! {
            <label class="stacked">
                {label}
                <input type="number" step=step prop:value=value on:change=on_change />
            </label>
        }
    };

    view! {
        <Show when=move || placement.read().is_some() || problem.read().is_some()>
            <div class="location">
                <label class="shown">
                    <input
                        type="checkbox"
                        disabled=is_loading
                        prop:checked=move || placement.get().is_some_and(|one| one.is_shown)
                        on:change=on_toggle
                    />
                    "Location zeigen"
                </label>
                <Show when=move || placement.get().is_some_and(|one| one.is_shown)>
                    {FIELDS.map(field).collect_view()}
                    <p class="soft">
                        {move || {
                            if is_loading.get() {
                                "Die Location wird geladen …"
                            } else if matches!(*model.read(), Some(Source::Shared(_))) {
                                "Die Stelle ist die Mitte des Modells am Boden. Sie gilt für alle im Projekt."
                            } else {
                                "Die Stelle ist die Mitte des Modells am Boden. Sie gilt nur in diesem Browser."
                            }
                        }}
                    </p>
                </Show>
                <p role="alert" class="problem">{problem}</p>
            </div>
        </Show>
    }
}

struct Found {
    source: Source,
    /// Fehlt, solange sie niemand festgelegt hat.
    placement: Option<Placement>,
    is_shown: bool,
}

/// Welches Modell gilt und wie es steht. `None`, wenn es keines gibt.
async fn stored(
    state: AppState,
    project: Id,
    shared: Option<ProjectModel>,
    aligned: Option<ModelPlacement>,
) -> Result<Option<Found>, StoreError> {
    let store = state.models()?;
    let Some(source) = source(&store, project, shared).await? else {
        return Ok(None);
    };
    let (placement, is_shown) = match source {
        Source::Own => {
            let placement = store.model_placement(project).await?;
            (placement, placement.is_some_and(|one| one.is_shown))
        }
        Source::Shared(_) => {
            let is_shown = store.shows_shared_model(project).await?;
            let placement = aligned.map(|ModelPlacement { x, y, z, turn }| Placement {
                x,
                y,
                z,
                turn,
                is_shown,
            });
            (placement, is_shown)
        }
    };
    Ok(Some(Found {
        source,
        placement,
        is_shown,
    }))
}

async fn save(
    state: AppState,
    project: Id,
    source: &Source,
    old: Option<Placement>,
    new: &Placement,
) -> Result<(), StoreError> {
    let store = state.models()?;
    let Source::Shared(model) = source else {
        return store.set_model_placement(project, new).await;
    };
    let is_shown = new.is_shown;
    if old.is_none_or(|old| old.is_shown != is_shown) {
        store.set_shows_shared_model(project, is_shown).await?;
    }
    let Placement { x, y, z, turn, .. } = *new;
    // Nur einblenden ist noch keine Entscheidung für alle.
    if old
        == Some(Placement {
            is_shown: !is_shown,
            ..*new
        })
    {
        return Ok(());
    }
    let new = ModelPlacement { x, y, z, turn };
    let result = state
        .write(|current| Ok::<_, Infallible>(new.save(current, project, model.content)))
        .await?;
    let Ok(()) = result;
    Ok(())
}

async fn show(
    state: AppState,
    project: Id,
    source: &Source,
    drawn: StoredValue<Option<Source>>,
    space: StoredValue<Option<PlanView>, LocalStorage>,
) -> Result<(), String> {
    let data = match source {
        Source::Shared(model) => shared_model::open(state, project, model, |_| ()).await?,
        Source::Own => {
            let store = state.models().map_err(|error| error.to_string())?;
            let model = store.model(project).await;
            let model = model.map_err(|error| error.to_string())?;
            model.ok_or("Das Modell wurde inzwischen entfernt.")?.data
        }
    };
    // Inzwischen ausgeblendet oder von einem anderen Modell abgelöst.
    if drawn.try_get_value().flatten().as_ref() != Some(source) {
        return Ok(());
    }
    let loading = space
        .try_with_value(|space| Some(space.as_ref()?.set_location(Some(&data))))
        .flatten();
    // Schon wieder geschlossen
    let Some(loading) = loading else {
        return Ok(());
    };
    let result = match loading {
        Ok(loading) => loading.await,
        Err(error) => Err(error),
    };
    result.map(drop).map_err(|error| {
        leptos::logging::warn!("{error:?}");
        "Die Location ließ sich nicht anzeigen. Öffne das Modell im Bereich „3D“, dort steht der Grund."
            .to_owned()
    })
}

fn hide(space: StoredValue<Option<PlanView>, LocalStorage>) {
    space.try_with_value(|space| {
        if let Some(Err(error)) = space.as_ref().map(|space| space.set_location(None)) {
            leptos::logging::error!("{error:?}");
        }
    });
}

/// Bis jemand sie ausrichtet, steht die Location mitten unter dem Plan.
fn below(marks: &Marks) -> Placement {
    let middle = |axis: usize| {
        let along = || marks.values().map(|mark| mark.at[axis]);
        let (low, high) = (
            along().fold(f64::MAX, f64::min),
            along().fold(f64::MIN, f64::max),
        );
        if low > high {
            0.0
        } else {
            ((low + high) * 5.0).round() / 10.0
        }
    };
    Placement {
        x: middle(0),
        y: middle(1),
        z: 0.0,
        turn: 0.0,
        is_shown: false,
    }
}
