use ep_core::Id;
use ep_planner::circuit_label;
use leptos::prelude::*;
use planner_core::{
    model::{Feed, Fixture, Project, de, devices},
    power::PowerReport,
};

use super::{
    PowerDialog,
    cable::{cable_text, drop_text},
    lacks_watts,
};
use crate::state::{Dialog, app_state};

/// Zuleitungen mit Auslastung und den Geräten an ihren Stromkreisen.
#[component]
pub fn Feeds(project: Id, plan: Memo<Project>, report: Memo<PowerReport>) -> impl IntoView {
    let ids = Memo::new(move |_| {
        let plan = plan.read();
        plan.feeds
            .iter()
            .map(|feed| feed.id.clone())
            .collect::<Vec<_>>()
    });
    view! {
        <Show
            when=move || !ids.read().is_empty()
            fallback=|| {
                view! {
                    <div class="empty">
                        <h2>"Noch keine Zuleitung"</h2>
                        <p>"Trag mit „Neue Zuleitung“ ein, welche Anschlüsse es vor Ort gibt."</p>
                    </div>
                }
            }
        >
            <For each=move || ids.get() key=|id| id.clone() let:id>
                <FeedSection project id plan report />
            </For>
        </Show>
    }
}

#[component]
fn FeedSection(
    project: Id,
    id: String,
    plan: Memo<Project>,
    report: Memo<PowerReport>,
) -> impl IntoView {
    let state = app_state();
    let id = StoredValue::new(id);
    let feed = Memo::new(move |_| {
        let plan = plan.read();
        let feed = plan.feeds.iter().find(|feed| feed.id == id.get_value());
        feed.cloned().unwrap_or_default()
    });
    let circuits = Memo::new(move |_| {
        report.with(|report| {
            let own = report
                .circuits
                .iter()
                .filter(|one| one.feed == id.get_value());
            own.map(|one| one.id.clone()).collect::<Vec<_>>()
        })
    });
    let phases = move || {
        report.with(|report| {
            let load = report.feeds.iter().find(|load| load.id == id.get_value());
            load.map(|load| {
                let rows = load.phases.iter().enumerate().map(|(phase, amps)| {
                    let name = format!("L{}", phase + 1);
                    view! { <Meter name amps=*amps usable=load.usable rating=load.rating /> }
                });
                rows.collect_view()
            })
        })
    };
    let supply_drop = move || {
        report.with(|report| {
            let load = report.feeds.iter().find(|load| load.id == id.get_value())?;
            let (text, is_problem) = drop_text(&load.voltage_drop);
            let class = if is_problem { "problem" } else { "soft" };
            Some(view! { <p class=class>{format!("Bis zum Verteiler: {text}")}</p> })
        })
    };
    view! {
        <section class="feed">
            <div class="head">
                <h2>{move || feed.read().name.clone()}</h2>
                <button
                    class="button"
                    aria-label=move || format!("Zuleitung bearbeiten: {}", feed.read().name)
                    on:click=move |_| {
                        let dialog = PowerDialog::EditFeed(feed.get_untracked());
                        state.dialog.set(Some(Dialog::Power(project, dialog)));
                    }
                >
                    "Bearbeiten"
                </button>
            </div>
            <p class="soft">{move || description(&feed.read())}</p>
            {supply_drop}
            <div class="meters">{phases}</div>
            <ul class="rows">
                <For each=move || circuits.get() key=|id| id.clone() let:id>
                    <CircuitRow project id plan report />
                </For>
            </ul>
        </section>
    }
}

fn description(feed: &Feed) -> String {
    let kind = if feed.phases == 3 {
        "Drehstrom"
    } else {
        "einphasig"
    };
    let fuse = feed
        .fuse
        .map(|fuse| format!(", Vorsicherung {} A", de(fuse)))
        .unwrap_or_default();
    let cable = match cable_text(&feed.cable) {
        text if text.is_empty() => text,
        text => format!(", {text}"),
    };
    format!("{} A, {kind}{fuse}{cable}", de(feed.amps))
}

