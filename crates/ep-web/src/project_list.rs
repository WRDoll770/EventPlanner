use ep_core::{Area, Day, Period, Permission, Project};
use leptos::prelude::*;

use crate::{
    browser::today,
    calendar::ExportButton,
    field_history::OpenHint,
    files::{HandedList, LostUploads},
    format,
    hand_over::LocalProjectsHint,
    rights::{RightsHint, may},
    route::Route,
    state::{Dialog, app_state},
    timeline::Timeline,
};

#[component]
pub fn ProjectList() -> impl IntoView {
    let state = app_state();
    document().set_title("Projekte, Event Planner");
    let today = today();
    let query = RwSignal::new(String::new());
    let groups = Memo::new(move |_| {
        state
            .projects
            .with(|projects| Groups::new(projects, &query.read(), today))
    });
    let has_projects = Memo::new(move |_| !state.projects.read().is_empty());
    let (may_read, may_write) = (may(Permission::ReadProjects), may(Permission::EditProjects));
    let has_past = Memo::new(move |_| !groups.read().past.is_empty());

    view! {
        <div class="head">
            <h1>"Projekte"</h1>
            <Show when=move || may_write.get()>
                <button class="button primary" on:click=move |_| {
                    state.dialog.set(Some(Dialog::CreateProject));
                }>"Neues Projekt"</button>
            </Show>
            <Show when=move || has_projects.get()>
                <ExportButton />
            </Show>
        </div>
        <RightsHint area=Area::Projects />
        <LocalProjectsHint />
        <LostUploads />
        <HandedList project=None />
        <Show
            when=move || has_projects.get()
            fallback=move || {
                may_read
                    .get()
                    .then(|| {
                        view! {
                            <div class="empty">
                                <h2>"Noch kein Projekt"</h2>
                                <Show when=move || may_write.get()>
                                    <p>"Leg dein erstes an. Du brauchst nur einen Namen und die Dauer."</p>
                                </Show>
                            </div>
                        }
                    })
            }
        >
            <input
                type="search"
                placeholder="Name oder Location suchen"
                aria-label="Projekte suchen"
                bind:value=query
            />
            <section aria-label="Aktuelle und geplante Projekte">
                {move || {
                    let groups = groups.get();
                    if !groups.current.is_empty() {
                        view! { <Lanes projects=groups.current today /> }.into_any()
                    } else if groups.past.is_empty() {
                        view! { <p class="empty">"Kein Projekt passt zur Suche."</p> }.into_any()
                    } else {
                        view! { <p class="empty">"Kein aktuelles oder geplantes Projekt."</p> }
                            .into_any()
                    }
                }}
            </section>
            <Show when=move || has_past.get()>
                // Bei einer Suche sollen auch alte Treffer gleich sichtbar sein.
                <details open=move || !query.read().trim().is_empty()>
                    <summary>
                        {move || format!("Vergangene Projekte ({})", groups.read().past.len())}
                    </summary>
                    {move || view! { <Lanes projects=groups.get().past today /> }}
                </details>
            </Show>
        </Show>
    }
}

/// Eine Zeile je Projekt mit seiner Dauer auf einer gemeinsamen Zeitleiste.
#[component]
fn Lanes(projects: Vec<Project>, today: Day) -> impl IntoView {
    let timeline = Timeline::around(projects.iter().filter_map(|project| project.period));
    let scale = timeline.map(|timeline| {
        let labels = timeline
            .labels()
            .into_iter()
            .map(|label| {
                view! { <span class="month" style:left=percent(label.left)>{label.text}</span> }
            })
            .collect_view();
        view! {
            <div class="lane-row scale" aria-hidden="true">
                <span></span>
                <div class="lane">{labels}</div>
            </div>
        }
    });
    let marker = timeline.and_then(|timeline| timeline.marker(today));
    let rows = projects
        .into_iter()
        .map(|project| {
            let bar = timeline.zip(project.period).map(|(timeline, period)| {
                let (left, width) = timeline.bar(period);
                view! {
                    <span class="bar" style:left=percent(left) style:width=percent(width)></span>
                }
            });
            view! {
                <li>
                    <a class="lane-row" href=Route::Project(project.id).to_string()>
                        <span class="lane-text">
                            <b>{display_name(&project)}</b>
                            <span>{location_text(&project)}</span>
                            <span>{period_text(project.period, today)}</span>
                            <OpenHint object=Project::object(project.id) />
                        </span>
                        <span class="lane" aria-hidden="true">
                            {marker
                                .map(|left| {
                                    view! { <span class="today" style:left=percent(left)></span> }
                                })}
                            {bar}
                        </span>
                    </a>
                </li>
            }
        })
        .collect_view();
    view! {
        {scale}
        <ul class="lanes">{rows}</ul>
        {marker.map(|_| view! { <p class="hint">"Gestrichelt: heute"</p> })}
    }
}

