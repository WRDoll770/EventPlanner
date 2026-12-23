use std::collections::{BTreeMap, BTreeSet};

use ep_core::Id;
use ep_planner::{fixture_name, output_label, patch_text};
use leptos::prelude::*;
use planner_core::{
    dmx::{DmxReport, SLOTS, UniverseReport},
    model::{Project, devices},
};

use super::DmxDialog;
use crate::state::{Dialog, app_state};

/// Wo ein Gerät in der Liste steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Group {
    NoAddress,
    Universe(u32),
    NoDmx,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Row {
    /// Erste Adresse, zum Sortieren.
    from: u32,
    fixture: String,
    name: String,
    address: String,
    cable: String,
    has_problem: bool,
    has_dmx: bool,
}

fn rows(plan: &Project, report: &DmxReport) -> BTreeMap<Group, Vec<Row>> {
    let types = plan.type_map();
    let mut wired: BTreeMap<(&str, u32), String> = BTreeMap::new();
    for line in &plan.lines {
        let output = output_label(plan, &line.node, line.port);
        for (fixture, number) in line.fixtures.iter().zip(1..) {
            let text = format!("{output}, Stelle {number}");
            wired.insert((fixture, line.universe), text);
        }
    }
    let conflicts: BTreeSet<(&str, u32, u32)> = report
        .universes
        .iter()
        .flat_map(|universe| {
            universe
                .blocks
                .iter()
                .map(|block| (universe.universe, block))
        })
        .filter(|(_, block)| block.conflict)
        .map(|(universe, block)| (block.fixture.as_str(), universe, block.from))
        .collect();

    let mut groups: BTreeMap<Group, Vec<Row>> = BTreeMap::new();
    for fixture in &plan.fixtures {
        let kind = types.get(fixture.type_id.as_str());
        let channels = kind.map(|kind| kind.channels.as_slice()).unwrap_or(&[]);
        let row = Row {
            from: 0,
            fixture: fixture.id.clone(),
            name: fixture_name(fixture),
            address: String::new(),
            cable: String::new(),
            has_problem: false,
            has_dmx: true,
        };
        let mut has_dmx = false;
        for (index, channels) in channels.iter().enumerate().filter(|(_, count)| **count > 0) {
            has_dmx = true;
            let Some(patch) = fixture.patch.get(index).copied().flatten() else {
                let rows = groups.entry(Group::NoAddress).or_default();
                let row = Row {
                    address: "Keine Adresse".to_owned(),
                    has_problem: true,
                    ..row.clone()
                };
                rows.push(row);
                continue;
            };
            let conflict =
                conflicts.contains(&(fixture.id.as_str(), patch.universe, patch.address));
            let last = patch.address.saturating_add(channels - 1);
            let cable = wired.get(&(fixture.id.as_str(), patch.universe));
            let note = if conflict { ", doppelt belegt" } else { "" };
            groups
                .entry(Group::Universe(patch.universe))
                .or_default()
                .push(Row {
                    from: patch.address,
                    address: format!("{} bis {last}{note}", patch_text(patch)),
                    has_problem: conflict || cable.is_none(),
                    cable: cable
                        .cloned()
                        .unwrap_or_else(|| "Nicht verkabelt".to_owned()),
                    ..row.clone()
                });
        }
        if !has_dmx {
            let rows = groups.entry(Group::NoDmx).or_default();
            rows.push(Row {
                has_dmx: false,
                ..row
            });
        }
    }
    for rows in groups.values_mut() {
        rows.sort_by_key(|row| row.from);
    }
    groups
}

/// Belegung je Universum mit allen Geräten darin.
#[component]
pub fn Universes(project: Id, plan: Memo<Project>, report: Memo<DmxReport>) -> impl IntoView {
    let groups = Memo::new(move |_| report.with(|report| rows(&plan.read(), report)));
    let keys = Memo::new(move |_| groups.read().keys().copied().collect::<Vec<_>>());
    view! {
        <Show when=move || !keys.read().is_empty()>
            <section>
                <h2 class="place">"Universen"</h2>
                <ul class="rows">
                    <For each=move || keys.get() key=|group| *group let:group>
                        <GroupRow project group groups report />
                    </For>
                </ul>
            </section>
        </Show>
    }
}

