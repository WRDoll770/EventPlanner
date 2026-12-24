//! Was vor der Veranstaltung noch zu tun ist, auf der Seite des Projekts.

use std::collections::BTreeSet;

use ep_core::{
    Id, Inventory, ListedPoint, ObjectRef, OpenPoint, Planner, Project, ProjectChecklist, Task,
    set_confirmed,
};
use ep_planner::checklist_points;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    form::focus,
    format::{self, count},
    power::{Safety, plan_of},
    route::Route,
    state::{Data, Dialog, app_state, on},
    stock_list::project_names,
    task_dialog::NewTask,
    unit_list::unit_name,
};

const HEADING: &str = "checklist-heading";

/// So viele Punkte stehen je Planer offen da, der Rest zum Aufklappen. Sonst
/// verdrängen hundert Adresskonflikte alles andere.
const VISIBLE_PER_PLANNER: usize = 5;

#[component]
pub fn ProjectChecklistView(project: Id) -> impl IntoView {
    let state = app_state();
    let plan = plan_of(state, project);
    // Ändert sich nur anderes im Projekt, muss niemand neu rechnen.
    let planner_points = Memo::new(move |_| checklist_points(&plan.read()));
    let has_power_plan = Memo::new(move |_| {
        let plan = plan.read();
        !plan.feeds.is_empty() || !plan.fixtures.is_empty()
    });
    let checklist = Memo::new(move |_| {
        state.data.with(|data| {
            let Data::Ready(snapshot) = data else {
                return ProjectChecklist::default();
            };
            snapshot
                .view(|view| {
                    let points = planner_points.read();
                    ProjectChecklist::read(&view, &state.inventory.read(), &points, project)
                })
                .unwrap_or_default()
        })
    });
    // Zeilen enthalten nur ihren Text. Ändert er sich nicht, bleibt die Zeile
    // stehen und mit ihr der Tastaturfokus.
    let rows = move |points: fn(&ProjectChecklist) -> &Vec<ListedPoint>| {
        Memo::new(move |_| {
            let (inventory, projects) = (state.inventory.read(), state.projects.read());
            let checklist = checklist.read();
            points(&checklist)
                .iter()
                .map(|listed| PointRow::new(listed, project, &checklist, &inventory, &projects))
                .collect::<Vec<_>>()
        })
    };
    let open = rows(|checklist| &checklist.open);
    let split = Memo::new(move |_| split_rows(open.get()));
    let has_more = Memo::new(move |_| !split.read().1.is_empty());
    let confirmed = rows(|checklist| &checklist.confirmed);
    let has_confirmed = Memo::new(move |_| !confirmed.read().is_empty());
    let task_ids = Memo::new(move |_| {
        let checklist = checklist.read();
        checklist
            .tasks
            .iter()
            .map(|task| task.id)
            .collect::<Vec<_>>()
    });
    let summary = move || match checklist.read().open_count() {
        0 => "Alles erledigt".to_owned(),
        open => format!("{open} offen"),
    };

    view! {
        <section class="checklist" aria-labelledby=HEADING>
            <div class="head">
                // Hierher springt der Fokus, wenn die Zeile mit ihm verschwindet.
                <h2 id=HEADING tabindex="-1">"Checkliste"</h2>
                <p class="soft" role="status">{summary}</p>
            </div>
            // Auch wenn nichts offen ist, denn das heißt nicht, dass der Plan sicher ist.
            <Show when=move || has_power_plan.get()>
                <Safety />
            </Show>
            <Show when=move || !open.read().is_empty()>
                <ul class="rows">
                    <For each=move || split.get().0 key=PointRow::clone let(row)>
                        <PointItem project row is_confirmed=false />
                    </For>
                </ul>
            </Show>
            <Show when=move || has_more.get()>
                <details>
                    <summary>
                        {move || {
                            let more = i64::try_from(split.read().1.len()).unwrap_or(i64::MAX);
                            count(
                                more,
                                "weitere Meldung der Planer",
                                "weitere Meldungen der Planer",
                            )
                        }}
                    </summary>
                    <ul class="rows">
                        <For each=move || split.get().1 key=PointRow::clone let(row)>
                            <PointItem project row is_confirmed=false />
                        </For>
                    </ul>
                </details>
            </Show>
            <Show when=move || has_confirmed.get()>
                <details>
                    <summary>{move || format!("Bestätigt ({})", confirmed.read().len())}</summary>
                    <ul class="rows">
                        <For each=move || confirmed.get() key=PointRow::clone let(row)>
                            <PointItem project row is_confirmed=true />
                        </For>
                    </ul>
                </details>
            </Show>
            <h3>"Eigene Aufgaben"</h3>
            <Show when=move || !task_ids.read().is_empty()>
                <ul class="rows">
                    <For each=move || task_ids.get() key=|id| *id let(id)>
                        <TaskItem project id checklist />
                    </For>
                </ul>
            </Show>
            <NewTask project />
        </section>
    }
}

