//! Eigene Aufgaben und Bestätigungen im Verlauf und die Checkliste daraus.

use std::{collections::BTreeSet, error::Error, fmt};

use super::{OpenPoint, PackingItem, PlannerPoint, ProjectFacts, Task};
use crate::{
    Action, ConflictView, Field, History, Id, Inventory, ObjectRef, ObjectState, Project,
    UpdateError, Value,
};

// Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
// Am Titel erkennt man, dass ein Objekt eine Aufgabe ist.
const TITLE: &str = "task.title";
const DONE: &str = "task.done";
const CONFIRMED: &str = "checklist.confirmed";

/// Eine Angabe an einer eigenen Aufgabe oder an einem bestätigten Punkt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChecklistField {
    TaskTitle,
    TaskDone,
    /// „Passt so“ an einem Punkt der Checkliste.
    Confirmed,
}

impl ChecklistField {
    pub const ALL: [Self; 3] = [Self::TaskTitle, Self::TaskDone, Self::Confirmed];

    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::TaskTitle => TITLE,
            Self::TaskDone => DONE,
            Self::Confirmed => CONFIRMED,
        })
    }
}

impl Task {
    pub const fn object(project: Id, id: Id) -> ObjectRef {
        ObjectRef {
            project,
            object: id,
        }
    }

    /// `None`, wenn es die Aufgabe nicht oder nicht mehr gibt.
    pub fn find(history: &History, project: Id, id: Id) -> Option<Self> {
        let state = history.object_state(Self::object(project, id))?;
        Self::from_state(id, &state)
    }

    /// Alle Aufgaben eines Projekts, auch erledigte, sortiert nach Titel.
    pub fn all(history: &History, project: Id) -> Vec<Self> {
        let mut tasks: Vec<Self> = project_objects(history, project)
            .filter_map(|object| Self::find(history, project, object.object))
            .collect();
        tasks.sort_by_cached_key(|task| (task.title.to_lowercase(), task.id));
        tasks
    }

    pub fn set_done(&self, done: bool) -> Vec<Action> {
        if done == self.done {
            return Vec::new();
        }
        vec![set(DONE, Value::Bool(done))]
    }

    fn from_state(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        if state.is_deleted() {
            return None;
        }
        Self::read(id, state)
    }

    /// Auch wenn die Aufgabe gelöscht ist. `None`, wenn es keine Aufgabe ist.
    pub(crate) fn read(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        let Some(Value::Text(title)) = value(state, TITLE) else {
            return None;
        };
        Some(Self {
            id,
            title: title.clone(),
            done: value(state, DONE) == Some(&Value::Bool(true)),
        })
    }
}

/// Geprüfter Titel einer Aufgabe: nicht leer und ohne Leerraum am Rand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskTitle(String);

impl TaskTitle {
    /// Höchstlänge in Zeichen.
    pub const MAX: usize = 200;

    pub fn new(text: &str) -> Result<Self, TaskError> {
        let text = text.trim();
        if text.is_empty() {
            Err(TaskError::TitleMissing)
        } else if text.chars().count() > Self::MAX {
            Err(TaskError::TooLong)
        } else {
            Ok(Self(text.to_owned()))
        }
    }

    /// Aktionen, die eine neue Aufgabe anlegen.
    pub fn create(&self) -> Vec<Action> {
        vec![self.set()]
    }

    /// Aktionen, die eine Aufgabe umbenennen. Regeln wie bei
    /// [`crate::ProjectDetails::update`].
    pub fn rename(
        &self,
        before: &Task,
        now: Option<&Task>,
    ) -> Result<Vec<Action>, UpdateError<()>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        if self.0 == before.title || self.0 == now.title {
            Ok(Vec::new())
        } else if now.title == before.title {
            Ok(vec![self.set()])
        } else {
            Err(UpdateError::ChangedMeanwhile(vec![()]))
        }
    }

    fn set(&self) -> Action {
        set(TITLE, Value::Text(self.0.clone()))
    }
}

/// Was am Titel einer Aufgabe nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskError {
    TitleMissing,
    TooLong,
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TitleMissing => f.write_str("Bitte schreib auf, was zu tun ist."),
            Self::TooLong => write!(
                f,
                "Das ist zu lang. Erlaubt sind {} Zeichen.",
                TaskTitle::MAX
            ),
        }
    }
}

