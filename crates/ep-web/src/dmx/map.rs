use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Id, ObjectRef};
use ep_planner::{Record, draw_cable, fixture_name, line_changes, load, object, patch_text};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, svg, task::spawn_local};
use planner_core::{
    dmx::{DmxReport, universes_of},
    model::{Fixture, Node, Project, de, devices},
};

use super::{
    DmxDialog,
    space::{PlanView, Space},
    view::{Point, View, nearest},
};
use crate::{
    format::count,
    power::save::{Failure, edit, not_saved, write},
    state::{AppState, Dialog, app_state},
};

/// So weit darf man danebentippen, in Bildpunkten.
const REACH: f64 = 22.0;
/// Erst ab so vielen Bildpunkten ist es ein Ziehen und kein Antippen.
const THRESHOLD: f64 = 5.0;
/// Bis hier passen Nummern und Adressen nebeneinander, in Metern je Bildpunkt.
const SCALE_WITH_NUMBERS: f64 = 0.05;
const SCALE_WITH_ADDRESSES: f64 = 0.024;
/// Kleiner als 1 px je Einheit werden Zeichen nie, von nah wachsen sie mit.
const MIN_SYMBOL: f64 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Node,
    /// Hat Adresse und Kabel.
    Ready,
    /// Adresse oder Kabel fehlt noch.
    Open,
    Fault,
    /// Braucht kein DMX.
    Silent,
}

/// Ein Gerät oder Node, wie es in der Draufsicht steht.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mark {
    pub at: Point,
    /// Höhe in Metern, nur in 3D zu sehen.
    pub height: f64,
    pub status: Status,
    /// Steht direkt am Zeichen.
    pub label: String,
    address: String,
    pub title: String,
    pub universes: BTreeSet<u32>,
}

pub(super) type Marks = BTreeMap<String, Mark>;

fn marks(plan: &Project, report: &DmxReport) -> Marks {
    let types = plan.type_map();
    let mut faulty: BTreeSet<&str> = report
        .universes
        .iter()
        .flat_map(|universe| &universe.blocks)
        .filter(|block| block.conflict)
        .map(|block| block.fixture.as_str())
        .collect();
    let broken = ["out_of_range", "wrong_line", "wired_twice"];
    for issue in &report.issues {
        if broken.contains(&issue.code.as_str()) {
            faulty.extend(issue.refs.iter().map(String::as_str));
        }
    }
    let unwired: BTreeSet<&str> = report.unwired.iter().map(String::as_str).collect();

    let fixtures = plan.fixtures.iter().map(|fixture| {
        let kind = types.get(fixture.type_id.as_str());
        let channels = kind.map(|kind| kind.channels.as_slice()).unwrap_or(&[]);
        let is_missing = |index: usize| fixture.patch.get(index).copied().flatten().is_none();
        let mut parts = channels.iter().enumerate();
        let status = if faulty.contains(fixture.id.as_str()) {
            Status::Fault
        } else if channels.iter().all(|channels| *channels == 0) {
            Status::Silent
        } else if unwired.contains(fixture.id.as_str())
            || parts.any(|(index, channels)| *channels > 0 && is_missing(index))
        {
            Status::Open
        } else {
            Status::Ready
        };
        let first = fixture.patch.iter().flatten().next();
        let address = first.map(|patch| patch_text(*patch)).unwrap_or_default();
        let status_text = match status {
            Status::Node | Status::Ready => "",
            Status::Open => ", Adresse oder Kabel fehlt",
            Status::Fault => ", Fehler",
            Status::Silent => ", ohne DMX",
        };
        let separator = if address.is_empty() { "" } else { ", " };
        let mark = Mark {
            at: [fixture.x, fixture.y],
            height: fixture.z,
            status,
            label: if fixture.fid.is_empty() {
                fixture.name.clone()
            } else {
                fixture.fid.clone()
            },
            title: format!("{}{separator}{address}{status_text}", fixture_name(fixture)),
            address,
            universes: kind
                .map(|kind| universes_of(fixture, kind))
                .unwrap_or_default(),
        };
        (fixture.id.clone(), mark)
    });
    let nodes = plan.nodes.iter().map(|node| {
        let own = plan.lines.iter().filter(|line| line.node == node.id);
        let mark = Mark {
            at: [node.x, node.y],
            height: node.z,
            status: Status::Node,
            label: node.name.clone(),
            address: String::new(),
            title: format!("Node {}", node.name),
            universes: own.map(|line| line.universe).collect(),
        };
        (node.id.clone(), mark)
    });
    fixtures.chain(nodes).collect()
}