/// Wo sich ein Punkt beheben lässt.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Fix {
    /// Im Fenster mit den Angaben des Projekts.
    EditProject,
    Page(Route, &'static str),
}

/// Ein offener Punkt als Text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PointRow {
    title: String,
    detail: String,
    fix: Option<Fix>,
    confirmation: Option<Id>,
    /// Nur bei Punkten der Planer: wer meldet und welche Dinge betroffen sind.
    /// Gleich benannte Geräte ergeben sonst zwei gleiche Zeilen.
    planner: Option<(Planner, BTreeSet<String>)>,
}

/// Trennt ab, was über [`VISIBLE_PER_PLANNER`] hinausgeht.
fn split_rows(rows: Vec<PointRow>) -> (Vec<PointRow>, Vec<PointRow>) {
    let (mut power, mut dmx) = (0, 0);
    rows.into_iter().partition(|row| {
        let shown = match &row.planner {
            None => return true,
            Some((Planner::Power, _)) => &mut power,
            Some((Planner::Dmx, _)) => &mut dmx,
        };
        *shown += 1;
        *shown <= VISIBLE_PER_PLANNER
    })
}

impl PointRow {
    fn new(
        listed: &ListedPoint,
        project: Id,
        checklist: &ProjectChecklist,
        inventory: &Inventory,
        projects: &[Project],
    ) -> Self {
        let material_title = |id: Id| {
            inventory.item(id).map_or_else(
                || "Gelöschtes Material".to_owned(),
                |item| item.title.clone(),
            )
        };
        let packing_list = Some(Fix::Page(Route::PackingList(project), "Zur Packliste"));
        let stock = |id| Some(Fix::Page(Route::StockItem(id), "Zum Material"));

        let (title, detail, fix) = match &listed.point {
            OpenPoint::UndecidedConflict {
                object,
                still_loading,
                ..
            } => {
                let (name, fix) = conflict_place(*object, checklist, inventory, &material_title);
                (
                    format!("Widersprüchliche Änderungen: {name}"),
                    if *still_loading {
                        "Es fehlen noch Änderungen von anderen Geräten. Vielleicht löst es sich \
                         von selbst."
                    } else {
                        "Mehrere Personen haben gleichzeitig etwas anderes eingetragen."
                    }
                    .to_owned(),
                    fix,
                )
            }
            OpenPoint::PeriodMissing => (
                "Dauer fehlt".to_owned(),
                "Ohne sie lassen sich Material und Prüftermine nicht prüfen.".to_owned(),
                Some(Fix::EditProject),
            ),
            OpenPoint::LocationMissing => (
                "Location fehlt".to_owned(),
                String::new(),
                Some(Fix::EditProject),
            ),
            OpenPoint::MaterialUnknown { .. } => (
                "Gelöschtes Material auf der Packliste".to_owned(),
                "Nimm es herunter oder plane etwas anderes ein.".to_owned(),
                packing_list,
            ),
            OpenPoint::Overbooked {
                material,
                overbookings,
            } => {
                let missing = overbookings.iter().map(|one| one.missing()).max();
                let others = overbookings
                    .iter()
                    .flat_map(|one| one.demand.keys().copied())
                    .filter(|other| *other != project)
                    .collect();
                let names = project_names(projects, inventory, &others);
                (
                    format!("{} ist überbucht", material_title(*material)),
                    if names.is_empty() {
                        format!("{} zu wenig im Lager", missing.unwrap_or_default())
                    } else {
                        let missing = missing.unwrap_or_default();
                        format!("{missing} zu wenig, auch gebraucht für {names}")
                    },
                    packing_list,
                )
            }
            OpenPoint::AvailabilityUncertain {
                material,
                projects_without_period,
            } => {
                let names = project_names(projects, inventory, projects_without_period);
                (
                    format!("{} ist vielleicht überbucht", material_title(*material)),
                    format!("Auch gebraucht für {names}, dort fehlt die Dauer."),
                    stock(*material),
                )
            }
            OpenPoint::InspectionExpires {
                material,
                unit,
                due,
                project_end,
            } => {
                let name = inventory.units.iter().find(|one| one.id == *unit);
                let name = name.map(unit_name);
                (
                    format!(
                        "Prüfung läuft ab: {}, {}",
                        material_title(*material),
                        name.unwrap_or_default()
                    ),
                    format!(
                        "Fällig am {}, das Projekt endet am {}.",
                        format::day(*due),
                        format::day(*project_end)
                    ),
                    stock(*material),
                )
            }
            OpenPoint::PackingIncomplete { unpacked } => (
                "Packliste ist nicht fertig gepackt".to_owned(),
                format!("Noch {} offen", entries(unpacked.len())),
                packing_list,
            ),
            OpenPoint::Planner(point) => (
                point.message.clone(),
                if point.confirmable {
                    String::new()
                } else {
                    "Lässt sich nicht bestätigen, nur beheben.".to_owned()
                },
                Some(match point.planner {
                    Planner::Power => Fix::Page(Route::Power(project), "Zum Stromplaner"),
                    Planner::Dmx => Fix::Page(Route::Dmx(project), "Zum DMX-Planer"),
                }),
            ),
            // Kommt hier nicht vor, Aufgaben stehen in ihrer eigenen Liste.
            OpenPoint::Task { title, .. } => (title.clone(), String::new(), None),
        };
        Self {
            title,
            detail,
            fix,
            confirmation: listed.confirmation,
            planner: match &listed.point {
                OpenPoint::Planner(point) => Some((point.planner, point.affected.clone())),
                _ => None,
            },
        }
    }
}

