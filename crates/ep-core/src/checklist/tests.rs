use std::collections::HashSet;

use proptest::{collection::vec, prelude::*};

use super::*;
use crate::{
    Account, Action, Change, ChangeContent, ConflictView, Decision, Decisions, Field, History,
    InitialSetup, Permission, Person, Unit, Value, WallTime,
};

const PROJECT: Id = Id::from_u128(1);
const OTHER: Id = Id::from_u128(2);
const LAMP: Id = Id::from_u128(100);
const CABLE: Id = Id::from_u128(101);
const UNIT: Id = Id::from_u128(200);

fn id(value: u128) -> Id {
    Id::from_u128(value)
}

fn day(number: i32) -> Day {
    Day::from_days_since_1970(number)
}

fn period(first: i32, last: i32) -> Period {
    Period::new(day(first), day(last)).unwrap()
}

/// Eigene Daten zu [`ProjectFacts`], damit Tests sie einzeln ändern können.
#[derive(Clone, Debug)]
struct Data {
    project: Id,
    location: Option<String>,
    periods: BTreeMap<Id, Period>,
    materials: Vec<Material>,
    bookings: Vec<Booking>,
    packing_list: Vec<PackingItem>,
    tasks: Vec<Task>,
    planner_points: Vec<PlannerPoint>,
    confirmed: BTreeSet<Id>,
}

impl Data {
    /// Ein Projekt vom 10. bis 12. Tag, an dem nichts offen ist.
    fn ready() -> Self {
        Self {
            project: PROJECT,
            location: Some("Halle 1".into()),
            periods: BTreeMap::from([(PROJECT, period(10, 12)), (OTHER, period(12, 14))]),
            materials: vec![material(LAMP, 10), material(CABLE, 50)],
            bookings: vec![booking(PROJECT, LAMP, 6), booking(OTHER, LAMP, 4)],
            packing_list: Vec::new(),
            tasks: Vec::new(),
            planner_points: Vec::new(),
            confirmed: BTreeSet::new(),
        }
    }

