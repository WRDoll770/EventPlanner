use proptest::prelude::*;

use super::*;
use crate::{Change, ProjectField, WallTime};

const GALA: Id = Id::from_u128(10);
const KIM: Id = Id::from_u128(1);

fn model(name: &str, number: u8) -> ProjectModel {
    ProjectModel {
        name: FileName::new(name).unwrap(),
        content: FileContent {
            hash: [number; 32],
            size: 5,
        },
    }
}

fn write(history: &mut History, actions: Actions) {
    for (object, action) in actions {
        let id = Id::from_u128(100 + history.iter().count() as u128);
        let now = WallTime::from_unix_millis(1);
        let content = history
            .next_change(id, now, KIM, KIM, object, action)
            .unwrap();
        history.insert(Change {
            content,
            signature: None,
        });
    }
}

/// Ein Projekt ohne Modell.
fn project() -> History {
    let mut history = History::default();
    let action = Action::Set {
        field: ProjectField::Name.to_field(),
        value: Value::Text("Gala".to_owned()),
    };
    write(&mut history, vec![(Project::object(GALA), action)]);
    history
}

fn give(history: &mut History, new: &ProjectModel) {
    let seen = ProjectModel::find(history, GALA);
    let actions = ProjectModel::replace(history, GALA, seen.as_ref(), Some(new)).unwrap();
    write(history, actions);
}

const START_POINT: (f64, f64) = (1.25, -0.5);

fn start() -> ModelStart {
    ModelStart {
        x: START_POINT.0,
        y: 0.0,
        z: START_POINT.1,
        yaw: 3.0,
        pitch: 0.1,
        mode: "walk".to_owned(),
    }
}

const PLACE: ModelPlacement = ModelPlacement {
    x: 1.0,
    y: 2.5,
    z: 0.0,
    turn: 90.0,
};

#[test]
fn model_is_given_replaced_and_removed() {
    let mut history = project();
    assert_eq!(ProjectModel::find(&history, GALA), None);
    let (hall, tent) = (model("Große Halle.glb", 1), model("Zelt.glb", 2));
    give(&mut history, &hall);
    assert_eq!(ProjectModel::find(&history, GALA), Some(hall.clone()));
    // Dasselbe noch einmal ist keine Änderung.
    assert_eq!(
        ProjectModel::replace(&history, GALA, None, Some(&hall)),
        Ok(Vec::new())
    );
    give(&mut history, &tent);
    assert_eq!(ProjectModel::find(&history, GALA), Some(tent.clone()));
    let actions = ProjectModel::replace(&history, GALA, Some(&tent), None).unwrap();
    write(&mut history, actions);
    assert_eq!(ProjectModel::find(&history, GALA), None);
}

#[test]
fn model_of_someone_else_is_not_replaced_silently() {
    let mut history = project();
    give(&mut history, &model("Halle.glb", 1));
    let changed = Err(UpdateError::ChangedMeanwhile(vec![ModelField::Model]));
    let new = model("Zelt.glb", 2);
    for seen in [None, Some(&model("Anders.glb", 3))] {
        for new in [None, Some(&new)] {
            // Wer keines sah und keines will, ändert auch nichts.
            if seen.is_some() || new.is_some() {
                assert_eq!(ProjectModel::replace(&history, GALA, seen, new), changed);
            }
        }
    }
}

#[test]
fn deleted_project_has_no_model() {
    let mut history = project();
    let hall = model("Halle.glb", 1);
    give(&mut history, &hall);
    write(&mut history, vec![(Project::object(GALA), Action::Delete)]);
    assert_eq!(ProjectModel::find(&history, GALA), None);
    assert_eq!(start().save(&history, GALA, hall.content), Vec::new());
    assert_eq!(
        ProjectModel::replace(&history, GALA, None, Some(&hall)),
        Err(UpdateError::Deleted)
    );
}

