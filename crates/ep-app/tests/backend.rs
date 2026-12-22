//! Prüft Speichern und Laden der App ohne Fenster.

use std::fs;

use ep_app::Backend;
use ep_core::{Action, Field, History, Id, ObjectRef, Value};
use ep_json::{Answer, WriteRequest, decode};
use tempfile::TempDir;

const OBJECT: ObjectRef = ObjectRef {
    project: Id::from_u128(1),
    object: Id::from_u128(1),
};

fn name(text: &str) -> (ObjectRef, Action) {
    let action = Action::Set {
        field: Field::new("name"),
        value: Value::Text(text.to_owned()),
    };
    (OBJECT, action)
}

/// Der Stand, den die Oberfläche aus einer Antwort liest.
fn history(answer: &Answer) -> History {
    let entries = answer.entries.iter().map(|text| decode(text).unwrap());
    entries.map(|entry| entry.change).collect::<History>()
}

fn shown_name(answer: &Answer) -> Value {
    let history = history(answer);
    let state = history.object_state(OBJECT).unwrap();
    match &state.fields[&Field::new("name")].current.action {
        Action::Set { value, .. } => value.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn entries_are_there_after_a_restart() {
    let folder = TempDir::new().unwrap();
    let folder = folder.path().join("noch nicht da");
    let app = Backend::open(&folder).await.unwrap();
    let empty = app.load().await.unwrap();
    assert!(empty.entries.is_empty());
    let request = WriteRequest::new(&history(&empty), &[name("Gala"), name("Messe")]);
    let written = app.write(request).await.unwrap();
    assert!(written.done);
    drop(app);

    let app = Backend::open(&folder).await.unwrap();
    let loaded = app.load().await.unwrap();
    assert_eq!(loaded, written);
    // Beide Aktionen gelten, die zweite folgt auf die erste.
    assert_eq!(shown_name(&loaded), Value::Text("Messe".to_owned()));
    for text in &loaded.entries {
        assert!(!decode(text).unwrap().confirmed);
    }

    // Auch nach dem Neustart ist es dasselbe Gerät.
    let request = WriteRequest::new(&history(&loaded), &[name("Fest")]);
    let written = history(&app.write(request).await.unwrap());
    let devices: std::collections::BTreeSet<_> =
        written.iter().map(|(change, _)| change.device()).collect();
    assert_eq!(devices, [loaded.device.parse().unwrap()].into());
    assert!(
        written
            .iter()
            .all(|(change, _)| change.author.to_string() == loaded.author)
    );
}

#[tokio::test]
async fn outdated_view_must_decide_again() {
    let folder = TempDir::new().unwrap();
    let one = Backend::open(folder.path()).await.unwrap();
    let two = Backend::open(folder.path()).await.unwrap();
    let seen = history(&one.load().await.unwrap());
    let first = one.write(WriteRequest::new(&seen, &[name("Gala")])).await;
    assert!(first.unwrap().done);

    let second = two.write(WriteRequest::new(&seen, &[name("Messe")])).await;
    let second = second.unwrap();
    assert!(!second.done);
    assert_eq!(shown_name(&second), Value::Text("Gala".to_owned()));

    let again = WriteRequest::new(&history(&second), &[name("Messe")]);
    let again = two.write(again).await.unwrap();
    assert!(again.done);
    assert_eq!(shown_name(&again), Value::Text("Messe".to_owned()));
}

#[tokio::test]
async fn invalid_request_changes_nothing() {
    let folder = TempDir::new().unwrap();
    let app = Backend::open(folder.path()).await.unwrap();
    let request = WriteRequest::new(&History::default(), &[name("Gala")]);
    let text = serde_json::to_string(&request).unwrap();
    let broken = text.replace(&OBJECT.object.to_string(), "1");
    assert_ne!(broken, text);
    let error = app
        .write(serde_json::from_str(&broken).unwrap())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Ungültiges"), "{error}");
    assert!(app.load().await.unwrap().entries.is_empty());
}

#[tokio::test]
async fn damaged_files_are_reported() {
    let folder = TempDir::new().unwrap();
    fs::write(
        folder.path().join("event-planner.db"),
        "kaputt ".repeat(200),
    )
    .unwrap();
    let error = Backend::open(folder.path()).await.unwrap_err();
    assert!(error.to_string().contains("Datenbank"), "{error}");

    let blocked = folder.path().join("datei");
    fs::write(&blocked, "").unwrap();
    let error = Backend::open(&blocked).await.unwrap_err();
    assert!(error.to_string().contains("Ordner"), "{error}");
}
