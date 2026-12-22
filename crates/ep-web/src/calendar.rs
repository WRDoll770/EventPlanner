//! Projekte als Kalenderdatei herunterladen.

use ep_calendar::{Event, write_calendar};
use ep_core::{History, Id, Project, WallTime};
use leptos::prelude::*;

use crate::{
    browser::download,
    format::count,
    project_list::display_name,
    state::{Data, app_state},
};

const MEDIA_TYPE: &str = "text/calendar;charset=utf-8";
/// Längste Fassung des Projektnamens im Dateinamen, in Zeichen.
const MAX_FILE_NAME: usize = 80;

/// Lädt ein Projekt oder, ohne `project`, alle Projekte herunter.
///
/// Alles Nötige liegt schon im Browser, darum geht das auch ohne Netz.
#[component]
pub fn ExportButton(#[prop(optional)] project: Option<Id>) -> impl IntoView {
    let state = app_state();
    let export = move |_| {
        // Erst beim Klick lesen, damit auch Änderungen aus anderen Tabs drin sind.
        let export = state.data.with_untracked(|data| match data {
            Data::Ready(snapshot) => Some(Export::new(&snapshot.current, project)),
            _ => None,
        });
        let Some(export) = export else { return };
        state.alert.set(export.problem());
        if export.events.is_empty() {
            return;
        }
        let file = write_calendar(&export.events);
        match download(&export.file_name, MEDIA_TYPE, &file) {
            Ok(()) => {
                let projects = count(export.events.len() as i64, "Projekt", "Projekten");
                state.notify(format!(
                    "Kalender mit {projects} erstellt. Öffne die Datei mit deiner Kalender-App."
                ));
            }
            Err(_) => state.alert.set(Some(
                "Dein Browser konnte die Kalenderdatei nicht erstellen.".to_owned(),
            )),
        }
    };
    view! {
        <button type="button" class="button" on:click=export>"Kalender exportieren"</button>
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Export {
    file_name: String,
    events: Vec<Event>,
    /// Namen der Projekte, aus denen kein Termin wird.
    left_out: Vec<String>,
}

impl Export {
    fn new(history: &History, only: Option<Id>) -> Self {
        let projects = match only {
            Some(id) => Project::find(history, id).into_iter().collect(),
            None => Project::all(history),
        };
        let file_name = match projects.as_slice() {
            [project] if only.is_some() => file_name(&project.name),
            _ => "Projekte.ics".to_owned(),
        };
        let mut events = Vec::new();
        let mut left_out = Vec::new();
        for project in &projects {
            match event(history, project) {
                Some(event) => events.push(event),
                None => left_out.push(display_name(project)),
            }
        }
        Self {
            file_name,
            events,
            left_out,
        }
    }

    /// Was die Person wissen muss, damit ihr kein Projekt unbemerkt fehlt.
    fn problem(&self) -> Option<String> {
        if self.left_out.is_empty() {
            return None;
        }
        let names = self.left_out.join("“, „");
        Some(format!(
            "Nicht im Kalender: „{names}“. Prüfe dort die Dauer, ohne sie gibt es keinen Termin."
        ))
    }
}

fn event(history: &History, project: &Project) -> Option<Event> {
    let period = project.period?;
    Event::new(&ep_calendar::Project {
        id: project.id,
        name: &project.name,
        location: &project.location,
        note: &project.note,
        first_day: period.first().days_since_1970(),
        last_day: period.last().days_since_1970(),
        last_changed: last_changed(history, project.id)?,
    })
    .ok()
}

/// Die neueste Änderung eines Objekts ist immer auch die neueste ihres Feldes.
fn last_changed(history: &History, project: Id) -> Option<WallTime> {
    let state = history.object_state(Project::object(project))?;
    let changes = state.fields.values().map(|field| field.current.timestamp);
    changes.max().map(|latest| latest.time())
}

/// Der Name steht in jedem Betriebssystem für eine gültige Datei: ohne
/// Sonderzeichen, und durch den Anfang nie leer oder reserviert wie „CON“.
fn file_name(project: &str) -> String {
    let allowed: String = project
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                ' '
            }
        })
        .take(MAX_FILE_NAME)
        .collect();
    let words: Vec<&str> = std::iter::once("Projekt")
        .chain(allowed.split_whitespace())
        .collect();
    format!("{}.ics", words.join(" "))
}

