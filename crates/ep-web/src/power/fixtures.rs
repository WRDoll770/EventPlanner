use std::collections::BTreeMap;

use ep_core::Id;
use ep_planner::{circuit_label, number_text};
use leptos::prelude::*;
use planner_core::model::{Fixture, FixtureType, Project, devices};

use super::{PowerDialog, lacks_watts};
use crate::state::{Dialog, app_state};

/// Alle Geräte nach Typ. Hier trägt man Leistung und Gewerk ein.
#[component]
pub fn Fixtures(project: Id, plan: Memo<Project>) -> impl IntoView {
    // Auch Geräte, deren Typ jemand anderes gerade gelöscht hat.
    let ids = Memo::new(move |_| {
        let plan = plan.read();
        let mut ids: Vec<String> = plan.types.iter().map(|kind| kind.id.clone()).collect();
        for fixture in &plan.fixtures {
            if !ids.contains(&fixture.type_id) {
                ids.push(fixture.type_id.clone());
            }
        }
        ids
    });
    view! {
        <section>
            <h2 class="place">"Geräte"</h2>
            <Show
                when=move || !ids.read().is_empty()
                fallback=|| {
                    view! {
                        <p class="empty">
                            "Noch keine Geräte. Lade eine MVR-Datei oder leg sie mit „Geräte anlegen“ an."
                        </p>
                    }
                }
            >
                <ul class="rows">
                    <For each=move || ids.get() key=|id| id.clone() let:id>
                        <TypeRow project id plan />
                    </For>
                </ul>
            </Show>
        </section>
    }
}

#[component]
fn TypeRow(project: Id, id: String, plan: Memo<Project>) -> impl IntoView {
    let state = app_state();
    let id = StoredValue::new(id);
    let kind = Memo::new(move |_| {
        let plan = plan.read();
        plan.types
            .iter()
            .find(|kind| kind.id == id.get_value())
            .cloned()
    });
    let fixtures = Memo::new(move |_| {
        let plan = plan.read();
        let own = plan
            .fixtures
            .iter()
            .filter(|one| one.type_id == id.get_value());
        own.cloned().collect::<Vec<_>>()
    });
    let lacks = Memo::new(move |_| {
        let probe = Fixture {
            type_id: id.get_value(),
            ..Default::default()
        };
        lacks_watts(&plan.read(), &probe)
    });
    let title = move || {
        kind.read()
            .as_ref()
            .map_or_else(|| "Gelöschter Gerätetyp".to_owned(), full_name)
    };
    let details = move || {
        let amount = devices(fixtures.read().len());
        match kind.get() {
            None => amount,
            Some(kind) => {
                let trade = kind.trade.label();
                let watts = kind.watts.filter(|_| !lacks.get());
                let watts = watts.map(|watts| format!(", je {} W", number_text(watts)));
                let three_phase = if kind.three_phase { ", Drehstrom" } else { "" };
                format!(
                    "{amount}, {trade}{}{three_phase}",
                    watts.unwrap_or_default()
                )
            }
        }
    };
    // Die Namen der Stromkreise nur einmal suchen, bei großen Plänen dauert das.
    let labels = Memo::new(move |_| {
        let plan = plan.read();
        let mut labels = BTreeMap::new();
        for circuit in fixtures.read().iter().filter_map(|one| one.circuit.clone()) {
            labels
                .entry(circuit)
                .or_insert_with_key(|circuit| circuit_label(&plan, circuit));
        }
        labels
    });
    view! {
        <li class="type">
            <div class="row">
                <span class="row-text">
                    <b>{title}</b>
                    <span>{details}</span>
                    {move || {
                        lacks
                            .get()
                            .then(|| {
                                view! {
                                    <span class="problem">
                                        "Leistung fehlt. Diese Geräte sind in keiner Summe enthalten."
                                    </span>
                                }
                            })
                    }}
                </span>
                {move || {
                    kind.get()
                        .map(|kind| {
                            let action = if lacks.get() { "Leistung eintragen" } else { "Bearbeiten" };
                            let label = format!("{action}: {}", full_name(&kind));
                            view! {
                                <button class="button" aria-label=label on:click=move |_| {
                                    let dialog = PowerDialog::EditType(kind.clone());
                                    state.dialog.set(Some(Dialog::Power(project, dialog)));
                                }>{action}</button>
                            }
                        })
                }}
            </div>
            <Show when=move || !fixtures.read().is_empty()>
                <details>
                    <summary>"Einzelne Geräte"</summary>
                    <ul class="rows">
                        <For each=move || fixtures.get() key=|fixture| format!("{fixture:?}") let:fixture>
                            {
                                let circuit = fixture.circuit.clone();
                                let place = move || {
                                    let label = circuit.as_ref().and_then(|circuit| {
                                        labels.read().get(circuit).cloned().flatten()
                                    });
                                    label.unwrap_or_else(|| "Kein Stromkreis".to_owned())
                                };
                                let name = fixture.name.clone();
                                let number = fixture.fid.clone();
                                view! {
                                    <li class="row">
                                        <span class="row-text">
                                            <b>{name.clone()}</b>
                                            <span>
                                                {(!number.is_empty()).then(|| format!("Nr. {number}, "))}
                                                {place}
                                            </span>
                                        </span>
                                        <button
                                            class="button"
                                            aria-label=format!("Umhängen: {name}")
                                            on:click=move |_| {
                                                let dialog = PowerDialog::Fixture(fixture.clone());
                                                state.dialog.set(Some(Dialog::Power(project, dialog)));
                                            }
                                        >
                                            "Umhängen"
                                        </button>
                                    </li>
                                }
                            }
                        </For>
                    </ul>
                </details>
            </Show>
        </li>
    }
}

fn full_name(kind: &FixtureType) -> String {
    if kind.mode.is_empty() {
        kind.name.clone()
    } else {
        format!("{}, {}", kind.name, kind.mode)
    }
}