/// Ein Kabelweg vom Node über alle Geräte.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Route {
    id: String,
    pub stops: Vec<String>,
    pub universe: u32,
    pub is_faulty: bool,
    pub title: String,
}

fn routes(plan: &Project, report: &DmxReport) -> Vec<Route> {
    let issues = report.issues.iter();
    let faulty: BTreeSet<&String> = issues
        .filter(|issue| issue.code != "wrong_line")
        .flat_map(|issue| &issue.refs)
        .collect();
    let route = |line: &planner_core::model::Line| {
        let mut stops = vec![line.node.clone()];
        stops.extend(line.fixtures.iter().cloned());
        let own = report.lines.iter().find(|one| one.id == line.id);
        let length = own.map(|own| format!(", {} m", de(own.length)));
        let output = ep_planner::output_label(plan, &line.node, line.port);
        Route {
            id: line.id.clone(),
            stops,
            universe: line.universe,
            is_faulty: faulty.contains(&line.id),
            title: format!(
                "{output}, Universum {}{}",
                line.universe,
                length.unwrap_or_default()
            ),
        }
    };
    plan.lines.iter().map(route).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Move,
    /// Nur in 3D.
    Height,
    Cable,
}

/// Was die Person gerade festhält.
#[derive(Clone, Debug, PartialEq)]
struct Grab {
    id: String,
    tool: Tool,
    /// Beim Verschieben die neue Stelle, beim Kabel die Stelle des Zeigers.
    at: Point,
    /// Wo das Kabel landen würde.
    target: Option<String>,
}

/// Der gedrückte Zeiger.
#[derive(Clone, Copy, Debug)]
struct Press {
    pointer: i32,
    pixel: [f64; 2],
    view: View,
    is_drag: bool,
}