fn entries(number: usize) -> String {
    count(
        i64::try_from(number).unwrap_or(i64::MAX),
        "Eintrag",
        "Einträge",
    )
}

/// Wie ein Objekt des Projekts heißt und wo es steht.
fn conflict_place(
    object: ObjectRef,
    checklist: &ProjectChecklist,
    inventory: &Inventory,
    material_title: &impl Fn(Id) -> String,
) -> (String, Option<Fix>) {
    if object == Project::object(object.project) {
        return ("Angaben zum Projekt".to_owned(), Some(Fix::EditProject));
    }
    if let Some(task) = checklist.tasks.iter().find(|task| task.id == object.object) {
        return (format!("Aufgabe „{}“", task.title), None);
    }
    let mut entries = inventory.of_project(object.project);
    match entries.find(|entry| entry.object == object) {
        Some(entry) => (
            format!("{} auf der Packliste", material_title(entry.material)),
            Some(Fix::Page(
                Route::PackingList(object.project),
                "Zur Packliste",
            )),
        ),
        None => ("Gelöschter Eintrag".to_owned(), None),
    }
}

#[component]
fn PointItem(project: Id, row: PointRow, is_confirmed: bool) -> impl IntoView {
    let state = app_state();
    let saving = RwSignal::new(false);
    let title = row.title.clone();
    let fix = row.fix.map(|fix| match fix {
        Fix::EditProject => view! {
            <button class="button" aria-label=format!("Eintragen: {title}") on:click=move |_| {
                let projects = state.projects.read_untracked();
                let shown = projects.iter().find(|one| one.id == project).cloned();
                state.dialog.set(shown.map(Dialog::EditProject));
            }>"Eintragen"</button>
        }
        .into_any(),
        Fix::Page(route, text) => view! {
            <a class="button" href=route.to_string() aria-label=format!("{text}: {title}")>{text}</a>
        }
        .into_any(),
    });
    let confirm = row.confirmation.map(|confirmation| {
        let text = if is_confirmed { "Wieder öffnen" } else { "Passt so" };
        let on_click = move |_| {
            if saving.get_untracked() {
                return;
            }
            saving.set(true);
            spawn_local(async move {
                let result = state
                    .write(|history| {
                        if Project::find(history, project).is_none() {
                            return Err("Das Projekt wurde inzwischen gelöscht.");
                        }
                        Ok(set_confirmed(history, project, confirmation, !is_confirmed))
                    })
                    .await;
                // Nach dem Speichern gibt es die Zeile und ihre Signale nicht mehr.
                let _ = saving.try_set(false);
                match result {
                    Ok(Ok(())) => focus(HEADING),
                    Ok(Err(text)) => state.alert.set(Some(format!("Nicht gespeichert. {text}"))),
                    Err(error) => state.alert.set(Some(format!("Nicht gespeichert. {error}"))),
                }
            });
        };
        view! {
            <button class="button" aria-label=format!("{text}: {title}") disabled=saving on:click=on_click>
                {text}
            </button>
        }
    });
    view! {
        <li class="row point">
            <span class="row-text"><b>{row.title.clone()}</b><span>{row.detail}</span></span>
            <span class="point-actions">{fix}{confirm}</span>
        </li>
    }
}

