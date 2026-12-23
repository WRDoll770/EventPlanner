//! Prüft den Speicher von außen, mit einer echten Datei.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use ep_core::{
    Action, Change, ChangeContent, Entry, Field, History, Id, ObjectRef, Signature, Timestamp,
    Value, WallTime,
};
use ep_store::{Delivery, Snapshot, Store, StoreError, needs_migration, snapshot};
use proptest::{collection::vec, prelude::*};
use sqlx::{AssertSqlSafe, Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tempfile::TempDir;

const DEVICE: Id = Id::from_u128(0xa);

fn database(directory: &TempDir) -> PathBuf {
    directory.path().join("event-planner.db")
}

fn change(id: u128, value: Value) -> Change {
    Change {
        content: ChangeContent {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(1), 0, DEVICE),
            id: Id::from_u128(id),
            author: Id::from_u128(0xc),
            object: ObjectRef {
                project: Id::from_u128(1),
                object: Id::from_u128(2),
            },
            action: Action::Set {
                field: Field::new("title"),
                value,
            },
            seen: [Id::from_u128(7), Id::from_u128(8)].into(),
            seen_decisions: [Id::from_u128(9)].into(),
        },
        signature: None,
    }
}

fn text(id: u128, value: &str) -> Change {
    change(id, Value::Text(value.into()))
}

/// Führt SQL an der App vorbei aus, zum Beispiel um etwas zu beschädigen.
async fn execute(path: &Path, sql: &str) {
    let options = SqliteConnectOptions::new().filename(path);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
}

#[tokio::test]
async fn new_change_is_in_history_and_outbox_after_reopening() {
    let directory = TempDir::new().unwrap();
    let changes = [text(2, "zwei"), text(1, "eins")];
    let store = Store::open(database(&directory)).await.unwrap();
    store.save(&changes, Delivery::Pending).await.unwrap();
    store.close().await;

    let store = Store::open(database(&directory)).await.unwrap();
    assert_eq!(
        store.load().await.unwrap(),
        changes.iter().cloned().collect()
    );
    assert_eq!(store.outbox().await.unwrap(), changes);
}

#[tokio::test]
async fn confirmed_change_leaves_the_outbox_for_good() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(database(&directory)).await.unwrap();
    let (first, second) = (text(1, "eins"), text(2, "zwei"));
    let both = [first.clone(), second.clone()];
    store.save(&both, Delivery::Pending).await.unwrap();

    let confirmed = std::slice::from_ref(&first);
    store.save(confirmed, Delivery::Confirmed).await.unwrap();
    assert_eq!(store.outbox().await.unwrap(), std::slice::from_ref(&second));

    store.save(&both, Delivery::Pending).await.unwrap();
    assert_eq!(store.outbox().await.unwrap(), [second]);
    assert_eq!(store.load().await.unwrap(), both.into_iter().collect());
}

#[tokio::test]
async fn confirming_one_of_two_changes_with_the_same_id_keeps_the_other_pending() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(database(&directory)).await.unwrap();
    // Wahr und 1 sind für SQLite dieselbe Zahl, für die App nicht.
    let (first, second) = (change(1, Value::Bool(true)), change(1, Value::Integer(1)));
    let both = [first.clone(), second.clone()];
    store.save(&both, Delivery::Pending).await.unwrap();
    store.save(&[first], Delivery::Confirmed).await.unwrap();

    assert_eq!(store.outbox().await.unwrap(), [second]);
    assert_eq!(store.load().await.unwrap(), both.into_iter().collect());
}

#[tokio::test]
async fn two_writers_save_the_same_change_only_once() {
    let directory = TempDir::new().unwrap();
    let a = Store::open(database(&directory)).await.unwrap();
    let b = Store::open(database(&directory)).await.unwrap();
    for id in 0..20 {
        let changes = [text(id, "x")];
        let (saved_a, saved_b) = tokio::join!(
            a.save(&changes, Delivery::Pending),
            b.save(&changes, Delivery::Pending)
        );
        saved_a.unwrap();
        saved_b.unwrap();
    }
    assert_eq!(a.outbox().await.unwrap().len(), 20);
}