/// Alle Geräte, Nodes und Kabel, von oben oder in 3D.
#[component]
pub fn Map(project: Id, plan: Memo<Project>, report: Memo<DmxReport>) -> impl IntoView {
    let state = app_state();
    let marks = Memo::new(move |_| report.with(|report| marks(&plan.read(), report)));
    let ids = Memo::new(move |_| marks.read().keys().cloned().collect::<Vec<_>>());
    let routes = Memo::new(move |_| report.with(|report| routes(&plan.read(), report)));
    let route_ids = Memo::new(move |_| {
        let routes = routes.read();
        routes.iter().map(|one| one.id.clone()).collect::<Vec<_>>()
    });
    let universes = Memo::new(move |_| {
        let marks = marks.read();
        let all: BTreeSet<u32> = marks
            .values()
            .flat_map(|mark| &mark.universes)
            .copied()
            .collect();
        all
    });

    let tool = RwSignal::new(Tool::Move);
    let wanted = RwSignal::new(None::<u32>);
    // Gibt es das gewählte Universum nicht mehr, gilt wieder „alle“.
    let focus = Memo::new(move |_| wanted.get().filter(|one| universes.read().contains(one)));
    let problem = RwSignal::new(None::<String>);
    let is_3d = RwSignal::new(false);
    let space = StoredValue::new_local(None::<PlanView>);
    let show_3d = move |on: bool| {
        problem.set(None);
        if !on && tool.get_untracked() == Tool::Height {
            tool.set(Tool::Move);
        }
        is_3d.set(on);
    };
    let grab = RwSignal::new(None::<Grab>);
    let press = StoredValue::new(None::<Press>);
    let saving = RwSignal::new(false);

    let canvas = NodeRef::<svg::Svg>::new();
    let size = RwSignal::new([800.0, 480.0]);
    // Links oben und Größe. Beim Scrollen ändert sich die Lage, darum immer neu.
    let measure = move || {
        let rect = canvas.get_untracked()?.get_bounding_client_rect();
        let now = [rect.width(), rect.height()];
        if now[0] > 0.0 && now != size.get_untracked() {
            size.set(now);
        }
        Some([rect.left(), rect.top()])
    };
    Effect::new(move || {
        if canvas.get().is_some() {
            // Erst nach dem Einfügen in die Seite steht die Größe fest.
            request_animation_frame(move || {
                measure();
            });
        }
    });
    let on_resize = window_event_listener(ev::resize, move |_| {
        measure();
    });
    on_cleanup(move || on_resize.remove());

    // Solange niemand den Ausschnitt ändert, ist immer alles zu sehen.
    let chosen_view = RwSignal::new(None::<View>);
    let view = Memo::new(move |_| {
        chosen_view.get().unwrap_or_else(|| {
            let marks = marks.read();
            View::around(marks.values().map(|mark| mark.at), size.get())
        })
    });
    let zoom = move |factor: f64, pixel: Option<[f64; 2]>| {
        if is_3d.get_untracked() {
            space.with_value(|space| space.iter().for_each(|space| space.zoom(factor)));
            return;
        }
        let size = size.get_untracked();
        let pixel = pixel.unwrap_or(size.map(|pixels| pixels / 2.0));
        let zoomed = view.get_untracked().zoomed(factor, pixel, size);
        chosen_view.set(Some(zoomed));
    };
    let pixel = move |event: &web_sys::MouseEvent| {
        let [left, top] = measure().unwrap_or_default();
        [
            f64::from(event.client_x()) - left,
            f64::from(event.client_y()) - top,
        ]
    };
    let hit = move |at: Point, view: View, without: Option<&str>| {
        let marks = marks.read_untracked();
        let things = marks
            .iter()
            .filter(|(id, _)| Some(id.as_str()) != without)
            .map(|(id, mark)| (id.clone(), mark.at));
        nearest(things, at, REACH * view.scale)
    };

    let on_down = move |event: ev::PointerEvent| {
        if event.button() != 0 || press.read_value().is_some() || saving.get_untracked() {
            return;
        }
        let pixel = pixel(&event);
        let view = view.get_untracked();
        // Sonst springt der Ausschnitt, sobald ein Gerät außen anders steht.
        chosen_view.set(Some(view));
        if let Some(canvas) = canvas.get_untracked() {
            // Ohne das gehen nur Bewegungen außerhalb der Fläche verloren.
            let _ = canvas.set_pointer_capture(event.pointer_id());
        }
        problem.set(None);
        press.set_value(Some(Press {
            pointer: event.pointer_id(),
            pixel,
            view,
            is_drag: false,
        }));
    };
    let on_move = move |event: ev::PointerEvent| {
        let Some(mut held) = press.get_value() else {
            return;
        };
        if held.pointer != event.pointer_id() {
            return;
        }
        let now = pixel(&event);
        let by = [now[0] - held.pixel[0], now[1] - held.pixel[1]];
        let size = size.get_untracked();
        let start = held.view.to_plan(held.pixel, size);
        if !held.is_drag {
            if by[0].hypot(by[1]) < THRESHOLD {
                return;
            }
            held.is_drag = true;
            press.set_value(Some(held));
            grab.set(hit(start, held.view, None).map(|id| Grab {
                id,
                tool: tool.get_untracked(),
                at: start,
                target: None,
            }));
        }
        let Some(mut held_thing) = grab.get_untracked() else {
            chosen_view.set(Some(held.view.moved(by)));
            return;
        };
        let pointer = held.view.to_plan(now, size);
        match held_thing.tool {
            Tool::Move | Tool::Height => {
                let origin = marks
                    .read_untracked()
                    .get(&held_thing.id)
                    .map(|mark| mark.at);
                let origin = origin.unwrap_or(start);
                // Auf Zentimeter genau reicht, und die Zahlen bleiben lesbar.
                held_thing.at = [0, 1].map(|axis| {
                    ((origin[axis] + pointer[axis] - start[axis]) * 100.0).round() / 100.0
                });
            }
            Tool::Cable => {
                held_thing.at = pointer;
                held_thing.target = hit(pointer, held.view, Some(&held_thing.id));
            }
        }
        grab.set(Some(held_thing));
    };
    let on_up = move |event: ev::PointerEvent| {
        let Some(held) = press.get_value() else {
            return;
        };
        if held.pointer != event.pointer_id() {
            return;
        }
        press.set_value(None);
        if !held.is_drag {
            let at = held.view.to_plan(held.pixel, size.get_untracked());
            if let Some(id) = hit(at, held.view, None) {
                let dialog = dialog_for(&plan.read_untracked(), &id, tool.get_untracked());
                state
                    .dialog
                    .set(dialog.map(|dialog| Dialog::Dmx(project, dialog)));
            }
            return;
        }
        let Some(held) = grab.get_untracked() else {
            return;
        };
        if held.tool == Tool::Cable && held.target.is_none() {
            grab.set(None);
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let result = match (&held.tool, &held.target) {
                (Tool::Cable, Some(target)) => save_cable(state, project, &held.id, target).await,
                _ => {
                    save_move(
                        state,
                        project,
                        &plan.get_untracked(),
                        &held.id,
                        held.at,
                        None,
                    )
                    .await
                }
            };
            // Erst jetzt loslassen, sonst springt das Gerät kurz zurück.
            grab.set(None);
            saving.set(false);
            problem.set(result.err());
        });
    };
    let on_cancel = move |_: ev::PointerEvent| {
        press.set_value(None);
        if !saving.get_untracked() {
            grab.set(None);
        }
    };
    let on_wheel = move |event: ev::WheelEvent| {
        // Ohne Strg scrollt die Seite wie gewohnt. Zwei Finger auf dem Touchpad
        // meldet der Browser ebenfalls mit Strg.
        if event.ctrl_key() {
            event.prevent_default();
            let factor = (event.delta_y() * 0.005).clamp(-0.5, 0.5).exp();
            zoom(factor, Some(pixel(&event)));
        }
    };

    // Bei jeder Bewegung ändert sich `grab`. Darauf achten darf nur, was gerade
    // bewegt wird, sonst rechnen bei großen Plänen alle Geräte ständig mit.
    let held = Memo::new(move |_| {
        let grab = grab.get().filter(|grab| grab.tool == Tool::Move);
        grab.map(|grab| grab.id)
    });
    let target = Memo::new(move |_| grab.get().and_then(|grab| grab.target));
    let place = move |id: &str| {
        let is_held = held.with(|held| held.as_deref() == Some(id));
        let at = is_held.then(|| grab.with(|grab| grab.as_ref().map(|grab| grab.at)));
        at.flatten()
            .or_else(|| marks.read().get(id).map(|mark| mark.at))
    };
    let new_cable = move || {
        let grab = grab.get().filter(|grab| grab.tool == Tool::Cable)?;
        let marks = marks.read();
        let from = marks.get(&grab.id)?.at;
        let target = grab.target.as_ref().and_then(|target| marks.get(target));
        let to = target.map_or(grab.at, |target| target.at);
        Some(view! {
            <polyline class="cable new" class:fits=target.is_some() points=points([from, to]) />
        })
    };
    let summary = move || {
        plan.with(|plan| {
            let nodes = count(plan.nodes.len() as i64, "Node", "Nodes");
            format!(
                "Plan mit {} und {nodes}. Alles lässt sich auch in den Listen darunter ändern.",
                devices(plan.fixtures.len())
            )
        })
    };
    let grid = move || view.read().grid();

    view! {
        <section class="map" aria-labelledby="map-title">
            <h2 id="map-title">"Plan"</h2>
            <div class="map-tools">
                <fieldset class="steps">
                    <legend class="visually-hidden">"Ansicht"</legend>
                    <Choice name="map-view" text="Von oben" checked=move || !is_3d.get() on_choose=move |()| show_3d(false) />
                    <Choice name="map-view" text="3D" checked=is_3d on_choose=move |()| show_3d(true) />
                </fieldset>
                <fieldset class="steps">
                    <legend class="visually-hidden">"Was Ziehen bewirkt"</legend>
                    <ToolChoice tool one=Tool::Move text="Verschieben" />
                    <Show when=move || is_3d.get()>
                        <ToolChoice tool one=Tool::Height text="Höhe ändern" />
                    </Show>
                    <ToolChoice tool one=Tool::Cable text="Kabel ziehen" />
                </fieldset>
                <select
                    aria-label="Universum hervorheben"
                    on:change=move |event| wanted.set(event_target_value(&event).parse().ok())
                >
                    <option value="" prop:selected=move || focus.read().is_none()>
                        "Alle Universen"
                    </option>
                    <For each=move || universes.get() key=|universe| *universe let:universe>
                        <option
                            value=universe.to_string()
                            prop:selected=move || focus.get() == Some(universe)
                        >
                            {format!("Universum {universe}")}
                        </option>
                    </For>
                </select>
                <div class="zoom">
                    <button class="button" aria-label="Vergrößern" on:click=move |_| zoom(1.0 / 1.5, None)>
                        "+"
                    </button>
                    <button class="button" aria-label="Verkleinern" on:click=move |_| zoom(1.5, None)>
                        "−"
                    </button>
                    <button class="button" on:click=move |_| {
                        chosen_view.set(None);
                        space.with_value(|space| space.iter().for_each(PlanView::show_all));
                    }>"Alles zeigen"</button>
                </div>
            </div>
            <div class="map-area">
            <Show when=move || is_3d.get()>
                <Space
                    project
                    plan
                    marks
                    routes
                    focus
                    tool
                    problem
                    label=Signal::derive(summary)
                    space
                    on_failure=move |text| {
                        show_3d(false);
                        problem.set(Some(text));
                    }
                />
            </Show>
            <Show when=move || !is_3d.get()>
            <svg
                node_ref=canvas
                role="img"
                aria-label=summary
                viewBox=move || view.read().view_box(size.get())
                class:cabling=move || tool.get() == Tool::Cable
                class:numbers=move || { view.read().scale <= SCALE_WITH_NUMBERS }
                class:addresses=move || { view.read().scale <= SCALE_WITH_ADDRESSES }
                style:--symbol=move || view.read().scale.max(MIN_SYMBOL).to_string()
                on:pointerdown=on_down
                on:pointermove=on_move
                on:pointerup=on_up
                on:pointercancel=on_cancel
                on:wheel=on_wheel
            >
                <defs>
                    <pattern
                        id="map-grid"
                        width=grid
                        height=grid
                        patternUnits="userSpaceOnUse"
                    >
                        <path class="grid" d=move || format!("M 0 {0} V 0 H {0}", grid()) />
                    </pattern>
                </defs>
                <GridArea view size />
                <For each=move || route_ids.get() key=|id| id.clone() let:id>
                    {
                        let route = Memo::new(move |_| {
                            routes.read().iter().find(|one| one.id == id).cloned()
                        });
                        let path = Memo::new(move |_| {
                            let route = route.get();
                            let stops = route.iter().flat_map(|route| &route.stops);
                            points(stops.filter_map(|stop| place(stop)))
                        });
                        let is_dim = move || {
                            let universe = route.read().as_ref().map(|route| route.universe);
                            focus.get().is_some() && focus.get() != universe
                        };
                        view! {
                            <polyline
                                class="cable"
                                class:fault=move || {
                                    route.read().as_ref().is_some_and(|route| route.is_faulty)
                                }
                                class:dim=is_dim
                                points=path
                            >
                                <title>{move || route.get().map(|route| route.title)}</title>
                            </polyline>
                        }
                    }
                </For>
                {new_cable}
                <For each=move || ids.get() key=|id| id.clone() let:id>
                    {
                        let key = StoredValue::new(id);
                        let mark = Memo::new(move |_| marks.read().get(key.read_value().as_str()).cloned());
                        let at = Memo::new(move |_| place(&key.read_value()));
                        let is_target = move || {
                            target.with(|target| target.as_deref() == Some(key.read_value().as_str()))
                        };
                        let is_dim = move || {
                            let focus = focus.get();
                            focus.is_some_and(|focus| {
                                mark.with(|mark| {
                                    !mark.as_ref().is_some_and(|mark| mark.universes.contains(&focus))
                                })
                            })
                        };
                        view! {
                            <g
                                class="mark"
                                class:dim=is_dim
                                class:target=is_target
                                transform=move || {
                                    at.get().map(|[x, y]| format!("translate({x} {})", -y))
                                }
                            >
                                {move || mark.get().map(|mark| view! { <Symbol mark /> })}
                            </g>
                        }
                    }
                </For>
            </svg>
            </Show>
            // Liegt über dem Plan, damit er beim nächsten Ziehen nicht verrutscht.
            <p role="alert" class="problem">{problem}</p>
            </div>
            <p class="soft">
                {move || match tool.get() {
                    Tool::Move => {
                        "Zieh ein Gerät oder einen Node an seine Stelle. Antippen öffnet Position und Adresse. "
                    }
                    Tool::Height => {
                        "Zieh ein Gerät oder einen Node nach oben oder unten. Antippen öffnet Position und Adresse. "
                    }
                    Tool::Cable => {
                        "Zieh vom Node zum ersten Gerät und dann von Gerät zu Gerät. Antippen öffnet die Auswahl als Liste. "
                    }
                }}
                {move || is_3d.get().then_some("Daneben ziehen dreht die Ansicht. ")}
                "Gefüllt heißt fertig, leer heißt Adresse oder Kabel fehlt, ein Ausrufezeichen heißt Fehler. "
                {move || {
                    let cell = if is_3d.get() { floor_cell(&marks.read()) } else { grid() };
                    format!("Ein Kästchen ist {} m breit.", de(cell))
                }}
            </p>
        </section>
    }
}