impl Error for TaskError {}

/// Ein offener Punkt mit der Kennung, unter der „Passt so“ gespeichert wird.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedPoint {
    pub point: OpenPoint,
    /// `None`, wenn sich der Punkt nicht bestätigen lässt.
    pub confirmation: Option<Id>,
}

/// Die Checkliste eines Projekts, gelesen aus dem Verlauf.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectChecklist {
    /// Alle eigenen Aufgaben, auch erledigte. In `open` stehen sie nicht noch
    /// einmal.
    pub tasks: Vec<Task>,
    pub open: Vec<ListedPoint>,
    pub confirmed: Vec<ListedPoint>,
}

impl ProjectChecklist {
    /// `inventory` und `planner_points` müssen aus demselben Verlauf stammen wie
    /// `view`, `inventory` darf dazu Verborgenes kennen. `None`, wenn das Projekt unbekannt oder gelöscht ist.
    pub fn read(
        view: &ConflictView<'_>,
        inventory: &Inventory,
        planner_points: &[PlannerPoint],
        project: Id,
    ) -> Option<Self> {
        let history = view.history();
        let details = Project::find(history, project)?;
        let tasks = Task::all(history, project);
        let objects = project_objects(history, project)
            .filter_map(|object| Some((object, view.object(object)?)))
            .collect();
        let confirmed: BTreeSet<Id> = project_objects(history, project)
            .filter(|object| is_confirmed(history, *object))
            .map(|object| object.object)
            .collect();
        let materials: Vec<_> = inventory
            .items
            .iter()
            .filter_map(|item| inventory.material(item.id))
            .collect();
        let bookings: Vec<_> = inventory.all_bookings().collect();
        let packing_list: Vec<_> = inventory
            .of_project(project)
            .map(|entry| PackingItem {
                id: entry.object.object,
                quantity: entry.quantity,
                packed: entry.packed,
            })
            .collect();

        let facts = ProjectFacts {
            project,
            location: Some(&details.location),
            periods: inventory.periods(),
            materials: &materials,
            bookings: &bookings,
            packing_list: &packing_list,
            objects: &objects,
            tasks: &[],
            planner_points,
            confirmed: &confirmed,
        };
        let listed = |points: Vec<OpenPoint>| {
            points
                .into_iter()
                .map(|point| ListedPoint {
                    confirmation: facts.confirmation(&point),
                    point,
                })
                .collect()
        };
        let checklist = facts.checklist();
        Some(Self {
            open: listed(checklist.open),
            confirmed: listed(checklist.confirmed),
            tasks,
        })
    }

    /// Was noch zu tun ist, Aufgaben eingeschlossen.
    pub fn open_count(&self) -> usize {
        self.open.len() + self.tasks.iter().filter(|task| !task.done).count()
    }
}

/// Speichert „Passt so“ für eine Kennung aus [`ListedPoint::confirmation`] oder
/// nimmt es zurück.
///
/// Zurücknehmen löscht das Objekt nicht, denn gelöschte Objekte bleiben
/// gelöscht. Derselbe Punkt ließe sich dann nie wieder bestätigen.
pub fn set_confirmed(
    history: &History,
    project: Id,
    confirmation: Id,
    confirmed: bool,
) -> Vec<(ObjectRef, Action)> {
    let object = ObjectRef {
        project,
        object: confirmation,
    };
    if is_confirmed(history, object) == confirmed {
        return Vec::new();
    }
    vec![(object, set(CONFIRMED, Value::Bool(confirmed)))]
}

fn is_confirmed(history: &History, object: ObjectRef) -> bool {
    history.object_state(object).is_some_and(|state| {
        !state.is_deleted() && value(&state, CONFIRMED) == Some(&Value::Bool(true))
    })
}

fn project_objects(history: &History, project: Id) -> impl Iterator<Item = ObjectRef> {
    history
        .objects()
        .filter(move |object| object.project == project)
}

fn value<'a>(state: &ObjectState<'a>, name: &str) -> Option<&'a Value> {
    match &state.fields.get(&Field::new(name))?.current.action {
        Action::Set { value, .. } => Some(value),
        Action::Delete | Action::Restore => None,
    }
}

