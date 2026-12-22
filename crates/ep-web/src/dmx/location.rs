//! Das 3D-Modell der Location hinter dem Plan. Beides kennt nur dieser Browser.

use ep_core::Id;
use ep_web_store::{Placement, StoreError, is_desktop_app};
use leptos::{ev, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;
use web_sys::HtmlInputElement;

use super::{map::Marks, space::PlanView};
use crate::state::{AppState, app_state};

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
    let placement = RwSignal::new(None::<Placement>);
    let is_loading = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);

    let draw = move |new: &Placement| {
        space.try_with_value(|space| space.iter().for_each(|space| space.place_location(new)));
    };
    let load = move || {
        if is_loading.get_untracked() {
            return;
        }
        is_loading.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = show(state, project, space).await;
            is_loading.try_set(false);
            if let Err(text) = result {
                problem.try_set(Some(text));
            }
        });
    };
    let change = move |new: Placement| {
        placement.set(Some(new));
        draw(&new);
        spawn_local(async move {
            if let Err(error) = save(state, project, &new).await {
                problem.try_set(Some(format!("Ausrichtung nicht gespeichert. {error}")));
            }
        });
    };

    if !is_desktop_app() {
        spawn_local(async move {
            let found = match stored(state, project).await {
                Ok(found) => found,
                Err(error) => {
                    problem.try_set(Some(error.to_string()));
                    return;
                }
            };
            let Some(found) = found else { return };
            let start = found.unwrap_or_else(|| below(&marks.read_untracked()));
            if placement.try_set(Some(start)).is_none() {
                draw(&start);
                if start.is_shown {
                    load();
                }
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

/// Außen `None`: Es gibt kein Modell. Innen `None`: Es ist noch nicht ausgerichtet.
async fn stored(state: AppState, project: Id) -> Result<Option<Option<Placement>>, StoreError> {
    let store = state.models()?;
    if !store.has_model(project).await? {
        return Ok(None);
    }
    store.model_placement(project).await.map(Some)
}

async fn save(state: AppState, project: Id, placement: &Placement) -> Result<(), StoreError> {
    let store = state.models()?;
    store.set_model_placement(project, placement).await
}

async fn show(
    state: AppState,
    project: Id,
    space: StoredValue<Option<PlanView>, LocalStorage>,
) -> Result<(), String> {
    let store = state.models().map_err(|error| error.to_string())?;
    let model = store
        .model(project)
        .await
        .map_err(|error| error.to_string())?;
    let model = model.ok_or("Das Modell wurde inzwischen entfernt.")?;
    let loading = space
        .try_with_value(|space| Some(space.as_ref()?.set_location(Some(&model.data))))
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