#[component]
fn ToolChoice(tool: RwSignal<Tool>, one: Tool, text: &'static str) -> impl IntoView {
    view! {
        <Choice name="map-tool" text checked=move || tool.get() == one on_choose=move |()| tool.set(one) />
    }
}

#[component]
fn Choice(
    name: &'static str,
    text: &'static str,
    #[prop(into)] checked: Signal<bool>,
    #[prop(into)] on_choose: Callback<()>,
) -> impl IntoView {
    view! {
        <label>
            <input type="radio" name=name prop:checked=checked on:change=move |_| on_choose.run(()) />
            {text}
        </label>
    }
}

/// Wie breit ein Kästchen am Boden ist, damit es nicht zu viele werden.
pub(super) fn floor_cell(marks: &Marks) -> f64 {
    let side = |axis: usize| {
        let along = || marks.values().map(|mark| mark.at[axis]);
        along().fold(f64::MIN, f64::max) - along().fold(f64::MAX, f64::min)
    };
    let widest = side(0).max(side(1));
    let mut cell = 1.0;
    while widest / cell > 40.0 {
        cell *= 5.0;
    }
    cell
}

/// Das Raster hinter allem, genau so groß wie der Ausschnitt.
#[component]
fn GridArea(view: Memo<View>, size: RwSignal<[f64; 2]>) -> impl IntoView {
    let side = move |axis: usize| size.get()[axis] * view.read().scale;
    view! {
        <rect
            fill="url(#map-grid)"
            x=move || view.read().center[0] - side(0) / 2.0
            y=move || -view.read().center[1] - side(1) / 2.0
            width=move || side(0)
            height=move || side(1)
        />
    }
}