fn percent(value: f64) -> String {
    format!("{value:.3}%")
}

pub fn display_name(project: &Project) -> String {
    if project.name.is_empty() {
        "Ohne Namen".to_owned()
    } else {
        project.name.clone()
    }
}

pub fn location_text(project: &Project) -> String {
    if project.location.is_empty() {
        "Location noch offen".to_owned()
    } else {
        project.location.clone()
    }
}

pub fn period_text(period: Option<Period>, today: Day) -> String {
    period.map_or("Dauer fehlt".to_owned(), |period| {
        format!(
            "{} · {}",
            format::period(period),
            format::progress(period, today)
        )
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Groups {
    /// Laufende und kommende Projekte, das früheste zuerst. Auch solche ohne
    /// Dauer, damit sie auffallen.
    current: Vec<Project>,
    /// Vergangene Projekte, das jüngste zuerst.
    past: Vec<Project>,
}

impl Groups {
    fn new(projects: &[Project], query: &str, today: Day) -> Self {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let (mut past, current): (Vec<_>, Vec<_>) = projects
            .iter()
            .filter(|project| {
                let text = format!("{} {}", project.name, project.location).to_lowercase();
                words.iter().all(|word| text.contains(word))
            })
            .cloned()
            .partition(|project| project.period.is_some_and(|period| period.last() < today));
        past.reverse();
        Self { current, past }
    }
}

#[cfg(test)]
mod tests {
    use ep_core::Id;

    use super::*;

    fn day(number: i32) -> Day {
        Day::from_days_since_1970(number)
    }

    fn project(id: u128, name: &str, location: &str, days: Option<(i32, i32)>) -> Project {
        Project {
            id: Id::from_u128(id),
            name: name.to_owned(),
            location: location.to_owned(),
            period: days.map(|(first, last)| Period::new(day(first), day(last)).unwrap()),
            note: String::new(),
        }
    }

    fn ids(projects: &[Project]) -> Vec<u128> {
        projects
            .iter()
            .map(|project| project.id.as_u128())
            .collect()
    }

    #[test]
    fn projects_are_past_only_after_their_last_day() {
        let projects = [
            project(1, "A", "", Some((1, 2))),
            project(2, "B", "", Some((3, 9))),
            project(3, "C", "", Some((5, 10))),
            project(4, "D", "", None),
        ];
        let groups = Groups::new(&projects, "", day(10));
        assert_eq!(ids(&groups.current), [3, 4]);
        assert_eq!(ids(&groups.past), [2, 1]);
    }

    #[test]
    fn search_finds_every_word_in_name_or_location() {
        let projects = [
            project(1, "Winterklang Festival", "Stadthalle", None),
            project(2, "Gala", "Grüner Saal", None),
        ];
        let found = |query| ids(&Groups::new(&projects, query, day(0)).current);
        assert_eq!(found("  "), [1, 2]);
        assert_eq!(found("halle winter"), [1]);
        assert_eq!(found("GRÜNER"), [2]);
        assert_eq!(found("gala stadthalle"), Vec::<u128>::new());
    }
}
