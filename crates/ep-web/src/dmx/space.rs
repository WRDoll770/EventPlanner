//! Der Plan in 3D. Gezeichnet wird er von `model-viewer/src/plan.js`.

use ep_core::Id;
use ep_web_store::Placement;
use js_sys::{Array, ArrayBuffer, Function, Object, Promise, Reflect};
use leptos::{html, prelude::*, task::spawn_local};
use planner_core::model::Project;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlElement;

use super::location::Location;
use super::map::{Marks, Route, Status, Tool, dialog_for, floor_cell, save_cable, save_move};
use crate::{
    model_viewer::library,
    state::{Dialog, app_state},
};

const FAILED: &str =
    "Dieser Browser kann den Plan gerade nicht in 3D zeigen. Von oben geht alles wie gewohnt.";

/// Die geöffnete 3D-Ansicht. Sie belegt Grafikspeicher, bis man sie schließt.
pub struct PlanView {
    view: JsValue,
    _on_move: Closure<dyn FnMut(String, Vec<f64>)>,
    _on_cable: Closure<dyn FnMut(String, String)>,
    _on_open: Closure<dyn FnMut(String)>,
}

/// Was die Person in 3D getan hat.
enum Action {
    /// Neue Stelle: x, y und die Höhe in Metern.
    Move(String, [f64; 3]),
    Cable(String, String),
    Open(String),
}

impl PlanView {
    async fn open(
        host: &HtmlElement,
        label: &str,
        on_action: impl Fn(Action) + Copy + 'static,
    ) -> Result<Self, JsValue> {
        let mount: Function = Reflect::get(&library().await?, &"mountPlan".into())?.dyn_into()?;
        let on_move = Closure::<dyn FnMut(String, Vec<f64>)>::new(move |id, at: Vec<f64>| {
            if let Ok(at) = <[f64; 3]>::try_from(at) {
                on_action(Action::Move(id, at));
            }
        });
        let on_cable = Closure::<dyn FnMut(String, String)>::new(move |from, to| {
            on_action(Action::Cable(from, to));
        });
        let on_open = Closure::<dyn FnMut(String)>::new(move |id| on_action(Action::Open(id)));
        let options = object(&[
            ("label", label.into()),
            ("onMove", on_move.as_ref().clone()),
            ("onCable", on_cable.as_ref().clone()),
            ("onOpen", on_open.as_ref().clone()),
        ])?;
        Ok(Self {
            view: mount.call2(&JsValue::UNDEFINED, host, &options)?,
            _on_move: on_move,
            _on_cable: on_cable,
            _on_open: on_open,
        })
    }

    pub fn zoom(&self, factor: f64) {
        self.call("zoom", &factor.into());
    }

    pub fn show_all(&self) {
        self.call("showAll", &JsValue::UNDEFINED);
    }

    fn update(&self, plan: &JsValue) {
        self.call("update", plan);
    }

    /// Das Speichern ist fertig, ab jetzt gilt wieder der Plan.
    fn release(&self) {
        self.call("release", &JsValue::UNDEFINED);
    }

    /// Zeigt das Modell hinter dem Plan, bei `None` keines. Fertig ist es erst,
    /// wenn das Ergebnis da ist.
    pub fn set_location(&self, data: Option<&ArrayBuffer>) -> Result<JsFuture, JsValue> {
        let data = data.map_or(JsValue::NULL, JsValue::from);
        let loading = self.function("setLocation")?.call1(&self.view, &data)?;
        Ok(loading.dyn_into::<Promise>()?.into())
    }

    pub fn place_location(&self, placement: &Placement) {
        let Placement { x, y, z, turn, .. } = *placement;
        let at: Array = [x, y, z].map(JsValue::from).iter().collect();
        let result = self
            .function("placeLocation")
            .and_then(|function| function.call2(&self.view, &at, &turn.into()));
        if let Err(error) = result {
            leptos::logging::error!("{error:?}");
        }
    }

    fn function(&self, name: &str) -> Result<Function, JsValue> {
        Reflect::get(&self.view, &name.into())?.dyn_into()
    }

    fn call(&self, name: &str, value: &JsValue) {
        let result = self
            .function(name)
            .and_then(|function| function.call1(&self.view, value));
        // Der Plan selbst ist unberührt. Den Fehler zeigt die Konsole.
        if let Err(error) = result {
            leptos::logging::error!("{error:?}");
        }
    }
}

impl Drop for PlanView {
    fn drop(&mut self) {
        self.call("dispose", &JsValue::UNDEFINED);
    }
}