/// Eine Einheit ist hier ein Bildpunkt, siehe `--symbol` im Stylesheet.
#[component]
fn Symbol(mark: Mark) -> impl IntoView {
    let shape = match mark.status {
        Status::Node => {
            view! { <rect class="node" x="-13" y="-10" width="26" height="20" rx="4" /> }.into_any()
        }
        Status::Ready => view! { <circle class="ready" r="8" /> }.into_any(),
        Status::Open => view! { <circle class="open" r="7" /> }.into_any(),
        Status::Silent => view! { <circle class="silent" r="6" /> }.into_any(),
        Status::Fault => {
            view! { <circle class="fault" r="10" /><text class="sign" y="5">"!"</text> }.into_any()
        }
    };
    let is_node = mark.status == Status::Node;
    view! {
        <g class="symbol">
            <title>{mark.title}</title>
            {shape}
            <text class=if is_node { "name" } else { "number" } y="23">{mark.label}</text>
            <text class="address" y="35">{mark.address}</text>
        </g>
    }
}

/// Für das Attribut `points`. Dort zeigt y nach unten.
fn points(stops: impl IntoIterator<Item = Point>) -> String {
    let stops = stops.into_iter().map(|[x, y]| format!("{x},{}", -y));
    stops.collect::<Vec<_>>().join(" ")
}