/// Auf langsamen Laufwerken kann es dauern, bis alle anderen fertig sind.
#[tokio::test]
async fn saving_waits_for_a_slow_writer_instead_of_failing() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(database(&directory)).await.unwrap();
    let options = SqliteConnectOptions::new().filename(database(&directory));
    let mut slow = SqliteConnection::connect_with(&options).await.unwrap();
    let transaction = slow.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let release = async {
        // Länger als die 5 Sekunden, die `sqlx` von sich aus wartet.
        tokio::time::sleep(Duration::from_secs(7)).await;
        transaction.rollback().await.unwrap();
    };
    let changes = [text(1, "x")];
    let (saved, ()) = tokio::join!(store.save(&changes, Delivery::Pending), release);
    saved.unwrap();
}

#[tokio::test]
async fn failed_save_keeps_nothing_of_the_group() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(database(&directory)).await.unwrap();
    store
        .save(&[text(1, "alt")], Delivery::Pending)
        .await
        .unwrap();
    execute(
        &database(&directory),
        "CREATE TRIGGER fail BEFORE INSERT ON changes WHEN NEW.value = 'x'
         BEGIN SELECT RAISE(ABORT, 'absichtlich'); END",
    )
    .await;

    let group = [text(2, "geht"), text(3, "x")];
    let result = store.save(&group, Delivery::Pending).await;
    assert!(matches!(result, Err(StoreError::Database(_))));
    assert_eq!(store.outbox().await.unwrap(), [text(1, "alt")]);
}

#[tokio::test]
async fn damaged_change_is_reported_and_not_skipped() {
    for (column, damaged) in [
        ("id", "x'00'"),
        ("timestamp", "x'00'"),
        ("seen", "zeroblob(17)"),
        ("seen_decisions", "zeroblob(17)"),
        ("action", "99"),
        ("value", "x'00'"),
        ("value", "NULL"),
        ("field", "NULL"),
    ] {
        let directory = TempDir::new().unwrap();
        let store = Store::open(database(&directory)).await.unwrap();
        store
            .save(&[text(1, "x"), text(2, "x")], Delivery::Pending)
            .await
            .unwrap();
        let sql = format!("UPDATE changes SET {column} = {damaged} WHERE number = 2");
        execute(&database(&directory), &sql).await;

        for error in [
            store.load().await.unwrap_err(),
            store.outbox().await.unwrap_err(),
        ] {
            let StoreError::Damaged {
                number, column: c, ..
            } = error
            else {
                panic!("{column}: {error:?}");
            };
            assert_eq!((number, c), (2, column));
        }
    }
}

#[tokio::test]
async fn database_of_a_newer_app_is_refused() {
    let directory = TempDir::new().unwrap();
    let path = database(&directory);
    let store = Store::open(&path).await.unwrap();
    store
        .save(&[text(1, "x")], Delivery::Pending)
        .await
        .unwrap();
    store.close().await;
    execute(&path, "PRAGMA user_version = 1000").await;

    let error = Store::open(&path).await.unwrap_err();
    assert!(matches!(error, StoreError::NewerSchema { found: 1000, .. }));
}

/// Wenige Kennungen, damit Wiederholungen oft vorkommen, und dazu Werte vom
/// Rand des Erlaubten.
fn any_change() -> impl Strategy<Value = Change> {
    let any_id = prop_oneof![
        4 => (0..4u128).prop_map(Id::from_u128),
        1 => any::<u128>().prop_map(Id::from_u128),
    ];
    let value = prop_oneof![
        Just(Value::Empty),
        any::<bool>().prop_map(Value::Bool),
        prop_oneof![0..2i64, any::<i64>()].prop_map(Value::Integer),
        any::<String>().prop_map(Value::Text),
        any_id.clone().prop_map(Value::Id),
    ];
    let action = prop_oneof![
        5 => (any::<String>(), value).prop_map(|(field, value)| Action::Set {
            field: Field::new(field),
            value,
        }),
        1 => Just(Action::Delete),
        1 => Just(Action::Restore),
    ];
    let timestamp = (
        prop_oneof![0..3u64, any::<u64>(), Just(u64::MAX)],
        any::<u32>(),
        any_id.clone(),
    )
        .prop_map(|(millis, counter, device)| {
            Timestamp::from_parts(WallTime::from_unix_millis(millis), counter, device)
        });
    let object = (any_id.clone(), any_id.clone())
        .prop_map(|(project, object)| ObjectRef { project, object });
    let seen = prop::collection::btree_set(any_id.clone(), 0..4);
    let seen = (seen.clone(), seen);
    (timestamp, any_id.clone(), any_id, object, action, seen).prop_map(
        |(timestamp, id, author, object, action, (seen, seen_decisions))| Change {
            content: ChangeContent {
                timestamp,
                id,
                author,
                object,
                action,
                seen,
                seen_decisions,
            },
            signature: None,
        },
    )
}

