use proptest::prelude::*;

use super::*;
use crate::{Change, ChangeContent, ConflictView, WallTime};

const PROJECT: Id = Id::from_u128(1);
const OTHER: Id = Id::from_u128(2);
const DEVICE: Id = Id::from_u128(100);
const AUTHOR: Id = Id::from_u128(200);

fn day(text: &str) -> Day {
    Date::from_iso(text).unwrap().to_day().unwrap()
}

fn draft() -> ProjectDraft {
    ProjectDraft {
        name: "Winterklang".to_owned(),
        location: "Stadthalle".to_owned(),
        first: Some(day("2027-01-14")),
        last: Some(day("2027-01-18")),
        note: String::new(),
    }
}

fn apply(history: &mut History, object: ObjectRef, actions: Vec<Action>) {
    for action in actions {
        let id = Id::from_u128(history.iter().count() as u128 + 1_000);
        let now = WallTime::from_unix_millis(1);
        let content = history
            .next_change(id, now, DEVICE, AUTHOR, object, action)
            .unwrap();
        history.insert(Change {
            content,
            signature: None,
        });
    }
}

fn history_with(id: Id, draft: &ProjectDraft) -> History {
    let mut history = History::default();
    let actions = draft.check().unwrap().create();
    apply(&mut history, Project::object(id), actions);
    history
}

#[test]
fn created_project_can_be_read_back() {
    let history = history_with(PROJECT, &draft());
    let project = Project::find(&history, PROJECT).unwrap();
    assert_eq!(project.name, "Winterklang");
    assert_eq!(project.location, "Stadthalle");
    assert_eq!(
        project.period,
        Period::new(day("2027-01-14"), day("2027-01-18")).ok()
    );
    assert_eq!(project.note, "");
    // Die leere Notiz erzeugt keine eigene Änderung.
    assert_eq!(history.iter().count(), 3);
}

#[test]
fn all_errors_are_reported_at_once() {
    let empty = ProjectDraft {
        name: "  ".to_owned(),
        ..ProjectDraft::default()
    };
    assert_eq!(
        empty.check(),
        Err(vec![
            ProjectError::NameMissing,
            ProjectError::FirstDayMissing,
            ProjectError::LastDayMissing,
        ])
    );
}

#[test]
fn end_before_start_is_rejected_and_a_single_day_is_fine() {
    let mut draft = draft();
    draft.last = Some(day("2027-01-13"));
    assert_eq!(draft.check(), Err(vec![ProjectError::EndsBeforeStart]));
    draft.last = draft.first;
    assert!(draft.check().is_ok());
}

#[test]
fn length_is_counted_in_characters_without_outer_space() {
    let mut draft = draft();
    draft.name = format!(" {} ", "ä".repeat(ProjectDetails::MAX_LINE));
    assert!(draft.check().is_ok());
    draft.name = "ä".repeat(ProjectDetails::MAX_LINE + 1);
    draft.note = "x".repeat(ProjectDetails::MAX_NOTE + 1);
    assert_eq!(
        draft.check(),
        Err(vec![
            ProjectError::TooLong(ProjectField::Name),
            ProjectError::TooLong(ProjectField::Note),
        ])
    );
}

#[test]
fn deleted_projects_and_other_objects_are_not_listed() {
    let mut history = history_with(PROJECT, &draft());
    let inside = ObjectRef {
        project: PROJECT,
        object: Id::from_u128(9),
    };
    let title = Action::Set {
        field: Field::new("name"),
        value: Value::Text("Kein Projekt".to_owned()),
    };
    apply(&mut history, inside, vec![title]);
    assert_eq!(Project::all(&history).len(), 1);

    apply(&mut history, Project::object(PROJECT), vec![Action::Delete]);
    assert_eq!(Project::all(&history), []);
    assert_eq!(Project::find(&history, PROJECT), None);
}

#[test]
fn projects_are_sorted_by_start_and_damaged_ones_come_last() {
    let mut history = history_with(PROJECT, &draft());
    let earlier = ProjectDraft {
        name: "Gala".to_owned(),
        first: Some(day("2026-12-01")),
        ..draft()
    };
    apply(
        &mut history,
        Project::object(OTHER),
        earlier.check().unwrap().create(),
    );
    let damaged = Id::from_u128(3);
    for text in ["2027-01-18/2027-01-14", "2027-01-18", "gestern/heute"] {
        let action = set(ProjectField::Period, Value::Text(text.to_owned()));
        apply(&mut history, Project::object(damaged), vec![action]);
        let ids: Vec<Id> = Project::all(&history).iter().map(|p| p.id).collect();
        assert_eq!(ids, [OTHER, PROJECT, damaged]);
        assert_eq!(Project::find(&history, damaged).unwrap().period, None);
    }
}

#[test]
fn update_writes_only_what_the_person_changed() {
    let before = Project::find(&history_with(PROJECT, &draft()), PROJECT).unwrap();
    let mut edited = draft();
    edited.location = String::new();
    let details = edited.check().unwrap();

    // Jemand anderes hat inzwischen den Namen geändert. Das stört nicht.
    let now = Project {
        name: "Neuer Name".to_owned(),
        ..before.clone()
    };
    assert_eq!(
        details.update(&before, Some(&now)),
        Ok(vec![set(ProjectField::Location, Value::Empty)])
    );
    assert_eq!(
        draft().check().unwrap().update(&before, Some(&now)),
        Ok(vec![])
    );
}