pub(super) fn dialog_for(plan: &Project, id: &str, tool: Tool) -> Option<DmxDialog> {
    if let Some(node) = plan.nodes.iter().find(|one| one.id == id) {
        return Some(DmxDialog::EditNode(node.clone()));
    }
    let fixture = plan.fixtures.iter().find(|one| one.id == id)?.clone();
    Some(match tool {
        Tool::Move | Tool::Height => DmxDialog::Fixture(fixture),
        Tool::Cable => DmxDialog::Cable(fixture),
    })
}

/// Ohne `height` bleibt die Höhe, wie sie ist.
pub(super) async fn save_move(
    state: AppState,
    project: Id,
    plan: &Project,
    id: &str,
    [x, y]: Point,
    height: Option<f64>,
) -> Result<(), String> {
    if let Some(node) = plan.nodes.iter().find(|one| one.id == id) {
        let new = Node {
            x,
            y,
            z: height.unwrap_or(node.z),
            ..node.clone()
        };
        return save(state, project, id, node, &new).await;
    }
    match plan.fixtures.iter().find(|one| one.id == id) {
        Some(fixture) => {
            let new = Fixture {
                x,
                y,
                z: height.unwrap_or(fixture.z),
                ..fixture.clone()
            };
            save(state, project, id, fixture, &new).await
        }
        None => Err("Nicht gespeichert. Es wurde inzwischen gelöscht.".to_owned()),
    }
}