    fn with_facts<T>(&self, use_facts: impl FnOnce(ProjectFacts<'_>) -> T) -> T {
        use_facts(ProjectFacts {
            project: self.project,
            location: self.location.as_deref(),
            periods: &self.periods,
            materials: &self.materials,
            bookings: &self.bookings,
            packing_list: &self.packing_list,
            objects: &BTreeMap::new(),
            tasks: &self.tasks,
            planner_points: &self.planner_points,
            confirmed: &self.confirmed,
        })
    }

    fn checklist(&self) -> Checklist {
        self.with_facts(|facts| facts.checklist())
    }

    fn open(&self) -> Vec<OpenPoint> {
        self.checklist().open
    }

    fn confirmation(&self, point: &OpenPoint) -> Option<Id> {
        self.with_facts(|facts| facts.confirmation(point))
    }

    /// Bestätigt den einzigen offenen Punkt mit „Passt so“.
    fn confirm_only_point(&mut self) {
        let open = self.open();
        assert_eq!(open.len(), 1, "{open:?}");
        self.confirmed.insert(self.confirmation(&open[0]).unwrap());
        let after = self.checklist();
        assert_eq!((after.open, after.confirmed), (vec![], open));
    }

    /// Prüft, dass jede dieser Änderungen den bestätigten Punkt wieder öffnet.
    fn assert_reopened_by(&self, changes: &[fn(&mut Self)]) {
        let mut confirmed = self.clone();
        confirmed.confirm_only_point();
        for (index, change) in changes.iter().enumerate() {
            let mut changed = confirmed.clone();
            change(&mut changed);
            let checklist = changed.checklist();
            assert_eq!(checklist.open.len(), 1, "Änderung {index}");
            assert_eq!(checklist.confirmed, [], "Änderung {index}");
        }
    }
}

fn material(id: Id, quantity: u32) -> Material {
    Material {
        id,
        title: "Beispiel".into(),
        quantity,
        units: BTreeMap::new(),
    }
}

fn booking(project: Id, material: Id, quantity: u32) -> Booking {
    Booking {
        project,
        material,
        quantity,
    }
}

fn item(number: u128, quantity: u32, packed: bool) -> PackingItem {
    PackingItem {
        id: id(number),
        quantity,
        packed,
    }
}

fn unit(due: Option<i32>, defective: bool) -> Unit {
    Unit {
        inspection_date: due.map(day),
        defective,
        ..Unit::default()
    }
}

fn overload() -> PlannerPoint {
    PlannerPoint {
        planner: Planner::Power,
        rule: "overload".into(),
        affected: BTreeSet::from(["feed-1".into()]),
        cause: BTreeMap::from([("load_w".into(), "4200".into())]),
        message: "Zuleitung 1 ist überlastet".into(),
        confirmable: true,
    }
}

#[test]
fn ready_project_has_no_open_points() {
    assert_eq!(Data::ready().checklist(), Checklist::default());
}

#[test]
fn location_is_open_until_it_is_set() {
    let mut data = Data::ready();
    for missing in [None, Some(""), Some(" \n")] {
        data.location = missing.map(Into::into);
        assert_eq!(data.open(), [OpenPoint::LocationMissing], "{missing:?}");
    }
    data.location = Some("Halle 1".into());
    assert_eq!(data.open(), []);
}

#[test]
fn missing_period_is_reported_once_and_cannot_be_confirmed() {
    let mut data = Data::ready();
    data.bookings.push(booking(PROJECT, CABLE, 60));
    data.periods.remove(&PROJECT);
    assert_eq!(data.open(), [OpenPoint::PeriodMissing]);
    assert_eq!(data.confirmation(&OpenPoint::PeriodMissing), None);

    data.periods.insert(PROJECT, period(10, 12));
    assert!(!data.open().contains(&OpenPoint::PeriodMissing));
}

#[test]
fn overbooked_material_is_open_until_there_is_enough() {
    let mut data = Data::ready();
    data.bookings[1].quantity = 5;
    let expected = Overbooking {
        period: period(12, 12),
        usable: 10,
        demand: BTreeMap::from([(PROJECT, 6), (OTHER, 5)]),
    };
    assert_eq!(
        data.open(),
        [OpenPoint::Overbooked {
            material: LAMP,
            overbookings: vec![expected],
        }]
    );
    data.materials[0].quantity = 11;
    assert_eq!(data.open(), []);
}

#[test]
fn overbooking_without_this_project_is_not_its_problem() {
    let mut data = Data::ready();
    data.bookings.push(booking(OTHER, CABLE, 51));
    // Dasselbe Material, aber an Tagen nach diesem Projekt.
    data.periods.insert(id(3), period(13, 13));
    data.bookings.push(booking(id(3), LAMP, 10));
    assert_eq!(data.open(), []);
}

#[test]
fn overbooking_comes_back_when_its_cause_changes() {
    let mut data = Data::ready();
    data.bookings[1].quantity = 5;
    data.assert_reopened_by(&[
        |data| data.bookings[1].quantity = 6,
        |data| data.bookings[0].quantity = 7,
        |data| data.materials[0].quantity = 9,
        |data| {
            data.periods.insert(OTHER, period(11, 14));
        },
        |data| {
            data.periods.insert(id(3), period(12, 12));
            data.bookings.push(booking(id(3), LAMP, 1));
        },
    ]);
}

#[test]
fn unrelated_changes_keep_the_confirmation() {
    let mut data = Data::ready();
    data.bookings[1].quantity = 5;
    data.confirm_only_point();

    data.materials[0].title = "Neuer Name".into();
    data.location = Some("Halle 2".into());
    data.bookings.push(booking(PROJECT, CABLE, 1));
    // Außerhalb der überbuchten Tage.
    data.periods.insert(OTHER, period(12, 20));
    let checklist = data.checklist();
    assert_eq!(checklist.open, []);
    assert_eq!(checklist.confirmed.len(), 1);
}

#[test]
fn confirmed_point_disappears_with_its_cause() {
    let mut data = Data::ready();
    data.location = None;
    data.confirm_only_point();
    data.location = Some("Halle 1".into());
    assert_eq!(data.checklist(), Checklist::default());
}

#[test]
fn confirmation_belongs_to_one_project() {
    let mut data = Data::ready();
    data.location = None;
    data.confirm_only_point();
    data.project = OTHER;
    assert_eq!(data.open(), [OpenPoint::LocationMissing]);
}

#[test]
fn availability_is_uncertain_while_another_period_is_unknown() {
    let mut data = Data::ready();
    data.bookings.push(booking(id(3), LAMP, 1));
    data.bookings.push(booking(id(4), CABLE, 1));
    data.bookings.push(booking(id(5), LAMP, 0));
    let uncertain = OpenPoint::AvailabilityUncertain {
        material: LAMP,
        projects_without_period: BTreeSet::from([id(3)]),
    };
    assert_eq!(data.open(), std::slice::from_ref(&uncertain));

    // Was schon sicher überbucht ist, erscheint trotzdem.
    let mut overbooked = data.clone();
    overbooked.bookings[1].quantity = 5;
    let open = overbooked.open();
    assert!(matches!(open[0], OpenPoint::Overbooked { .. }));
    assert_eq!(open[1..], [uncertain]);

    data.assert_reopened_by(&[|data| data.bookings.push(booking(id(4), LAMP, 1))]);
    data.periods.insert(id(3), period(20, 20));
    assert_eq!(data.open(), []);
}

#[test]
fn booked_material_must_exist() {
    let mut data = Data::ready();
    let lamp = data.materials.remove(0);
    assert_eq!(data.open(), [OpenPoint::MaterialUnknown { material: LAMP }]);
    data.assert_reopened_by(&[|data| data.bookings[0].material = id(999)]);

    data.materials.push(lamp);
    assert_eq!(data.open(), []);
}

#[test]
fn inspection_is_open_when_due_before_the_last_day() {
    let mut data = Data::ready();
    let with_due = |due| BTreeMap::from([(UNIT, unit(due, false))]);
    for due in [Some(i32::MIN), Some(5), Some(11)] {
        data.materials[0].units = with_due(due);
        assert_eq!(
            data.open(),
            [OpenPoint::InspectionExpires {
                material: LAMP,
                unit: UNIT,
                due: day(due.unwrap()),
                project_end: day(12),
            }]
        );
    }
    for due in [None, Some(12), Some(13)] {
        data.materials[0].units = with_due(due);
        assert_eq!(data.open(), [], "{due:?}");
    }
}

#[test]
fn inspection_matters_only_for_booked_working_units() {
    let mut data = Data::ready();
    // Das defekte Gerät fehlt, ohne es reicht die Menge gerade noch.
    data.materials[0].quantity = 11;
    data.materials[0].units = BTreeMap::from([(UNIT, unit(Some(5), true))]);
    // 50 Kabel sind da, aber dieses Projekt braucht keine.
    data.materials[1].units = BTreeMap::from([(UNIT, unit(Some(5), false))]);
    data.bookings.push(booking(PROJECT, CABLE, 0));
    assert_eq!(data.open(), []);
}

#[test]
fn inspection_comes_back_when_its_cause_changes() {
    let mut data = Data::ready();
    data.materials[0].units = BTreeMap::from([(UNIT, unit(Some(11), false))]);
    data.assert_reopened_by(&[
        |data| data.materials[0].units = BTreeMap::from([(UNIT, unit(Some(9), false))]),
        |data| data.materials[0].units = BTreeMap::from([(id(201), unit(Some(11), false))]),
        |data| {
            data.periods.insert(PROJECT, period(10, 13));
        },
    ]);
}

#[test]
fn packing_is_open_until_everything_is_packed() {
    let mut data = Data::ready();
    data.packing_list = vec![item(1, 6, true), item(2, 3, false), item(3, 0, false)];
    assert_eq!(
        data.open(),
        [OpenPoint::PackingIncomplete {
            unpacked: BTreeMap::from([(id(2), 3)]),
        }]
    );
    data.assert_reopened_by(&[
        |data| data.packing_list[1].quantity = 4,
        |data| data.packing_list[0].packed = false,
    ]);
    data.packing_list[1].packed = true;
    assert_eq!(data.open(), []);
}

#[test]
fn tasks_are_open_until_done_and_cannot_be_confirmed() {
    let mut data = Data::ready();
    data.tasks = ["Zufahrt klären", "Catering bestellen"]
        .iter()
        .zip(1..)
        .map(|(title, number)| Task {
            id: id(number),
            title: (*title).into(),
            done: false,
        })
        .collect();
    let open = data.open();
    let titles: Vec<&str> = open
        .iter()
        .map(|point| match point {
            OpenPoint::Task { title, .. } => title.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(titles, ["Catering bestellen", "Zufahrt klären"]);
    assert_eq!(data.confirmation(&open[0]), None);

    data.tasks.iter_mut().for_each(|task| task.done = true);
    assert_eq!(data.open(), []);
}

#[test]
fn planner_points_are_open_while_reported() {
    let mut data = Data::ready();
    data.planner_points = vec![overload()];
    assert_eq!(data.open(), [OpenPoint::Planner(overload())]);
    data.assert_reopened_by(&[
        |data| data.planner_points[0].planner = Planner::Dmx,
        |data| data.planner_points[0].rule = "imbalance".into(),
        |data| {
            data.planner_points[0].affected.insert("feed-2".into());
        },
        |data| {
            let cause = &mut data.planner_points[0].cause;
            cause.insert("load_w".into(), "4300".into());
        },
    ]);

    let mut reworded = data.clone();
    reworded.confirm_only_point();
    reworded.planner_points[0].message = "Zu viel Last auf Zuleitung 1".into();
    assert_eq!(reworded.open(), []);

    data.planner_points.clear();
    assert_eq!(data.open(), []);
}

#[test]
fn planner_decides_whether_its_point_can_be_confirmed() {
    let mut data = Data::ready();
    data.planner_points = vec![overload()];
    data.confirm_only_point();
    data.planner_points[0].confirmable = false;
    let open = data.open();
    assert_eq!(open.len(), 1);
    assert_eq!(data.confirmation(&open[0]), None);
}

/// Gespeicherte Bestätigungen müssen auch nach einem Update noch passen.
#[test]
fn confirmation_ids_are_stable() {
    let points = [
        OpenPoint::LocationMissing,
        OpenPoint::MaterialUnknown { material: LAMP },
        OpenPoint::Overbooked {
            material: LAMP,
            overbookings: vec![Overbooking {
                period: period(12, 13),
                usable: 10,
                demand: BTreeMap::from([(PROJECT, 6), (OTHER, 5)]),
            }],
        },
        OpenPoint::AvailabilityUncertain {
            material: LAMP,
            projects_without_period: BTreeSet::from([OTHER]),
        },
        OpenPoint::InspectionExpires {
            material: LAMP,
            unit: UNIT,
            due: day(-1),
            project_end: day(12),
        },
        OpenPoint::PackingIncomplete {
            unpacked: BTreeMap::from([(id(2), 3)]),
        },
        OpenPoint::Planner(overload()),
    ];
    let data = Data::ready();
    let ids = points.map(|point| data.confirmation(&point).unwrap().to_string());
    assert_eq!(
        ids,
        [
            "4b8fa9f3efd77501102118c6fc7c0449",
            "979eabb57028fe90ac1592d5d9f2460b",
            "f1b2226ccd968612579f04f3edaa2d24",
            "fc13ce9fce2a70a8058e5e565bcd0b77",
            "0ad17a6a47d2b1a687255d5a10bd6bd7",
            "7c13fa22305f17492c85986493cdc52b",
            "4e98d79b64edf022818e89132038fc18"
        ]
    );
}

mod conflicts {
    use super::*;

    const ADMIN: Id = Id::from_u128(0x10);
    const USER: Id = Id::from_u128(0x20);
    const CASE: ObjectRef = ObjectRef {
        project: PROJECT,
        object: Id::from_u128(7),
    };

    fn may_resolve(change: &ChangeContent) -> bool {
        change.author == ADMIN
    }

    /// Setzt den Titel, ohne andere Änderungen zu kennen.
    fn title(author: Id, value: &str) -> ChangeContent {
        let action = Action::Set {
            field: Field::new("title"),
            value: Value::Text(value.into()),
        };
        let now = WallTime::from_unix_millis(1_800_000_000_000);
        History::default()
            .next_change(author, now, author, author, CASE, action)
            .unwrap()
    }

    fn history(changes: impl IntoIterator<Item = ChangeContent>) -> History {
        let unsigned = |content| Change {
            content,
            signature: None,
        };
        changes.into_iter().map(unsigned).collect()
    }

    fn open(project: Id, history: &History, decisions: &Decisions) -> Vec<OpenPoint> {
        let objects = ConflictView::new(history, decisions, &may_resolve).state();
        let data = Data::ready();
        data.with_facts(|facts| {
            let facts = ProjectFacts {
                project,
                objects: &objects,
                ..facts
            };
            let open = facts.checklist().open;
            for point in &open {
                assert_eq!(facts.confirmation(point), None);
            }
            open
        })
    }

    #[test]
    fn conflict_is_open_until_decided() {
        let history = history([title(ADMIN, "A"), title(USER, "B")]);
        let mut decisions = Decisions::default();
        let choice = {
            let view = ConflictView::new(&history, &decisions, &may_resolve);
            let state = view.object(CASE).unwrap();
            state.conflicts().next().unwrap().keep_person(USER).unwrap()
        };
        assert_eq!(
            open(PROJECT, &history, &decisions),
            [OpenPoint::UndecidedConflict {
                object: CASE,
                conflicts: BTreeSet::from([choice.conflict]),
                still_loading: false,
            }]
        );
        assert_eq!(open(OTHER, &history, &decisions), []);

        let decision: Decision = ConflictView::new(&history, &decisions, &may_resolve)
            .decide(choice, WallTime::from_unix_millis(0), ADMIN, ADMIN)
            .unwrap();
        let account = Account::new(ADMIN, [Permission::ResolveConflicts].into_iter().collect());
        let admin = Person::from_local_login(account, &InitialSetup::open());
        decisions
            .accept(&history, &may_resolve, admin, decision)
            .unwrap();
        assert_eq!(open(PROJECT, &history, &decisions), []);
    }

    #[test]
    fn conflict_with_missing_changes_is_marked() {
        let mut by_user = title(USER, "B");
        by_user.seen.insert(id(999));
        let history = history([title(ADMIN, "A"), by_user]);
        let open = open(PROJECT, &history, &Decisions::default());
        assert!(matches!(
            open[..],
            [OpenPoint::UndecidedConflict {
                still_loading: true,
                ..
            }]
        ));
    }

    #[test]
    fn objects_without_conflict_are_not_listed() {
        let history = history([title(ADMIN, "A")]);
        assert_eq!(open(PROJECT, &history, &Decisions::default()), []);
    }
}

fn any_planner_point() -> impl Strategy<Value = PlannerPoint> {
    let words = || vec("[ab]{0,2}", 0..3);
    (words(), vec(("[ab]{0,2}", "[ab]{0,2}"), 0..3), "[ab]?").prop_map(
        |(affected, cause, message)| PlannerPoint {
            affected: affected.into_iter().collect(),
            cause: cause.into_iter().collect(),
            message,
            ..overload()
        },
    )
}

prop_compose! {
    /// Kleine Wertebereiche, damit sich die Daten oft überschneiden.
    fn any_data()(
        location in proptest::option::of("[ a]{0,2}"),
        periods in proptest::collection::btree_map(1u128..5, (0i32..6, 0i32..4), 0..5),
        materials in vec((0u32..8, vec((proptest::option::of(0i32..10), any::<bool>()), 0..3)), 0..4),
        bookings in vec((1u128..5, 100u128..105, 0u32..6), 0..10),
        packing in vec((0u32..3, any::<bool>()), 0..5),
        tasks in vec(("[ab]?", any::<bool>()), 0..5),
        planner_points in vec(any_planner_point(), 0..4),
    ) -> Data {
        Data {
            project: PROJECT,
            location,
            periods: periods
                .into_iter()
                .map(|(project, (first, days))| (id(project), period(first, first + days)))
                .collect(),
            materials: materials
                .into_iter()
                .zip(100..)
                .map(|((quantity, units), number)| Material {
                    units: (200..)
                        .map(id)
                        .zip(units.into_iter().map(|(due, defective)| unit(due, defective)))
                        .collect(),
                    ..material(id(number), quantity)
                })
                .collect(),
            bookings: bookings
                .into_iter()
                .map(|(project, material, quantity)| booking(id(project), id(material), quantity))
                .collect(),
            packing_list: (1..)
                .zip(packing)
                .map(|(number, (quantity, packed))| item(number, quantity, packed))
                .collect(),
            tasks: (1..)
                .zip(tasks)
                .map(|(number, (title, done))| Task { id: id(number), title, done })
                .collect(),
            planner_points,
            confirmed: BTreeSet::new(),
        }
    }
}

prop_compose! {
    fn any_data_in_two_orders()(data in any_data())(
        materials in Just(data.materials.clone()).prop_shuffle(),
        bookings in Just(data.bookings.clone()).prop_shuffle(),
        packing_list in Just(data.packing_list.clone()).prop_shuffle(),
        tasks in Just(data.tasks.clone()).prop_shuffle(),
        planner_points in Just(data.planner_points.clone()).prop_shuffle(),
        data in Just(data),
    ) -> (Data, Data) {
        let shuffled = Data {
            materials,
            bookings,
            packing_list,
            tasks,
            planner_points,
            ..data.clone()
        };
        (data, shuffled)
    }
}

proptest! {
    #[test]
    fn order_of_the_input_does_not_matter((data, shuffled) in any_data_in_two_orders()) {
        prop_assert_eq!(data.checklist(), shuffled.checklist());
    }

    #[test]
    fn confirming_moves_exactly_the_same_points(data in any_data()) {
        let before = data.open();
        let ids: Vec<Id> = before.iter().filter_map(|p| data.confirmation(p)).collect();
        for confirmed in &ids {
            let after = Data {
                confirmed: BTreeSet::from([*confirmed]),
                ..data.clone()
            }
            .checklist();
            for point in &after.confirmed {
                prop_assert_eq!(data.confirmation(point), Some(*confirmed));
            }
            prop_assert!(!after.confirmed.is_empty());
            let mut all = [after.open, after.confirmed].concat();
            all.sort();
            prop_assert_eq!(&all, &before);
        }
    }

    #[test]
    fn different_causes_have_different_confirmations(points in vec(any_planner_point(), 0..8)) {
        let causes: HashSet<_> = points.iter().map(|p| (&p.affected, &p.cause)).collect();
        let data = Data::ready();
        let ids: HashSet<Id> = points
            .iter()
            .filter_map(|p| data.confirmation(&OpenPoint::Planner(p.clone())))
            .collect();
        prop_assert_eq!(ids.len(), causes.len());
    }
}
