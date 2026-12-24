//! Macht aus dem Verlauf, was Browser am temporären Server lesen dürfen.

use ep_core::{ChangeContent, ConflictView, History, Id, Inventory, Project, Task, TempServerPc};
use ep_json::{LanFixture, LanPacking, LanProject, LanProjects, LanTask};
use ep_planner::{circuit_label, fixture_name, natural_key, patch_text};
use ep_store::Snapshot;

use crate::viewer::Viewer;

/// Nur die Projekte, die ein Admin für `pc` ausgewählt hat.
///
/// `viewer` ist die Person am PC. Was sie nicht sehen darf, fehlt auch hier. Bei
/// Konflikten steht hier dasselbe wie auf den anderen Geräten am PC.
pub fn lan_projects(
    state: &Snapshot,
    pc: &TempServerPc,
    viewer: &Viewer,
    main_servers: &[String],
) -> LanProjects {
    let may_resolve = |change: &ChangeContent| state.may_resolve.contains(&change.id);
    let history =
        ConflictView::new(&viewer.visible(state), &state.decisions, &may_resolve).current();
    let inventory = Inventory::from_history(&history);
    let projects = Project::all(&history).into_iter();
    LanProjects {
        main_servers: main_servers.to_vec(),
        projects: projects
            .filter(|project| pc.shares(project.id))
            .map(|project| describe(&history, &inventory, project))
            .collect(),
    }
}

fn describe(history: &History, inventory: &Inventory, project: Project) -> LanProject {
    let tasks = Task::all(history, project.id).into_iter();
    let packing = inventory.of_project(project.id);
    let mut packing: Vec<_> = packing
        .map(|entry| LanPacking {
            title: inventory
                .item(entry.material)
                .map_or("Gelöschtes Material".to_owned(), |item| item.title.clone()),
            quantity: entry.quantity,
            packed: entry.packed,
            returned: entry.returned,
        })
        .collect();
    packing.sort_by_cached_key(|entry| natural_key(&entry.title));
    LanProject {
        id: project.id.to_string(),
        name: project.name,
        location: project.location,
        period: project.period.map(|period| {
            let (first, last) = (period.first(), period.last());
            (first.days_since_1970(), last.days_since_1970())
        }),
        note: project.note,
        tasks: tasks
            .map(|task| LanTask {
                title: task.title,
                done: task.done,
            })
            .collect(),
        packing,
        fixtures: fixtures(history, project.id),
    }
}