async fn save<R: Record>(
    state: AppState,
    project: Id,
    id: &str,
    before: &R,
    new: &R,
) -> Result<(), String> {
    let object: Option<ObjectRef> = object(project, id);
    let result = write(state, project, |history| {
        let object = object.ok_or_else(|| not_saved("Es wurde inzwischen gelöscht."))?;
        edit(history, object, before, new)
    });
    result.await.map_err(|failure| match failure {
        Failure::Text(text) => text,
        Failure::Changed(..) => {
            "Nicht gespeichert, denn es wurde inzwischen anderswo verschoben.".to_owned()
        }
    })
}

pub(super) async fn save_cable(
    state: AppState,
    project: Id,
    from: &str,
    to: &str,
) -> Result<(), String> {
    let result = write::<()>(state, project, |history| {
        // Gerechnet wird auf dem neuesten Stand, auch aus anderen Tabs.
        let plan = load(history, project);
        let lines =
            draw_cable(&plan, from, to).map_err(|error| Failure::Text(error.to_string()))?;
        line_changes(project, &plan.lines, &lines, new_id).map_err(not_saved)
    });
    match result.await {
        Ok(()) => {
            state.notify("Kabel gespeichert.");
            Ok(())
        }
        Err(Failure::Text(text)) => Err(text),
        Err(Failure::Changed(..)) => Ok(()),
    }
}