#[component]
fn TaskItem(project: Id, id: Id, checklist: Memo<ProjectChecklist>) -> impl IntoView {
    let state = app_state();
    let task = Memo::new(move |_| {
        let checklist = checklist.read();
        checklist.tasks.iter().find(|task| task.id == id).cloned()
    });
    let title = move || task.get().map(|task| task.title).unwrap_or_default();
    let is_done = move || task.read().as_ref().is_some_and(|task| task.done);
    let on_change = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        let wanted = input.checked();
        spawn_local(async move {
            let result = state
                .write(|history| {
                    let now = Task::find(history, project, id)
                        .ok_or("Die Aufgabe wurde inzwischen gelöscht.")?;
                    Ok::<_, &str>(on(Task::object(project, id), now.set_done(wanted)))
                })
                .await;
            let problem = match result {
                Ok(Ok(())) => return,
                Ok(Err(text)) => text.to_owned(),
                Err(error) => error.to_string(),
            };
            // Der Haken zeigt wieder, was wirklich gespeichert ist.
            input.set_checked(!wanted);
            state
                .alert
                .set(Some(format!("Haken nicht gespeichert. {problem}")));
        });
    };
    view! {
        <li class="row" class:done=is_done>
            <label class="check">
                <input type="checkbox" prop:checked=is_done on:change=on_change />
                <span class="row-text"><b>{title}</b></span>
            </label>
            <button
                class="button"
                aria-label=move || format!("Aufgabe bearbeiten: {}", title())
                on:click=move |_| {
                    let shown = task.get_untracked();
                    state.dialog.set(shown.map(|task| Dialog::EditTask(project, task)));
                }
            >
                "Bearbeiten"
            </button>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_planner_points_are_folded_away() {
        let row = |planner: Option<Planner>, number: usize| PointRow {
            title: number.to_string(),
            detail: String::new(),
            fix: None,
            confirmation: None,
            planner: planner.map(|planner| (planner, BTreeSet::new())),
        };
        let other = (0..9).map(|number| row(None, number));
        let power = (0..5).map(|number| row(Some(Planner::Power), number));
        let dmx = (0..7).map(|number| row(Some(Planner::Dmx), number));
        let (shown, more) = split_rows(other.chain(power).chain(dmx).collect());
        assert_eq!(shown.len(), 9 + 5 + 5);
        assert_eq!(more, [5, 6].map(|number| row(Some(Planner::Dmx), number)));
    }
}