#[component]
pub fn Space(
    project: Id,
    plan: Memo<Project>,
    marks: Memo<Marks>,
    routes: Memo<Vec<Route>>,
    focus: Memo<Option<u32>>,
    tool: RwSignal<Tool>,
    problem: RwSignal<Option<String>>,
    #[prop(into)] label: Signal<String>,
    /// Damit auch die Knöpfe über dem Plan die Ansicht erreichen.
    space: StoredValue<Option<PlanView>, LocalStorage>,
    #[prop(into)] on_failure: Callback<String>,
) -> impl IntoView {
    let state = app_state();
    let host = NodeRef::<html::Div>::new();
    let is_ready = RwSignal::new(false);
    let release = move || {
        space.try_with_value(|space| space.iter().for_each(PlanView::release));
    };

    let on_action = move |action| {
        problem.set(None);
        let saving = async move {
            match action {
                Action::Open(id) => {
                    let dialog = dialog_for(&plan.read_untracked(), &id, tool.get_untracked());
                    state
                        .dialog
                        .set(dialog.map(|dialog| Dialog::Dmx(project, dialog)));
                    return;
                }
                Action::Move(id, [x, y, height]) => {
                    let plan = plan.get_untracked();
                    let result = save_move(state, project, &plan, &id, [x, y], Some(height)).await;
                    problem.try_set(result.err());
                }
                Action::Cable(from, to) => {
                    let result = save_cable(state, project, &from, &to).await;
                    problem.try_set(result.err());
                }
            }
            // Erst jetzt loslassen, sonst springt das Gerät kurz zurück.
            release();
        };
        spawn_local(saving);
    };

    Effect::new(move || {
        let Some(host) = host.get() else {
            return;
        };
        spawn_local(async move {
            let label = label.get_untracked();
            let opened = PlanView::open(&host, &label, on_action).await;
            // Schon wieder geschlossen? Dann räumt die Ansicht hier gleich auf.
            if is_ready.try_get_untracked().is_none() {
                return;
            }
            match opened {
                Ok(view) => {
                    space.set_value(Some(view));
                    is_ready.set(true);
                }
                Err(error) => {
                    leptos::logging::warn!("{error:?}");
                    on_failure.run(FAILED.to_owned());
                }
            }
        });
    });
    Effect::new(move || {
        if !is_ready.get() {
            return;
        }
        let drawn = scene(&marks.read(), &routes.read(), focus.get(), tool.get());
        match drawn {
            Ok(drawn) => space.with_value(|space| {
                space.iter().for_each(|space| space.update(&drawn));
            }),
            Err(error) => leptos::logging::error!("{error:?}"),
        }
    });
    on_cleanup(move || {
        space.try_set_value(None);
    });

    view! {
        <div class="space" node_ref=host></div>
        <Show when=move || !is_ready.get()>
            <p class="empty">"Wird geladen …"</p>
        </Show>
        <Show when=move || is_ready.get()>
            <Location project marks space />
        </Show>
    }
}

/// So erwartet `plan.js` den Plan.
fn scene(
    marks: &Marks,
    routes: &[Route],
    focus: Option<u32>,
    tool: Tool,
) -> Result<JsValue, JsValue> {
    let all = Array::new();
    for (id, mark) in marks {
        let at = [mark.at[0], mark.at[1], mark.height].map(JsValue::from);
        let universes = mark.universes.iter().copied().map(JsValue::from);
        all.push(&object(&[
            ("id", id.into()),
            ("at", at.iter().collect::<Array>().into()),
            ("status", status_name(mark.status).into()),
            ("label", mark.label.as_str().into()),
            ("title", mark.title.as_str().into()),
            ("universes", universes.collect::<Array>().into()),
        ])?);
    }
    let ways = Array::new();
    for route in routes {
        let stops = route.stops.iter().map(JsValue::from);
        ways.push(&object(&[
            ("stops", stops.collect::<Array>().into()),
            ("universe", route.universe.into()),
            ("isFaulty", route.is_faulty.into()),
            ("title", route.title.as_str().into()),
        ])?);
    }
    let tool = match tool {
        Tool::Move => "move",
        Tool::Height => "height",
        Tool::Cable => "cable",
    };
    object(&[
        ("marks", all.into()),
        ("routes", ways.into()),
        ("focus", focus.map_or(JsValue::NULL, JsValue::from)),
        ("tool", tool.into()),
        ("cell", floor_cell(marks).into()),
    ])
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Node => "node",
        Status::Ready => "ready",
        Status::Open => "open",
        Status::Fault => "fault",
        Status::Silent => "silent",
    }
}

fn object(fields: &[(&str, JsValue)]) -> Result<JsValue, JsValue> {
    let object = Object::new();
    for (name, value) in fields {
        Reflect::set(&object, &(*name).into(), value)?;
    }
    Ok(object.into())
}