/// Balken mit Text. Der Text sagt alles, die Farbe hilft nur.
#[component]
fn Meter(name: String, amps: f64, usable: f64, rating: f64) -> impl IntoView {
    let class = if amps > usable + 1e-9 {
        "meter over"
    } else {
        "meter"
    };
    let text = format!("{} A von {} A geplant", de(amps), de(usable));
    let label = format!("{name}: {text}, abgesichert mit {} A", de(rating));
    view! {
        <div class=class>
            <b>{name}</b>
            <progress aria-label=label max=rating.max(0.1).to_string() prop:value=amps.min(rating)></progress>
            <span>{text}</span>
        </div>
    }
}

#[component]
fn CircuitRow(
    project: Id,
    id: String,
    plan: Memo<Project>,
    report: Memo<PowerReport>,
) -> impl IntoView {
    let state = app_state();
    let id = StoredValue::new(id);
    // Auch Geräte, die in der Rechnung fehlen.
    let fixtures = Memo::new(move |_| {
        let plan = plan.read();
        let here = |fixture: &&Fixture| fixture.circuit.as_ref() == Some(&id.get_value());
        plan.fixtures
            .iter()
            .filter(here)
            .map(|fixture| (fixture.clone(), lacks_watts(&plan, fixture)))
            .collect::<Vec<_>>()
    });
    let head = move || {
        report.with(|report| {
            let load = report
                .circuits
                .iter()
                .find(|one| one.id == id.get_value())?;
            let name = match load.phase {
                Some(phase) => format!("L{}.{}", phase + 1, load.number),
                None => format!("Drehstrom {}", load.number),
            };
            let class = if load.load > load.usable + 1e-9 {
                "problem"
            } else {
                "soft"
            };
            let unknown = fixtures.read().iter().filter(|(_, lacks)| *lacks).count();
            let unknown = match unknown {
                0 => String::new(),
                unknown => format!(", dazu {} ohne Leistungsangabe", devices(unknown)),
            };
            let text = format!(
                "{} A von {} A geplant{unknown}",
                de(load.load),
                de(load.usable)
            );
            let (drop, is_problem) = drop_text(&load.voltage_drop);
            let drop_class = if is_problem { "problem" } else { "soft" };
            Some(view! {
                <b>{name}</b>
                <span class=class>{text}</span>
                <span class=drop_class>{drop}</span>
            })
        })
    };
    let cable = Memo::new(move |_| {
        let plan = plan.read();
        let cable = id.with_value(|id| plan.circuit_cables.get(id).cloned());
        cable.unwrap_or_default()
    });
    let cable_button = move || match cable_text(&cable.read()) {
        text if text.is_empty() => "Leitung eintragen".to_owned(),
        text => text,
    };
    let circuit_name =
        move || id.with_value(|id| circuit_label(&plan.read(), id).unwrap_or_default());
    view! {
        <li class="circuit">
            <div class="circuit-head">{head}</div>
            <button
                class="button circuit-cable"
                aria-label=move || format!("{}: {}", cable_button(), circuit_name())
                on:click=move |_| {
                    let dialog = PowerDialog::Cable(id.get_value(), cable.get_untracked());
                    state.dialog.set(Some(Dialog::Power(project, dialog)));
                }
            >
                {cable_button}
            </button>
            <ul class="chips">
                <For
                    each=move || fixtures.get()
                    key=|(fixture, lacks)| (fixture.id.clone(), fixture.name.clone(), fixture.circuit_locked, *lacks)
                    let((fixture, lacks))
                >
                    <li><FixtureButton project fixture lacks plan /></li>
                </For>
            </ul>
        </li>
    }
}

/// Ein Gerät. Antippen öffnet das Fenster zum Umhängen.
#[component]
fn FixtureButton(project: Id, fixture: Fixture, lacks: bool, plan: Memo<Project>) -> impl IntoView {
    let state = app_state();
    let mut hint = String::new();
    if fixture.circuit_locked {
        hint += ", von Hand gewählt";
    }
    if lacks {
        hint += ", Leistung fehlt";
    }
    let (id, name) = (fixture.id, fixture.name);
    view! {
        <button
            class="button chip"
            class:problem=lacks
            aria-label=format!("Umhängen: {name}{hint}")
            on:click=move |_| {
                let plan = plan.read_untracked();
                let now = plan.fixtures.iter().find(|one| one.id == id).cloned();
                let dialog = now.map(|now| Dialog::Power(project, PowerDialog::Fixture(now)));
                state.dialog.set(dialog);
            }
        >
            {name.clone()}
            <small>{hint.clone()}</small>
        </button>
    }
}