#[tokio::test]
async fn check_succeeds_until_the_table_is_missing() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(database(&directory)).await.unwrap();
    store.check().await.unwrap();
    store
        .save(&[text(1, "eins")], Delivery::Confirmed)
        .await
        .unwrap();
    store.check().await.unwrap();

    execute(&database(&directory), "DROP TABLE changes").await;
    assert!(matches!(store.check().await, Err(StoreError::Database(_))));
}

/// Speichervorgänge, in denen dieselben Änderungen mehrfach vorkommen, mit und
/// ohne Unterschrift.
fn any_saves() -> impl Strategy<Value = Vec<(Vec<Change>, Delivery)>> {
    vec(any_change(), 1..8).prop_flat_map(|changes| {
        let signature = prop::option::of(vec(0..3u8, 0..3).prop_map(Signature::from_bytes));
        let repeated =
            (prop::sample::select(changes), signature).prop_map(|(change, signature)| Change {
                signature,
                ..change
            });
        let delivery = prop_oneof![
            3 => Just(Delivery::Pending),
            1 => Just(Delivery::Confirmed),
        ];
        vec((vec(repeated, 0..6), delivery), 0..6)
    })
}

proptest! {
    // Jeder Fall legt eine echte Datei an, deshalb weniger als üblich.
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn stored_history_equals_the_one_in_memory(saves in any_saves()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let directory = TempDir::new().unwrap();
            let store = Store::open(database(&directory)).await.unwrap();
            let mut expected = History::default();
            let mut order: Vec<ChangeContent> = Vec::new();
            let mut confirmed: Vec<ChangeContent> = Vec::new();
            for (changes, delivery) in saves {
                store.save(&changes, delivery).await.unwrap();
                for change in changes {
                    if !order.contains(&change.content) {
                        order.push(change.content.clone());
                    }
                    if delivery == Delivery::Confirmed {
                        confirmed.push(change.content.clone());
                    }
                    expected.insert(change);
                }
            }

            let loaded = store.load().await.unwrap();
            prop_assert_eq!(loaded.state(), expected.state());
            prop_assert_eq!(&loaded, &expected);

            order.retain(|content| !confirmed.contains(content));
            let outbox = store.outbox().await.unwrap();
            let waiting: Vec<_> = outbox.iter().map(|c| c.content.clone()).collect();
            prop_assert_eq!(waiting, order);
            store.close().await;
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn snapshot_copies_an_open_database_without_replacing_anything() {
    let directory = TempDir::new().unwrap();
    let target = directory.path().join("copy.db");
    let store = Store::open(database(&directory)).await.unwrap();
    let (first, second) = ([text(1, "eins")], [text(2, "zwei")]);
    store.save(&first, Delivery::Confirmed).await.unwrap();
    store.save(&second, Delivery::Pending).await.unwrap();

    snapshot(&database(&directory), &target).await.unwrap();
    store
        .save(&[text(3, "danach")], Delivery::Pending)
        .await
        .unwrap();
    assert!(!needs_migration(&target).await.unwrap());
    let copy = Store::open(&target).await.unwrap();
    copy.check_everything().await.unwrap();
    assert_eq!(copy.load().await.unwrap().iter().count(), 2);
    assert_eq!(copy.outbox().await.unwrap(), second);
    copy.close().await;

    let before = std::fs::read(&target).unwrap();
    assert!(snapshot(&database(&directory), &target).await.is_err());
    assert_eq!(std::fs::read(&target).unwrap(), before);

    let missing = directory.path().join("missing.db");
    let target = directory.path().join("other.db");
    assert!(snapshot(&missing, &target).await.is_err());
    assert!(needs_migration(&missing).await.is_err());
    assert!(!missing.exists());
}

#[tokio::test]
async fn full_check_finds_unreadable_changes_and_damaged_pages() {
    let directory = TempDir::new().unwrap();
    let path = database(&directory);
    let store = Store::open(&path).await.unwrap();
    let changes: Vec<_> = (1..=500).map(|id| text(id, "Wert")).collect();
    store.save(&changes, Delivery::Confirmed).await.unwrap();
    store.check_everything().await.unwrap();
    execute(&path, "UPDATE changes SET action = 99 WHERE number = 400").await;
    assert!(matches!(
        store.check_everything().await,
        Err(StoreError::Damaged { number: 400, .. })
    ));
    store.close().await;

    // Der Index passt nicht mehr zur Tabelle.
    let options = SqliteConnectOptions::new().filename(&path);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    let page: i64 =
        sqlx::query_scalar("SELECT rootpage FROM sqlite_master WHERE name = 'changes_by_object'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    connection.close().await.unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    let start = (page as usize - 1) * 4096;
    bytes[start..start + 4096].fill(0);
    std::fs::write(&path, bytes).unwrap();
    let store = Store::open(&path).await.unwrap();
    assert!(matches!(
        store.check_everything().await,
        Err(StoreError::Corrupt { .. } | StoreError::Database(_))
    ));
}

#[tokio::test]
async fn write_is_based_on_the_latest_state_and_all_or_nothing() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(database(&directory)).await.unwrap();
    store
        .save(&[text(1, "eins")], Delivery::Confirmed)
        .await
        .unwrap();

    let refused = store
        .save_planned(|_| Err::<Vec<Entry>, _>("nein"))
        .await
        .unwrap();
    assert_eq!(refused, Err("nein"));
    assert_eq!(store.load().await.unwrap().iter().count(), 1);

    let written = store
        .save_planned(|state| {
            assert_eq!(state.history.iter().count(), 1);
            let new = [text(2, "zwei"), text(3, "drei")];
            Ok::<_, ()>(new.map(|change| Entry::Change(change.content)).into())
        })
        .await
        .unwrap();
    assert_eq!(written, Ok(()));
    let waiting = store.outbox().await.unwrap();
    assert_eq!(waiting, [text(2, "zwei"), text(3, "drei")]);
    assert_eq!(store.load().await.unwrap().iter().count(), 3);
}

/// Zwei gleichzeitig laufende Apps dürfen sich nicht überholen.
#[tokio::test(flavor = "multi_thread")]
async fn parallel_writes_see_each_other() {
    let directory = TempDir::new().unwrap();
    let mut tasks = Vec::new();
    for task in 0..4_u128 {
        let store = Store::open(database(&directory)).await.unwrap();
        tasks.push(tokio::spawn(async move {
            for round in 0..5 {
                let plan = |state: &Snapshot| {
                    let count = state.history.iter().count();
                    let change = text(task * 100 + round, &count.to_string());
                    Ok::<_, ()>(vec![Entry::Change(change.content)])
                };
                store.save_planned(plan).await.unwrap().unwrap();
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let store = Store::open(database(&directory)).await.unwrap();
    // Jeder Schreiber hat eine andere Zahl vorgefunden, keiner einen alten Stand.
    let found: std::collections::BTreeSet<_> = store
        .outbox()
        .await
        .unwrap()
        .into_iter()
        .map(|change| match change.content.action {
            Action::Set {
                value: Value::Text(count),
                ..
            } => count.parse::<usize>().unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(found, (0..20).collect());
}

/// Schließen mehrere Verbindungen im selben Moment, räumt SQLite nicht auf.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn only_the_database_itself_is_left_after_closing() {
    let directories: Vec<_> = (0..64).map(|_| TempDir::new().unwrap()).collect();
    let rounds = directories.iter().map(|directory| {
        let path = database(directory);
        tokio::spawn(async move {
            let store = Store::open(path).await.unwrap();
            store.check_everything().await.unwrap();
            store.close().await;
        })
    });
    for round in rounds.collect::<Vec<_>>() {
        round.await.unwrap();
    }
    for directory in &directories {
        let files = std::fs::read_dir(directory.path()).unwrap();
        let paths: Vec<_> = files.map(|entry| entry.unwrap().path()).collect();
        assert_eq!(paths, [database(directory)]);
    }
}
