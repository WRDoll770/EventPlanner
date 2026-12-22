use ep_core::Id;
use ep_planner::output_label;
use leptos::prelude::*;
use planner_core::{
    dmx::DmxReport,
    model::{Node, Project, de, devices},
};

use super::DmxDialog;
use crate::{
    format::count,
    power::PowerDialog,
    state::{Dialog, app_state},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Row {
    line: String,
    title: String,
    details: String,
    /// Überschreitet eine Grenze oder passt nicht zum Node.
    has_problem: bool,
}

fn rows(plan: &Project, report: &DmxReport) -> Vec<Row> {
    let row = |line: &planner_core::model::Line| {
        let own = report.lines.iter().find(|one| one.id == line.id);
        let is_hit = |issue: &&planner_core::model::Issue| {
            issue.code != "wrong_line" && issue.refs.contains(&line.id)
        };
        let chosen = if line.locked { ", von Hand" } else { "" };
        let length = own.map(|own| format!(", {} m Kabel", de(own.length)));
        let amount = own.map_or(line.fixtures.len(), |own| own.segments.len());
        Row {
            line: line.id.clone(),
            title: output_label(plan, &line.node, line.port),
            details: format!(
                "Universum {}, {}{}{chosen}",
                line.universe,
                devices(amount),
                length.unwrap_or_default()
            ),
            has_problem: report.issues.iter().any(|issue| is_hit(&issue)),
        }
    };
    plan.lines.iter().map(row).collect()
}

/// Alle Nodes und die Linien an ihren Ausgängen.
#[component]
pub fn Lines(project: Id, plan: Memo<Project>, report: Memo<DmxReport>) -> impl IntoView {
    let state = app_state();
    let nodes = Memo::new(move |_| plan.read().nodes.clone());
    let lines = Memo::new(move |_| report.with(|report| rows(&plan.read(), report)));
    let cables = Memo::new(move |_| {
        report.with(|report| {
            let cables = report.cables.iter();
            let cables = cables.map(|(length, count)| format!("{count}x {} m", de(*length)));
            cables.collect::<Vec<_>>().join(", ")
        })
    });
    view! {
        <section>
            <h2 class="place">"Nodes und Linien"</h2>
            <Show
                when=move || !nodes.read().is_empty() || !lines.read().is_empty()
                fallback=|| {
                    view! {
                        <p class="empty">"Noch kein Node. Leg mit „Neuer Node“ den ersten an."</p>
                    }
                }
            >
                <ul class="rows">
                    <For each=move || nodes.get() key=|node| format!("{node:?}") let:node>
                        <NodeRow project node />
                    </For>
                    <For each=move || lines.get() key=|row| row.clone() let:row>
                        <li class="row">
                            <span class="row-text">
                                <b>{row.title.clone()}</b>
                                <span class:problem=row.has_problem>{row.details}</span>
                            </span>
                            <button
                                class="button"
                                aria-label=format!("Linie bearbeiten: {}", row.title)
                                on:click=move |_| {
                                    let plan = plan.read_untracked();
                                    let line = plan.lines.iter().find(|one| one.id == row.line);
                                    let dialog = line.cloned().map(DmxDialog::Line);
                                    state.dialog.set(dialog.map(|dialog| Dialog::Dmx(project, dialog)));
                                }
                            >
                                "Bearbeiten"
                            </button>
                        </li>
                    </For>
                </ul>
                <p class="hint">
                    {move || {
                        (!cables.read().is_empty()).then(|| format!("Kabel zum Einpacken: {}", cables.get()))
                    }}
                </p>
            </Show>
        </section>
    }
}

#[component]
fn NodeRow(project: Id, node: Node) -> impl IntoView {
    let state = app_state();
    let name = node.name.clone();
    let outputs = count(node.ports.len() as i64, "Ausgang", "Ausgänge");
    view! {
        <li class="row">
            <span class="row-text">
                <b>{name.clone()}</b>
                <span>{format!("Node, {outputs}")}</span>
            </span>
            <button
                class="button"
                aria-label=format!("Node bearbeiten: {name}")
                on:click=move |_| {
                    let dialog = DmxDialog::EditNode(node.clone());
                    state.dialog.set(Some(Dialog::Dmx(project, dialog)));
                }
            >
                "Bearbeiten"
            </button>
        </li>
    }
}

/// Hier trägt man die Kanäle ein, wenn sie nicht aus einer Datei kommen.
#[component]
pub fn Types(project: Id, plan: Memo<Project>) -> impl IntoView {
    let state = app_state();
    let types = Memo::new(move |_| {
        let plan = plan.read();
        let types = plan.types.iter().map(|kind| {
            let own = plan.fixtures.iter().filter(|one| one.type_id == kind.id);
            (kind.clone(), own.count())
        });
        types.collect::<Vec<_>>()
    });
    view! {
        <Show when=move || !types.read().is_empty()>
            <section>
                <h2 class="place">"Gerätetypen"</h2>
                <ul class="rows">
                    <For each=move || types.get() key=|one| format!("{one:?}") let((kind, amount))>
                        {
                            let name = if kind.mode.is_empty() {
                                kind.name.clone()
                            } else {
                                format!("{}, {}", kind.name, kind.mode)
                            };
                            let channels: Vec<String> = kind.channels.iter().map(u32::to_string).collect();
                            let (channels, action) = if channels.is_empty() {
                                ("keine DMX-Kanäle eingetragen".to_owned(), "Kanäle eintragen")
                            } else {
                                (format!("{} DMX-Kanäle", channels.join(" + ")), "Bearbeiten")
                            };
                            view! {
                                <li class="row">
                                    <span class="row-text">
                                        <b>{name.clone()}</b>
                                        <span>{format!("{}, {channels}", devices(amount))}</span>
                                    </span>
                                    <button
                                        class="button"
                                        aria-label=format!("{action}: {name}")
                                        on:click=move |_| {
                                            let dialog = PowerDialog::EditType(kind.clone());
                                            state.dialog.set(Some(Dialog::Power(project, dialog)));
                                        }
                                    >
                                        {action}
                                    </button>
                                </li>
                            }
                        }
                    </For>
                </ul>
            </section>
        </Show>
    }
}