#[component]
fn GroupRow(
    project: Id,
    group: Group,
    groups: Memo<BTreeMap<Group, Vec<Row>>>,
    report: Memo<DmxReport>,
) -> impl IntoView {
    let own = Memo::new(move |_| groups.read().get(&group).cloned().unwrap_or_default());
    let title = match group {
        Group::NoAddress => "Ohne Adresse".to_owned(),
        Group::Universe(universe) => format!("Universum {universe}"),
        Group::NoDmx => "Ohne DMX-Kanäle".to_owned(),
    };
    let usage = move || {
        let Group::Universe(universe) = group else {
            return None;
        };
        report.with(|report| {
            let one = report.universes.iter().find(|one| one.universe == universe);
            one.map(|one| view! { <Usage one=one.clone() /> })
        })
    };
    let details = move || {
        let amount = devices(own.read().len());
        let Group::Universe(universe) = group else {
            return amount;
        };
        report.with(|report| {
            let one = report.universes.iter().find(|one| one.universe == universe);
            one.map(|one| format!("{amount}, {} von {SLOTS} Kanälen belegt", one.used))
                .unwrap_or(amount)
        })
    };
    view! {
        <li class="universe">
            <b>{title.clone()}</b>
            <span class="soft">{details}</span>
            {usage}
            <details>
                <summary>"Einzelne Geräte"</summary>
                <ul class="rows" aria-label=title>
                    <For each=move || own.get() key=|row| row.clone() let:row>
                        <FixtureRow project row />
                    </For>
                </ul>
            </details>
        </li>
    }
}

/// Alle 512 Kanäle als Streifen. Was sich überschneidet, ist hervorgehoben.
#[component]
fn Usage(one: UniverseReport) -> impl IntoView {
    let conflicts = one.blocks.iter().filter(|block| block.conflict).count();
    let conflicts = match conflicts {
        0 => String::new(),
        conflicts => format!(", {} doppelt belegt", devices(conflicts)),
    };
    let label = format!("{} von {SLOTS} Kanälen belegt{conflicts}", one.used);
    let blocks = one
        .blocks
        .iter()
        .filter(|block| block.from >= 1 && block.from <= block.to);
    let blocks = blocks.map(|block| {
        let width = f64::from(block.to - block.from + 1);
        view! {
            <rect
                class:fault=block.conflict
                x=block.from - 1
                width=(width - 0.8).max(0.4)
                height="10"
            />
        }
    });
    view! {
        <svg class="usage" role="img" aria-label=label viewBox="0 0 512 10" preserveAspectRatio="none">
            {blocks.collect_view()}
        </svg>
    }
}

#[component]
fn FixtureRow(project: Id, row: Row) -> impl IntoView {
    let state = app_state();
    let id = StoredValue::new(row.fixture);
    let open = move |dialog: fn(planner_core::model::Fixture) -> DmxDialog| {
        let plan = crate::power::plan_of(state, project);
        let fixture = plan.with_untracked(|plan| {
            let mut fixtures = plan.fixtures.iter();
            fixtures.find(|one| one.id == id.get_value()).cloned()
        });
        let dialog = fixture.map(|fixture| Dialog::Dmx(project, dialog(fixture)));
        state.dialog.set(dialog);
    };
    let name = row.name;
    let text = [row.address, row.cable]
        .into_iter()
        .filter(|part| !part.is_empty());
    let text = text.collect::<Vec<_>>().join(", ");
    view! {
        <li class="row">
            <span class="row-text">
                <b>{name.clone()}</b>
                <span class:problem=row.has_problem>{text}</span>
            </span>
            <button
                class="button"
                aria-label=format!("Bearbeiten: {name}")
                on:click=move |_| open(DmxDialog::Fixture)
            >
                "Bearbeiten"
            </button>
            {row.has_dmx.then(|| view! {
                <button
                    class="button"
                    aria-label=format!("Kabel: {name}")
                    on:click=move |_| open(DmxDialog::Cable)
                >
                    "Kabel"
                </button>
            })}
        </li>
    }
}