fn set(name: &str, value: Value) -> Action {
    Action::Set {
        field: Field::new(name),
        value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Change, Date, Decisions, HiddenBooking, PackingEntry, ProjectDraft, StockDraft, StockItem,
        UnitDraft, WallTime,
    };

    const PROJECT: Id = Id::from_u128(1);
    const OTHER: Id = Id::from_u128(2);
    const LAMP: Id = Id::from_u128(10);
    const TASK: Id = Id::from_u128(20);
    const ME: Id = Id::from_u128(100);
    const SOMEONE: Id = Id::from_u128(101);

    #[derive(Default)]
    struct Fixture {
        history: History,
        next_id: u128,
    }

    impl Fixture {
        /// Projekt mit Location, daneben 10 Lampen.
        fn new() -> Self {
            let mut fixture = Self::default();
            fixture.project(PROJECT, "Halle 1");
            let lamp = StockDraft {
                title: "Lampe".to_owned(),
                quantity: Some(10),
                ..StockDraft::default()
            };
            fixture.on(StockItem::object(LAMP), lamp.check().unwrap().create());
            fixture
        }

        fn new_id(&mut self) -> Id {
            self.next_id += 1;
            Id::from_u128(1_000 + self.next_id)
        }

        fn write(&mut self, changes: Vec<(ObjectRef, Action)>) {
            for (object, action) in changes {
                let content = self.change(ME, object, action);
                self.insert(content);
            }
        }

        fn change(
            &mut self,
            author: Id,
            object: ObjectRef,
            action: Action,
        ) -> crate::ChangeContent {
            let id = self.new_id();
            let now = WallTime::from_unix_millis(1);
            self.history
                .next_change(id, now, author, author, object, action)
                .unwrap()
        }

        fn insert(&mut self, content: crate::ChangeContent) {
            self.history.insert(Change {
                content,
                signature: None,
            });
        }

        fn on(&mut self, object: ObjectRef, actions: Vec<Action>) {
            self.write(actions.into_iter().map(|action| (object, action)).collect());
        }

        fn project(&mut self, id: Id, location: &str) {
            let day = |text| Date::from_iso(text).unwrap().to_day();
            let draft = ProjectDraft {
                name: "Gala".to_owned(),
                location: location.to_owned(),
                first: day("2027-01-14"),
                last: day("2027-01-18"),
                ..ProjectDraft::default()
            };
            self.on(Project::object(id), draft.check().unwrap().create());
        }

        fn plan(&mut self, project: Id, quantity: u32) -> PackingEntry {
            let id = self.new_id();
            let changes = PackingEntry::plan(&self.history, project, LAMP, quantity, id);
            let object = changes[0].0;
            self.write(changes);
            PackingEntry::find(&self.history, object).unwrap()
        }

        fn confirm(&mut self, confirmation: Id, confirmed: bool) {
            let changes = set_confirmed(&self.history, PROJECT, confirmation, confirmed);
            self.write(changes);
        }

        fn checklist(&self) -> ProjectChecklist {
            let decisions = Decisions::default();
            let view = ConflictView::new(&self.history, &decisions, &|_| true);
            let inventory = Inventory::from_history(&self.history);
            ProjectChecklist::read(&view, &inventory, &[], PROJECT).unwrap()
        }

        fn overbooking(&self) -> Option<ListedPoint> {
            let is_overbooked =
                |one: &ListedPoint| matches!(one.point, OpenPoint::Overbooked { .. });
            self.checklist().open.into_iter().find(is_overbooked)
        }
    }

    #[test]
    fn missing_location_is_open_until_it_is_entered() {
        let mut fixture = Fixture::default();
        fixture.project(PROJECT, "");
        let checklist = fixture.checklist();
        assert_eq!(checklist.open.len(), 1);
        assert_eq!(checklist.open[0].point, OpenPoint::LocationMissing);
        assert_eq!(checklist.open_count(), 1);

        fixture.project(PROJECT, "Halle 1");
        assert_eq!(fixture.checklist(), ProjectChecklist::default());
    }

    #[test]
    fn confirmation_holds_only_for_its_cause_and_can_be_repeated() {
        let mut fixture = Fixture::new();
        let entry = fixture.plan(PROJECT, 12);
        let confirmation = fixture.overbooking().unwrap().confirmation.unwrap();

        // Bestätigen, zurücknehmen und noch einmal bestätigen.
        for confirmed in [true, false, true] {
            fixture.confirm(confirmation, confirmed);
            assert_eq!(fixture.overbooking().is_none(), confirmed);
            assert_eq!(fixture.checklist().confirmed.len(), usize::from(confirmed));
            assert_eq!(
                set_confirmed(&fixture.history, PROJECT, confirmation, confirmed),
                []
            );
        }

        fixture.on(entry.object, entry.set_quantity(13));
        assert_ne!(
            fixture.overbooking().unwrap().confirmation,
            Some(confirmation)
        );
        assert_eq!(fixture.checklist().confirmed, []);
        // Mit der alten Menge gilt die alte Bestätigung wieder.
        let entry = PackingEntry::find(&fixture.history, entry.object).unwrap();
        fixture.on(entry.object, entry.set_quantity(12));
        assert_eq!(fixture.overbooking(), None);
    }

    #[test]
    fn hidden_projects_cause_the_same_points_and_can_be_confirmed() {
        let mut fixture = Fixture::new();
        fixture.plan(PROJECT, 4);
        let need = |period, quantity| HiddenBooking {
            material: LAMP,
            period,
            quantity,
        };
        let period = Inventory::from_history(&fixture.history).periods()[&PROJECT];
        let read = |fixture: &Fixture, bookings: &[HiddenBooking]| {
            let decisions = Decisions::default();
            let view = ConflictView::new(&fixture.history, &decisions, &|_| true);
            let inventory = Inventory::from_history(&fixture.history).with_hidden(bookings);
            let mut checklist = ProjectChecklist::read(&view, &inventory, &[], PROJECT).unwrap();
            checklist
                .open
                .retain(|one| !matches!(one.point, OpenPoint::PackingIncomplete { .. }));
            (checklist.open, checklist.confirmed.len())
        };
        assert_eq!(read(&fixture, &[need(Some(period), 6)]), (vec![], 0));
        let (open, _) = read(&fixture, &[need(None, 8)]);
        assert!(matches!(
            open[0].point,
            OpenPoint::AvailabilityUncertain { .. }
        ));

        let bookings = [need(Some(period), 8)];
        let (open, _) = read(&fixture, &bookings);
        let OpenPoint::Overbooked { overbookings, .. } = &open[0].point else {
            panic!("{open:?}");
        };
        assert_eq!(overbookings[0].missing(), 2);
        fixture.confirm(open[0].confirmation.unwrap(), true);
        assert_eq!(read(&fixture, &bookings), (vec![], 1));
        // Braucht das andere Projekt mehr, ist der Punkt wieder offen.
        assert_eq!(read(&fixture, &[need(Some(period), 9)]).0.len(), 1);
    }

    #[test]
    fn material_points_are_read_from_the_history() {
        let mut fixture = Fixture::new();
        fixture.project(OTHER, "Halle 2");
        fixture.plan(OTHER, 8);
        let entry = fixture.plan(PROJECT, 4);
        let unit = UnitDraft {
            serial_number: "BEISPIEL-1".to_owned(),
            inspection_date: Date::from_iso("2027-01-15").unwrap().to_day(),
            ..UnitDraft::default()
        };
        fixture.on(
            StockItem::object(Id::from_u128(30)),
            unit.check().unwrap().create(LAMP),
        );
        let kinds = |fixture: &Fixture| -> Vec<&str> {
            let open = fixture.checklist().open;
            open.iter()
                .map(|one| match one.point {
                    OpenPoint::Overbooked { .. } => "overbooked",
                    OpenPoint::AvailabilityUncertain { .. } => "uncertain",
                    OpenPoint::InspectionExpires { .. } => "inspection",
                    OpenPoint::PackingIncomplete { .. } => "packing",
                    OpenPoint::MaterialUnknown { .. } => "unknown",
                    _ => "other",
                })
                .collect()
        };
        assert_eq!(kinds(&fixture), ["overbooked", "inspection", "packing"]);

        // Ohne Dauer des anderen Projekts ist die Überbuchung nur möglich.
        let period = set("period", Value::Empty);
        fixture.on(Project::object(OTHER), vec![period]);
        assert_eq!(kinds(&fixture), ["uncertain", "inspection", "packing"]);

        fixture.on(entry.object, entry.set_packed(true));
        assert_eq!(kinds(&fixture), ["uncertain", "inspection"]);
        fixture.on(StockItem::object(LAMP), vec![Action::Delete]);
        assert_eq!(kinds(&fixture), ["unknown"]);
    }

    #[test]
    fn conflicts_of_other_projects_do_not_appear() {
        let mut fixture = Fixture::new();
        fixture.project(OTHER, "Halle 2");
        for project in [PROJECT, OTHER] {
            let object = Project::object(project);
            let rename = |name: &str| set("name", Value::Text(name.to_owned()));
            // Beide kennen die Änderung der anderen Person nicht.
            let mine = fixture.change(ME, object, rename("Gala Nord"));
            let theirs = fixture.change(SOMEONE, object, rename("Gala Süd"));
            fixture.insert(mine);
            fixture.insert(theirs);
        }
        let open = fixture.checklist().open;
        assert_eq!(open.len(), 1);
        assert!(matches!(
            open[0].point,
            OpenPoint::UndecidedConflict { object, .. } if object == Project::object(PROJECT)
        ));
        assert_eq!(open[0].confirmation, None);
    }

    #[test]
    fn tasks_are_created_renamed_done_and_deleted() {
        let mut fixture = Fixture::new();
        let object = Task::object(PROJECT, TASK);
        fixture.on(object, TaskTitle::new(" Hotel buchen ").unwrap().create());
        let task = Task::find(&fixture.history, PROJECT, TASK).unwrap();
        assert_eq!((task.title.as_str(), task.done), ("Hotel buchen", false));
        assert_eq!(fixture.checklist().open_count(), 1);
        assert_eq!(Task::all(&fixture.history, OTHER), []);

        fixture.on(object, task.set_done(true));
        let title = TaskTitle::new("Hotel bezahlen").unwrap();
        fixture.on(object, title.rename(&task, Some(&task)).unwrap());
        let checklist = fixture.checklist();
        let renamed = Task {
            id: TASK,
            title: "Hotel bezahlen".to_owned(),
            done: true,
        };
        assert_eq!(checklist.tasks, std::slice::from_ref(&renamed));
        assert_eq!((checklist.open_count(), checklist.open.len()), (0, 0));
        assert_eq!(renamed.set_done(true), []);

        fixture.on(object, vec![Action::Delete]);
        assert_eq!(fixture.checklist().tasks, []);
        assert_eq!(Task::find(&fixture.history, PROJECT, TASK), None);
    }

    #[test]
    fn renaming_never_overwrites_an_unseen_title() {
        let task = |title: &str| Task {
            id: TASK,
            title: title.to_owned(),
            done: false,
        };
        let (before, now) = (task("Alt"), task("Fremd"));
        let mine = TaskTitle::new("Meins").unwrap();
        assert_eq!(
            mine.rename(&before, Some(&now)),
            Err(UpdateError::ChangedMeanwhile(vec![()]))
        );
        assert_eq!(mine.rename(&before, None), Err(UpdateError::Deleted));
        assert_eq!(mine.rename(&now, Some(&now)).unwrap().len(), 1);
        // Nichts geändert oder schon dasselbe eingetragen.
        for same in ["Alt", "Fremd"] {
            let title = TaskTitle::new(same).unwrap();
            assert_eq!(title.rename(&before, Some(&now)), Ok(Vec::new()));
        }
    }

    #[test]
    fn task_titles_are_checked() {
        assert_eq!(TaskTitle::new(" \n"), Err(TaskError::TitleMissing));
        assert!(TaskTitle::new(&"ä".repeat(TaskTitle::MAX)).is_ok());
        assert_eq!(
            TaskTitle::new(&"ä".repeat(TaskTitle::MAX + 1)),
            Err(TaskError::TooLong)
        );
    }

    #[test]
    fn deleted_project_has_no_checklist() {
        let mut fixture = Fixture::new();
        fixture.on(Project::object(PROJECT), vec![Action::Delete]);
        let decisions = Decisions::default();
        let view = ConflictView::new(&fixture.history, &decisions, &|_| true);
        let inventory = Inventory::from_history(&fixture.history);
        assert_eq!(
            ProjectChecklist::read(&view, &inventory, &[], PROJECT),
            None
        );
    }
}