#[test]
fn start_and_placement_belong_to_one_model() {
    let mut history = project();
    let (hall, tent) = (model("Halle.glb", 1), model("Zelt.glb", 2));
    give(&mut history, &hall);
    for actions in [
        start().save(&history, GALA, hall.content),
        PLACE.save(&history, GALA, hall.content),
    ] {
        assert_eq!(actions.len(), 1);
        write(&mut history, actions);
    }
    assert_eq!(ModelStart::find(&history, GALA), Some(start()));
    assert_eq!(ModelPlacement::find(&history, GALA), Some(PLACE));
    assert_eq!(start().save(&history, GALA, hall.content), Vec::new());

    give(&mut history, &tent);
    assert_eq!(ModelStart::find(&history, GALA), None);
    assert_eq!(ModelPlacement::find(&history, GALA), None);
    // Wer noch das alte Modell offen hat, ändert am neuen nichts.
    assert_eq!(start().save(&history, GALA, hall.content), Vec::new());
    // Kommt das alte zurück, passt auch die alte Stelle wieder.
    give(&mut history, &hall);
    assert_eq!(ModelStart::find(&history, GALA), Some(start()));
}

#[test]
fn only_changes_of_a_project_itself_give_it_a_model() {
    let hall = model("Halle.glb", 1);
    let mut history = project();
    give(&mut history, &hall);
    let (change, _) = history
        .iter()
        .find(|(change, _)| ProjectModel::of_change(change).is_some())
        .unwrap();
    assert_eq!(ProjectModel::of_change(change), Some(hall));
    let mut other = change.clone();
    other.object.object = Id::from_u128(77);
    assert_eq!(ProjectModel::of_change(&other), None);
}

#[test]
fn damaged_values_count_as_missing() {
    let hash = "01".repeat(32);
    for wrong in [
        String::new(),
        "Halle.glb".to_owned(),
        hash.clone(),
        format!("{hash} 5"),
        format!("{hash} 5 "),
        format!("{hash} 05 Halle.glb"),
        format!("{hash} 5 a/b.glb"),
        format!("{hash} 5  Halle.glb"),
    ] {
        assert_eq!(ProjectModel::read(&Value::Text(wrong)), None);
    }
    for wrong in [
        "1 2 3 4 5",
        "1 2 3 4 NaN walk",
        "1 2 3 4 inf walk",
        "1 2 3 4 5 6 walk",
        "1 2 3 4 5 <b>",
        "1.0 2 3 4 5 walk",
    ] {
        assert_eq!(
            ModelStart::read(&Value::Text(format!("{hash} 5 {wrong}"))),
            None
        );
    }
    for wrong in ["1 2 3", "1 2 3 x", "1 2 3 4 5", "1 2 3 1e400"] {
        assert_eq!(
            ModelPlacement::read(&Value::Text(format!("{hash} 5 {wrong}"))),
            None
        );
    }
    assert_eq!(ProjectModel::read(&Value::Empty), None);
}

fn number() -> impl Strategy<Value = f64> {
    any::<f64>().prop_filter("endlich", |number| number.is_finite())
}

proptest! {
    #[test]
    fn values_come_back_as_written(
        name in "[^/\\\\\\p{C}]{1,40}",
        hash in any::<[u8; 32]>(),
        size in any::<u64>(),
        [x, y, z, yaw, pitch] in proptest::array::uniform5(number()),
    ) {
        let content = FileContent { hash, size };
        if let Ok(name) = FileName::new(&name) {
            let model = ProjectModel { name, content };
            prop_assert_eq!(ProjectModel::read(&text(&model)), Some(model));
        }
        let start = ModelStart { x, y, z, yaw, pitch, mode: "fly".to_owned() };
        let stored = text(&OfModel { model: content, note: start.clone() });
        prop_assert_eq!(ModelStart::read(&stored), Some(start));
        let placement = ModelPlacement { x, y, z, turn: yaw };
        let stored = text(&OfModel { model: content, note: placement });
        prop_assert_eq!(ModelPlacement::read(&stored), Some(placement));
    }
}
