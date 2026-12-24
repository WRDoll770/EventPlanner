use ep_core::Id;
use ep_planner::{checked_circuits, load, number_text, suggest};
use leptos::{prelude::*, task::spawn_local};
use planner_core::{
    model::{Issue, Project, Severity, devices},
    power::{PowerReport, evaluate},
};

use super::{
    PowerDialog,
    feeds::Feeds,
    fixtures::Fixtures,
    save::{Failure, not_saved, write},
};
use crate::{
    format::count,
    state::{AppState, Data, Dialog, app_state},
};

/// Der Plan eines Projekts, wie er gerade gespeichert ist.
pub fn plan_of(state: AppState, project: Id) -> Memo<Project> {
    Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => load(&snapshot.current, project),
            _ => Project::default(),
        })
    })
}

pub fn report_of(plan: Memo<Project>) -> Memo<PowerReport> {
    // Der Plan meldet sich nur, wenn er sich geändert hat. Dann ist auch das
    // Ergebnis neu.
    Memo::new_with_compare(move |_| evaluate(&plan.read()), |_, _| true)
}

#[component]
pub fn PowerPage(project: Id) -> impl IntoView {
    let state = app_state();
    let plan = plan_of(state, project);
    let report = report_of(plan);
    let issues = Memo::new(move |_| report.with(|report| report.issues.clone()));
    let calculating = RwSignal::new(false);
    let open = move |dialog: PowerDialog| {
        state.dialog.set(Some(Dialog::Power(project, dialog)));
    };
    let has_feeds = Memo::new(move |_| !plan.read().feeds.is_empty());
    let has_fixtures = Memo::new(move |_| !plan.read().fixtures.is_empty());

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
            std::time::Duration::from_millis(30),
        );
    };

    view! {
        <Safety />
        <div class="tools">
            <button
                class="button primary"
                disabled=move || calculating.get() || !has_feeds.get() || !has_fixtures.get()
                on:click=on_suggest
            >
                {move || if calculating.get() { "Wird berechnet …" } else { "Vorschlag berechnen" }}
            </button>
            <button class="button" on:click=move |_| open(PowerDialog::CreateFeed)>
                "Neue Zuleitung"
            </button>
            <button class="button" on:click=move |_| open(PowerDialog::CreateType)>
                "Geräte anlegen"
            </button>
            <button class="button" on:click=move |_| open(PowerDialog::Import)>"MVR laden"</button>
            <button class="button" on:click=move |_| open(PowerDialog::ImportGdtf)>
                "GDTF laden"
            </button>
        </div>
        <Issues issues />
        <div class="assumptions">
            <p>{move || report.with(|report| assumptions(&plan.read(), report))}</p>
            <button class="button" on:click=move |_| open(PowerDialog::Settings)>
                "Annahmen ändern"
            </button>
        </div>
        <Feeds project plan report />
        <Fixtures project plan />
    }
}

/// Rechnet auf dem gezeigten Stand und speichert nur, wenn er noch gilt.
async fn calculate(state: AppState, project: Id, plan: Project) -> Result<String, String> {
    let (changes, outcome) = suggest(project, &plan);
    let has_changes = !changes.is_empty();
    let result = write::<()>(state, project, |history| {
        if load(history, project) != plan {
            return Err(not_saved(
                "Der Plan wurde inzwischen geändert. Bitte berechne den Vorschlag noch einmal.",
            ));
        }
        Ok(changes.clone())
    })
    .await;
    if let Err(Failure::Text(text)) = result {
        return Err(text);
    }
    Ok(match outcome.unplaced.len() {
        0 if has_changes => "Vorschlag gespeichert.".to_owned(),
        0 => "Der Vorschlag ist derselbe wie bisher.".to_owned(),
        open if outcome.capacity_short => format!(
            "{} ohne Platz. Die Zuleitungen reichen dafür nicht.",
            devices(open)
        ),
        open => format!("{} ohne passenden Stromkreis.", devices(open)),
    })
}

fn assumptions(plan: &Project, report: &PowerReport) -> String {
    let settings = &plan.settings;
    let percent = |share: f64| number_text(share * 100.0);
    let mut text = format!(
        "Gerechnet mit {} V, Leistungsfaktor {}, {} % Reserve und {} % Gleichzeitigkeit.",
        number_text(settings.voltage),
        number_text(settings.cos_phi),
        percent(settings.reserve),
        percent(settings.simultaneity),
    );
    if settings.max_per_circuit > 0 {
        text += &format!(
            " Höchstens {} je Stromkreis.",
            devices(settings.max_per_circuit as usize)
        );
    }
    let limit = percent(settings.max_voltage_drop);
    text += &match checked_circuits(plan, report) {
        (_, 0) => format!(" Spannungsfall noch nicht geprüft, Grenze {limit} %."),
        (checked, used) => format!(
            " Spannungsfall bei {checked} von {used} benutzten Stromkreisen geprüft, Grenze {limit} %."
        ),
    };
    text + " Nicht geprüft sind Einschaltströme und ob die Querschnitte für den Strom reichen."
}

/// Der Hinweis, den jede Seite mit Ergebnissen aus `planner-core` braucht.
#[component]
pub fn Safety() -> impl IntoView {
    view! {
        <p class="safety">
            <b>"Nur eine Planungshilfe."</b>
            " Eine Elektrofachkraft muss den Plan prüfen."
        </p>
    }
}

/// Alle Meldungen, das Dringendste zuerst. Was über `limit` hinausgeht, steht
/// zum Aufklappen darunter.
#[component]
pub fn Issues(issues: Memo<Vec<Issue>>, #[prop(optional)] limit: Option<usize>) -> impl IntoView {
    let sorted = Memo::new(move |_| {
        let mut issues: Vec<Issue> = issues.get();
        issues.sort_by_key(|issue| issue.severity);
        issues
    });
    let limit = limit.unwrap_or(usize::MAX);
    let first = move || sorted.get().into_iter().take(limit);
    let rest = move || sorted.get().into_iter().skip(limit);
    view! {
        <Show when=move || !sorted.read().is_empty()>
            <section aria-labelledby="issues">
                <h2 id="issues" class="place">"Meldungen"</h2>
                <ul class="rows issues">
                    <For each=first key=|issue| issue.text.clone() let:issue>
                        <IssueRow issue />
                    </For>
                </ul>
                <Show when=move || { sorted.read().len() > limit }>
                    <details>
                        <summary>
                            {move || {
                                let more = sorted.read().len().saturating_sub(limit) as i64;
                                count(more, "weitere Meldung", "weitere Meldungen")
                            }}
                        </summary>
                        <ul class="rows issues">
                            <For each=rest key=|issue| issue.text.clone() let:issue>
                                <IssueRow issue />
                            </For>
                        </ul>
                    </details>
                </Show>
            </section>
        </Show>
    }
}

#[component]
fn IssueRow(issue: Issue) -> impl IntoView {
    let (class, kind) = match issue.severity {
        Severity::Error => ("issue error", "Fehler"),
        Severity::Warning => ("issue warn", "Warnung"),
        Severity::Info => ("issue", "Hinweis"),
    };
    view! { <li class=class><b>{kind}</b><span>{issue.text}</span></li> }
}
