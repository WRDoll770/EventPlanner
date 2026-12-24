use std::time::Duration;

use ep_core::Id;
use ep_planner::{load, number_text, suggest_dmx};
use ep_web_store::new_id;
use leptos::{prelude::*, task::spawn_local};
use planner_core::{
    dmx::evaluate,
    model::{Project, devices},
};

use super::{
    DmxDialog,
    lines::{Lines, Types},
    map::Map,
    universes::Universes,
};
use crate::{
    power::{
        Issues, PowerDialog, Safety, plan_of,
        save::{Failure, not_saved, write},
    },
    state::{AppState, Dialog, app_state},
};

/// So viele Meldungen stehen offen über dem Plan.
const VISIBLE_ISSUES: usize = 5;

#[component]
pub fn DmxPage(project: Id) -> impl IntoView {
    let state = app_state();
    let plan = plan_of(state, project);
    // Der Plan meldet sich nur, wenn er sich geändert hat. Dann ist auch das
    // Ergebnis neu.
    let report = Memo::new_with_compare(move |_| evaluate(&plan.read()), |_, _| true);
    let issues = Memo::new(move |_| report.with(|report| report.issues.clone()));
    let calculating = RwSignal::new(false);
    let has_nodes = Memo::new(move |_| !plan.read().nodes.is_empty());
    let has_fixtures = Memo::new(move |_| !plan.read().fixtures.is_empty());
    let open = move |dialog: DmxDialog| state.dialog.set(Some(Dialog::Dmx(project, dialog)));
    let open_shared = move |dialog: PowerDialog| {
        state.dialog.set(Some(Dialog::Power(project, dialog)));
    };

    let on_suggest = move |_| {
        if calculating.get_untracked() {
            return;
        }
        calculating.set(true);
        // Erst zeigt der Browser, dass gerechnet wird, denn solange steht die Seite.
        set_timeout(
            move || {
                spawn_local(async move {
                    match calculate(state, project, plan.get_untracked()).await {
                        Ok(text) => state.notify(text),
                        Err(text) => state.alert.set(Some(text)),
                    }
                    calculating.set(false);
                });
            },
            Duration::from_millis(30),
        );
    };

    view! {
        <Safety />
        <div class="tools">
            <button
                class="button primary"
                disabled=move || calculating.get() || !has_nodes.get() || !has_fixtures.get()
                on:click=on_suggest
            >
                {move || if calculating.get() { "Wird berechnet …" } else { "Vorschlag berechnen" }}
            </button>
            <button class="button" on:click=move |_| {
                open(DmxDialog::CreateNode(free_place(&plan.read_untracked())));
            }>"Neuer Node"</button>
            <button class="button" on:click=move |_| open_shared(PowerDialog::CreateType)>
                "Geräte anlegen"
            </button>
            <button class="button" on:click=move |_| open_shared(PowerDialog::Import)>
                "MVR laden"
            </button>
            <button class="button" on:click=move |_| open_shared(PowerDialog::ImportGdtf)>
                "GDTF laden"
            </button>
        </div>
        <Show
            when=move || has_nodes.get() || has_fixtures.get()
            fallback=|| {
                view! {
                    <div class="empty">
                        <h2>"Noch nichts zu sehen"</h2>
                        <p>"Lade eine MVR- oder GDTF-Datei, oder leg Geräte und Nodes von Hand an."</p>
                    </div>
                }
            }
        >
            <Issues issues limit=VISIBLE_ISSUES />
            <Map project plan report />
            <div class="assumptions">
                <p>{move || limits(&plan.read())}</p>
                <button class="button" on:click=move |_| open(DmxDialog::Limits)>
                    "Grenzen ändern"
                </button>
            </div>
            <Lines project plan report />
            <Universes project plan report />
            <Types project plan />
        </Show>
    }
}

fn limits(plan: &Project) -> String {
    let settings = &plan.settings;
    format!(
        "Je Linie höchstens {} und {} m Kabel. Gerechnet wird rechtwinklig entlang der Traversen, \
         mit Höhe und {} m Zugabe je Kabel.",
        devices(settings.max_per_line as usize),
        number_text(settings.max_line_m),
        number_text(settings.slack_m),
    )
}

/// Links neben allen Geräten, unter dem letzten Node.
fn free_place(plan: &Project) -> [f64; 2] {
    if let Some(low) = plan.nodes.iter().min_by(|a, b| a.y.total_cmp(&b.y)) {
        return [low.x, low.y - 2.0];
    }
    let left = plan.fixtures.iter().min_by(|a, b| a.x.total_cmp(&b.x));
    left.map_or([0.0, 0.0], |fixture| [fixture.x - 2.0, fixture.y])
}

/// Rechnet auf dem gezeigten Stand und speichert nur, wenn er noch gilt.
async fn calculate(state: AppState, project: Id, plan: Project) -> Result<String, String> {
    let suggested = suggest_dmx(project, &plan, new_id)
        .map_err(|error| format!("Nicht gespeichert. {error}"))?;
    let has_changes = !suggested.changes.is_empty();
    let result = write::<()>(state, project, |history| {
        if load(history, project) != plan {
            return Err(not_saved(
                "Der Plan wurde inzwischen geändert. Bitte berechne den Vorschlag noch einmal.",
            ));
        }
        Ok(suggested.changes.clone())
    })
    .await;
    if let Err(Failure::Text(text)) = result {
        return Err(text);
    }
    Ok(match suggested.without_output {
        0 if has_changes => "Vorschlag gespeichert.".to_owned(),
        0 => "Der Vorschlag ist derselbe wie bisher.".to_owned(),
        open => format!(
            "{} ohne freien Ausgang. Dafür fehlt ein Node.",
            devices(open)
        ),
    })
}