#[test]
fn update_never_overwrites_an_unseen_change() {
    let before = Project::find(&history_with(PROJECT, &draft()), PROJECT).unwrap();
    let mut edited = draft();
    edited.name = "Mein Name".to_owned();
    let details = edited.check().unwrap();

    let now = Project {
        name: "Anderer Name".to_owned(),
        ..before.clone()
    };
    assert_eq!(
        details.update(&before, Some(&now)),
        Err(UpdateError::ChangedMeanwhile(vec![ProjectField::Name]))
    );
    // Mit Kenntnis des neuen Stands geht es.
    assert_eq!(details.update(&now, Some(&now)).unwrap().len(), 1);
    // Haben beide dasselbe geschrieben, ist nichts zu tun.
    let same = Project {
        name: "Mein Name".to_owned(),
        ..before.clone()
    };
    assert_eq!(details.update(&before, Some(&same)), Ok(vec![]));
    assert_eq!(details.update(&before, None), Err(UpdateError::Deleted));
}

#[test]
fn rebase_keeps_own_input_and_takes_over_the_rest() {
    let before = Project::find(&history_with(PROJECT, &draft()), PROJECT).unwrap();
    let now = Project {
        name: "Anderer Name".to_owned(),
        location: "Andere Halle".to_owned(),
        period: Period::new(day("2027-02-01"), day("2027-02-03")).ok(),
        ..before.clone()
    };
    let mut edited = ProjectDraft::from(&before);
    edited.name = "Mein Name".to_owned();
    edited.rebase(&before, &now);

    assert_eq!(edited.name, "Mein Name");
    assert_eq!(edited.location, "Andere Halle");
    assert_eq!(edited.last, Some(day("2027-02-03")));
    // Danach wird nur noch der eigene Name geschrieben.
    let details = edited.check().unwrap();
    assert_eq!(details.update(&now, Some(&now)).unwrap().len(), 1);
}

fn any_draft() -> impl Strategy<Value = ProjectDraft> {
    // Jahre 1 bis 9999
    let days = -719_162..=2_932_896i32;
    (".{1,20}", ".{0,20}", days.clone(), days, ".{0,20}").prop_map(
        |(name, location, a, b, note): (String, String, i32, i32, String)| ProjectDraft {
            name,
            location,
            first: Some(Day::from_days_since_1970(a.min(b))),
            last: Some(Day::from_days_since_1970(a.max(b))),
            note,
        },
    )
}

proptest! {
    /// Egal was vorher dastand: Nach dem Speichern steht da, was eingegeben war.
    #[test]
    fn update_leads_to_the_entered_details(old in any_draft(), new in any_draft()) {
        prop_assume!(old.check().is_ok() && new.check().is_ok());
        let mut history = history_with(PROJECT, &old);
        let before = Project::find(&history, PROJECT).unwrap();
        let details = new.check().unwrap();
        let actions = details.update(&before, Some(&before)).unwrap();
        apply(&mut history, Project::object(PROJECT), actions);

        let expected = Project::find(&history_with(PROJECT, &new), PROJECT);
        prop_assert_eq!(Project::find(&history, PROJECT), expected);
    }
}

#[test]
fn resolved_projects_follow_decisions_and_deletions() {
    let mut history = history_with(PROJECT, &draft());
    for (project, name) in [(OTHER, "Sommerfest"), (Id::from_u128(3), "Gelöscht")] {
        let draft = ProjectDraft {
            name: name.to_owned(),
            ..draft()
        };
        let actions = draft.check().unwrap().create();
        apply(&mut history, Project::object(project), actions);
    }
    apply(
        &mut history,
        Project::object(Id::from_u128(3)),
        vec![Action::Delete],
    );
    // Zwei Personen benennen dasselbe Projekt gleichzeitig um, eine davon darf
    // Konflikte entscheiden.
    let admin = Id::from_u128(201);
    let object = Project::object(PROJECT);
    let renames =
        [(admin, "Von der Leitung", 2), (AUTHOR, "Neuer", 3)].map(|(author, name, time)| {
            let action = set(ProjectField::Name, text_value(name));
            let time = WallTime::from_unix_millis(time);
            let id = Id::from_u128(5_000 + author.as_u128());
            history
                .next_change(id, time, DEVICE, author, object, action)
                .unwrap()
        });
    for content in &renames {
        history.insert(Change {
            content: content.clone(),
            signature: None,
        });
    }
    let may_resolve = |change: &ChangeContent| change.author == admin;
    let mut decisions = crate::Decisions::default();
    let names = |decisions: &crate::Decisions| -> Vec<String> {
        let view = ConflictView::new(&history, decisions, &may_resolve);
        let projects = Project::all(&view.current());
        projects.into_iter().map(|project| project.name).collect()
    };
    // Ohne Konflikte gälte der neueste Stand.
    assert_eq!(Project::find(&history, PROJECT).unwrap().name, "Neuer");
    assert_eq!(names(&decisions), ["Sommerfest", "Von der Leitung"]);

    let view = ConflictView::new(&history, &decisions, &may_resolve);
    let choice = view
        .object(object)
        .unwrap()
        .answer(&crate::Answer::KeepUser(AUTHOR), admin)
        .unwrap()
        .remove(0);
    let time = WallTime::from_unix_millis(4);
    let decision = view.decide(choice, time, DEVICE, admin).unwrap();
    decisions.insert_confirmed(decision);
    assert_eq!(names(&decisions), ["Neuer", "Sommerfest"]);
}