#[cfg(test)]
mod tests {
    use ep_core::{Action, Change, ChangeContent, Date, ProjectDraft, Timestamp};

    use super::*;

    const DEVICE: Id = Id::from_u128(0xd);

    fn add(history: &mut History, project: Id, millis: u64, actions: Vec<Action>) {
        for action in actions {
            let number = history.iter().count() as u128 + 1;
            let time = WallTime::from_unix_millis(millis);
            history.insert(Change {
                content: ChangeContent {
                    timestamp: Timestamp::from_parts(time, number as u32, DEVICE),
                    id: Id::from_u128(number),
                    author: Id::from_u128(0xa),
                    object: Project::object(project),
                    action,
                    seen: Default::default(),
                    seen_decisions: Default::default(),
                },
                signature: None,
            });
        }
    }

    fn draft(name: &str, last: &str) -> ProjectDraft {
        let day = |text| Date::from_iso(text).unwrap().to_day();
        ProjectDraft {
            name: name.to_owned(),
            first: day("2027-01-14"),
            last: day(last),
            ..ProjectDraft::default()
        }
    }

    fn create(history: &mut History, id: u128, name: &str, last: &str) -> Id {
        let id = Id::from_u128(id);
        add(history, id, 0, draft(name, last).check().unwrap().create());
        id
    }

    fn text(export: &Export) -> String {
        write_calendar(&export.events)
    }

    #[test]
    fn exports_all_or_one_but_never_deleted_projects() {
        let mut history = History::default();
        let gala = create(&mut history, 1, "Gala", "2027-01-18");
        create(&mut history, 2, "Messe", "2027-01-18");
        let gone = create(&mut history, 3, "Abgesagt", "2027-01-18");
        add(&mut history, gone, 1, vec![Action::Delete]);

        let all = Export::new(&history, None);
        assert_eq!((all.events.len(), all.problem()), (2, None));
        assert_eq!(all.file_name, "Projekte.ics");
        assert!(!text(&all).contains("Abgesagt"));

        let one = Export::new(&history, Some(gala));
        assert_eq!((one.events.len(), one.problem()), (1, None));
        assert_eq!(one.file_name, "Projekt Gala.ics");
        assert!(text(&one).contains("SUMMARY:Gala"));

        assert!(Export::new(&history, Some(gone)).events.is_empty());
    }

    #[test]
    fn names_projects_that_cannot_become_events() {
        let mut history = History::default();
        create(&mut history, 1, "Gala", "2027-01-18");
        // Der Tag nach dem Ende läge im Jahr 10000.
        create(&mut history, 2, "Ewig", "9999-12-31");
        let undated = Id::from_u128(3);
        let mut actions = draft("Offen", "2027-01-18").check().unwrap().create();
        actions.truncate(1);
        add(&mut history, undated, 0, actions);

        let export = Export::new(&history, None);
        assert_eq!(export.events.len(), 1);
        assert_eq!(export.left_out, ["Ewig", "Offen"]);
        assert!(export.problem().unwrap().contains("„Ewig“, „Offen“"));
    }

    #[test]
    fn event_carries_the_time_of_the_latest_change() {
        let mut history = History::default();
        let id = create(&mut history, 1, "Gala", "2027-01-18");
        let before = Project::find(&history, id).unwrap();
        let details = draft("Gala Nord", "2027-01-18").check().unwrap();
        let update = details.update(&before, Some(&before)).unwrap();
        add(&mut history, id, 1_800_000_000_000, update);
        let text = text(&Export::new(&history, Some(id)));
        assert!(text.contains("LAST-MODIFIED:20270115T080000Z"), "{text}");
    }

    #[test]
    fn file_names_are_valid_everywhere() {
        for (project, expected) in [
            ("Grüne Woche", "Projekt Grüne Woche.ics"),
            ("a/b\\c: \"d\"?", "Projekt a b c d.ics"),
            ("../", "Projekt.ics"),
            ("", "Projekt.ics"),
        ] {
            assert_eq!(file_name(project), expected);
        }
        let long = file_name(&"ä".repeat(200));
        assert_eq!(long.chars().count(), "Projekt .ics".len() + MAX_FILE_NAME);
    }
}