fn fixtures(history: &History, project: Id) -> Vec<LanFixture> {
    let plan = ep_planner::load(history, project);
    let fixtures = plan.fixtures.iter();
    fixtures
        .map(|fixture| {
            let circuit = fixture.circuit.as_deref();
            let addresses = fixture.patch.iter().flatten();
            let addresses: Vec<_> = addresses.map(|patch| patch_text(*patch)).collect();
            LanFixture {
                name: fixture_name(fixture),
                circuit: circuit
                    .and_then(|circuit| circuit_label(&plan, circuit))
                    .unwrap_or_default(),
                address: addresses.join(", "),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ep_core::{
        Action, Area, Change, Day, Field, ObjectRef, PackingEntry, ProjectDraft, PublicKey,
        StockDraft, StockItem, TaskTitle, Value, WallTime,
    };
    use ep_planner::create;
    use planner_core::model::{Feed, Fixture, Patch};

    use super::*;

    const GALA: Id = Id::from_u128(10);
    const FAIR: Id = Id::from_u128(11);
    const LAMP: Id = Id::from_u128(20);
    const FEED: Id = Id::from_u128(30);

    fn write(history: &mut History, project: Id, object: Id, actions: Vec<Action>) {
        for action in actions {
            let id = Id::from_u128(1_000 + history.iter().count() as u128);
            let now = WallTime::from_unix_millis(1);
            let object = ObjectRef { project, object };
            let content = history
                .next_change(id, now, id, id, object, action)
                .unwrap();
            history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    fn shown(history: &History, projects: &[Id]) -> LanProjects {
        let state = Snapshot {
            history: history.clone(),
            ..Snapshot::default()
        };
        lan_projects(
            &state,
            &pc(projects),
            &Viewer::default(),
            &["https://plan.example.com".to_owned()],
        )
    }

    fn pc(projects: &[Id]) -> TempServerPc {
        TempServerPc {
            key: PublicKey([0; 32]),
            projects: projects.iter().copied().collect(),
        }
    }

    #[test]
    fn page_gets_ready_text_of_chosen_projects_only() {
        let mut history = History::default();
        for (id, name) in [(GALA, "Gala"), (FAIR, "Geheime Messe")] {
            let draft = ProjectDraft {
                name: name.to_owned(),
                location: "Halle 1".to_owned(),
                first: Some(Day::from_days_since_1970(5)),
                last: Some(Day::from_days_since_1970(7)),
                note: "Strom ab 8 Uhr".to_owned(),
            };
            let object = Project::object(id);
            let actions = draft.check().unwrap().create();
            write(&mut history, object.project, object.object, actions);
        }
        let task = TaskTitle::new("Truss bestellen").unwrap().create();
        write(&mut history, GALA, Id::from_u128(21), task);
        for (title, id) in [("Lampe", LAMP), ("Geheimes Material", Id::from_u128(22))] {
            let draft = StockDraft {
                title: title.to_owned(),
                quantity: Some(10),
                ..StockDraft::default()
            };
            let object = StockItem::object(id);
            let actions = draft.check().unwrap().create();
            write(&mut history, object.project, object.object, actions);
        }
        for (object, action) in PackingEntry::plan(&history, GALA, LAMP, 4, Id::from_u128(23)) {
            write(&mut history, object.project, object.object, vec![action]);
        }
        let feed = Feed {
            id: FEED.to_string(),
            name: "Bühne".to_owned(),
            ..Feed::default()
        };
        write(&mut history, GALA, FEED, create(&feed));
        let spot = Fixture {
            name: "Spot".to_owned(),
            fid: "101".to_owned(),
            type_id: Id::from_u128(32).to_string(),
            circuit: Some(format!("{FEED}/L1/1")),
            patch: vec![Some(Patch {
                universe: 2,
                address: 33,
            })],
            ..Fixture::default()
        };
        write(&mut history, GALA, Id::from_u128(31), create(&spot));

        let page = shown(&history, &[GALA]);
        let expected = LanProject {
            id: GALA.to_string(),
            name: "Gala".to_owned(),
            location: "Halle 1".to_owned(),
            period: Some((5, 7)),
            note: "Strom ab 8 Uhr".to_owned(),
            tasks: vec![LanTask {
                title: "Truss bestellen".to_owned(),
                done: false,
            }],
            packing: vec![LanPacking {
                title: "Lampe".to_owned(),
                quantity: 4,
                packed: false,
                returned: false,
            }],
            fixtures: vec![LanFixture {
                name: "Spot (101)".to_owned(),
                circuit: "Bühne L1.1".to_owned(),
                address: "2.33".to_owned(),
            }],
        };
        assert_eq!(page.projects, [expected]);
        assert_eq!(page.main_servers, ["https://plan.example.com"]);
        assert_eq!(shown(&history, &[]).projects, []);

        let object = Project::object(GALA);
        let deletion = vec![Action::Delete];
        write(&mut history, object.project, object.object, deletion);
        assert_eq!(shown(&history, &[GALA]).projects, []);
    }

    #[test]
    fn page_hides_material_the_person_at_the_pc_may_not_read() {
        let mut history = History::default();
        let draft = ProjectDraft {
            name: "Gala".to_owned(),
            first: Some(Day::from_days_since_1970(5)),
            last: Some(Day::from_days_since_1970(7)),
            ..ProjectDraft::default()
        };
        let object = Project::object(GALA);
        let actions = draft.check().unwrap().create();
        write(&mut history, object.project, object.object, actions);
        let draft = StockDraft {
            title: "Lampe".to_owned(),
            quantity: Some(10),
            ..StockDraft::default()
        };
        let object = StockItem::object(LAMP);
        let actions = draft.check().unwrap().create();
        write(&mut history, object.project, object.object, actions);
        for (object, action) in PackingEntry::plan(&history, GALA, LAMP, 4, Id::from_u128(23)) {
            write(&mut history, object.project, object.object, vec![action]);
        }
        let title = |viewer: &Viewer, unconfirmed: &[Id]| {
            let state = Snapshot {
                history: history.clone(),
                unconfirmed: unconfirmed.iter().copied().collect(),
                ..Snapshot::default()
            };
            let page = lan_projects(&state, &pc(&[GALA]), viewer, &[]);
            assert_eq!(page.projects[0].packing[0].quantity, 4);
            page.projects[0].packing[0].title.clone()
        };
        let ids: Vec<_> = history.iter().map(|(change, _)| change.id).collect();
        let reader = Viewer::default();
        let other = Viewer {
            unreadable: [Area::Material].into(),
            ..Viewer::default()
        };
        assert_eq!(title(&reader, &ids), "Lampe");
        assert_eq!(title(&other, &ids), "Gelöschtes Material");
        // Was der Hauptserver ihr gegeben hat, darf sie sehen.
        assert_eq!(title(&other, &[]), "Lampe");
    }

    #[test]
    fn open_conflict_shows_the_value_that_counts() {
        let object = Project::object(GALA);
        let name = |name: &str| {
            vec![Action::Set {
                field: Field::new("name"),
                value: Value::Text(name.to_owned()),
            }]
        };
        let mut history = History::default();
        write(&mut history, object.project, object.object, name("Gala"));
        let other = history.clone();
        // Zwei Geräte ändern dasselbe, ohne voneinander zu wissen.
        write(
            &mut history,
            object.project,
            object.object,
            name("Vom Admin"),
        );
        let by_admin = Id::from_u128(1_001);
        let now = WallTime::from_unix_millis(9);
        let id = Id::from_u128(2_000);
        let [action] = name("Später").try_into().unwrap();
        let content = other.next_change(id, now, id, id, object, action).unwrap();
        history.insert(Change {
            content,
            signature: None,
        });
        assert_eq!(shown(&history, &[GALA]).projects[0].name, "Später");
        let state = Snapshot {
            history,
            may_resolve: [by_admin].into(),
            ..Snapshot::default()
        };
        let page = lan_projects(&state, &pc(&[GALA]), &Viewer::default(), &[]);
        assert_eq!(page.projects[0].name, "Vom Admin");
    }
}
