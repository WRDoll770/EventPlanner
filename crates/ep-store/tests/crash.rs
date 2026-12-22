//! Beendet einen schreibenden Prozess an zufälligen Stellen und prüft danach,
//! dass keine Gruppe von Änderungen nur teilweise gespeichert ist.
//!
//! Das prüft den Absturz der App, nicht den Ausfall des Stroms. Dort hängt es
//! zusätzlich davon ab, ob das Laufwerk Daten wirklich sofort sichert.

use std::{
    collections::BTreeSet,
    env,
    hash::{BuildHasher, RandomState},
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use ep_core::{
    Action, Change, ChangeContent, Field, History, Id, ObjectRef, Timestamp, Value, WallTime,
};
use ep_store::{Delivery, Store};
use tempfile::TempDir;

/// Ist die Variable gesetzt, ist dieser Prozess der, der beendet wird.
const DATABASE: &str = "EP_STORE_CRASH_DATABASE";
/// So oft wird mit einer neuen Datenbank angefangen.
const DATABASES: usize = 12;
/// So oft wird je Datenbank ein Prozess gestartet und beendet.
const KILLS: usize = 5;
/// Änderungen, die zusammen gespeichert werden.
const GROUP_SIZE: u128 = 20;

fn group(number: u128) -> Vec<Change> {
    (0..GROUP_SIZE)
        .map(|index| {
            let device = Id::from_u128(0xa);
            let time = WallTime::from_unix_millis(1_800_000_000_000);
            Change {
                content: ChangeContent {
                    timestamp: Timestamp::from_parts(time, 0, device),
                    id: Id::from_u128(number * GROUP_SIZE + index),
                    author: Id::from_u128(0xc),
                    object: ObjectRef {
                        project: Id::from_u128(1),
                        object: Id::from_u128(number),
                    },
                    action: Action::Set {
                        field: Field::new(format!("field{index}")),
                        value: Value::Text("x".repeat(200)),
                    },
                    seen: BTreeSet::new(),
                    seen_decisions: BTreeSet::new(),
                },
                signature: None,
            }
        })
        .collect()
}

/// Meldet dem Test, was nach `Ok` gesichert sein muss.
fn report(step: &str, number: u128) {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{step} {number}").unwrap();
    stdout.flush().unwrap();
}

/// Speichert Gruppen, bis der Prozess beendet wird. Jede zweite wird bestätigt.
async fn write_until_killed(path: &Path) {
    let store = Store::open(path).await.unwrap();
    let mut number = store.load().await.unwrap().state().len() as u128;
    loop {
        let changes = group(number);
        store.save(&changes, Delivery::Pending).await.unwrap();
        report("saved", number);
        if number.is_multiple_of(2) {
            store.save(&changes, Delivery::Confirmed).await.unwrap();
            report("confirmed", number);
        }
        number += 1;
    }
}

/// Startet einen Schreiber, beendet ihn und gibt seine Meldungen zurück.
///
/// Mit `after_first_save` läuft er mindestens, bis eine Gruppe gesichert ist.
/// Sonst kann es ihn auch beim Anlegen der Datenbank treffen.
fn run_and_kill(path: &Path, after_first_save: bool) -> Vec<String> {
    let mut child = Command::new(env::current_exe().unwrap())
        .env(DATABASE, path)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    // Liest nebenher, damit der Schreiber nie auf eine volle Leitung wartet.
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in stdout.lines() {
            sender.send(line.unwrap()).unwrap();
        }
    });

    let mut reports = Vec::new();
    if after_first_save {
        // Endet der Schreiber vorher, kommt nichts. Das fällt gleich auf.
        reports.extend(receiver.recv());
    }
    let random = RandomState::new().hash_one(path);
    thread::sleep(Duration::from_micros(random % 60_000));
    let ended_early = child.try_wait().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(ended_early, None, "Der Schreiber ist von selbst abgestürzt");
    reader.join().unwrap();
    reports.extend(receiver);
    reports
}

/// Vergleicht die Datenbank mit den Meldungen und gibt die Anzahl der
/// gespeicherten Gruppen zurück.
async fn check(path: &Path, reports: &[String]) -> usize {
    let store = Store::open(path).await.unwrap();
    let history = store.load().await.unwrap();
    let outbox: History = store.outbox().await.unwrap().into_iter().collect();
    store.close().await;

    let groups = history.state().len();
    let mut expected = History::default();
    let mut expected_outbox = History::default();
    for number in 0..groups as u128 {
        let changes = group(number);
        expected.extend(changes.clone());
        let first = changes[0].clone();
        let is_waiting = outbox.iter().any(|(content, _)| *content == first.content);
        let was_confirmed = reports.contains(&format!("confirmed {number}"));
        assert!(!(is_waiting && was_confirmed), "Bestätigung {number} fehlt");
        assert!(is_waiting || number.is_multiple_of(2), "Gruppe {number}");
        if is_waiting {
            expected_outbox.extend(changes);
        }
    }
    assert!(history == expected, "Eine Gruppe ist unvollständig");
    assert!(outbox == expected_outbox, "Der Postausgang passt nicht");

    let saved = reports.iter().filter(|r| r.starts_with("saved")).count();
    assert!(groups >= saved, "Gemeldet {saved}, gespeichert {groups}");
    groups
}

fn main() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    if let Some(path) = env::var_os(DATABASE) {
        runtime.block_on(write_until_killed(Path::new(&path)));
        return;
    }

    let mut total = 0;
    for _ in 0..DATABASES {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("event-planner.db");
        let mut reports = Vec::new();
        let mut groups = 0;
        for kill in 0..KILLS {
            reports.extend(run_and_kill(&path, kill > 0));
            groups = runtime.block_on(check(&path, &reports));
        }
        total += groups;
    }
    let kills = DATABASES * KILLS;
    println!("{kills} Abstürze, {total} Gruppen vollständig gespeichert");
}
