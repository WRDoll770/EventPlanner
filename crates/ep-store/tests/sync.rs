//! Prüft, was der Abgleich speichert, am Server und am Gerät.

use std::{collections::BTreeSet, time::Duration};

use ep_core::{
    Accepted, Action, Change, ChangeContent, Choice, Confirmation, Day, Decision, Entry, Field,
    FileContent, FileName, FileNode, HiddenBooking, Id, Known, NotAccepted, ObjectRef, Period,
    Permission, Place, Plugin, PluginField, Refusal, Scope, Signature, Term, Timestamp, Value,
    WallTime,
};
use ep_store::{Delivery, MainServer, Store, StoreError};
use tempfile::TempDir;

const DEVICE: Id = Id::from_u128(0xa);
const KIM: Id = Id::from_u128(0x10);
const ALEX: Id = Id::from_u128(0x20);
const CASE: ObjectRef = ObjectRef {
    project: Id::from_u128(1),
    object: Id::from_u128(2),
};
/// Später als alles, was ein Test schreibt, außer absichtlich falschen Zeiten.
const NOW: WallTime = WallTime::from_unix_millis(1_000);

async fn open(directory: &TempDir, name: &str) -> Store {
    Store::open(directory.path().join(name)).await.unwrap()
}

fn stamp(millis: u64) -> Timestamp {
    Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, DEVICE)
}

fn change(id: u128, millis: u64) -> ChangeContent {
    ChangeContent {
        timestamp: stamp(millis),
        id: Id::from_u128(id),
        author: KIM,
        object: CASE,
        action: Action::Set {
            field: Field::new("title"),
            value: Value::Integer(id as i64),
        },
        seen: BTreeSet::new(),
        seen_decisions: BTreeSet::new(),
    }
}

fn decision(millis: u64, scope: Scope) -> Decision {
    Decision {
        timestamp: stamp(millis),
        author: KIM,
        choice: Choice {
            conflict: Id::from_u128(7),
            object: CASE,
            scope,
            contenders: [Id::from_u128(1), Id::from_u128(2)].into(),
            keep: Id::from_u128(1),
        },
    }
}

async fn write(store: &Store, content: &ChangeContent) {
    let change = Change {
        content: content.clone(),
        signature: None,
    };
    store.save(&[change], Delivery::Pending).await.unwrap();
}

/// Nimmt alles an, außer Kennungen ab 100.
fn judge(entry: Entry, known: Known<'_>) -> Result<Accepted, NotAccepted> {
    if matches!(&entry, Entry::Change(change) if change.id >= Id::from_u128(100)) {
        return Err(Refusal::Outdated.into());
    }
    let written_at = entry.timestamp();
    let timestamp = written_at.settle(NOW, None, known.latest)?;
    Ok(Accepted {
        may_resolve: entry.timestamp().time() == WallTime::from_unix_millis(5),
        entry: entry.with_timestamp(timestamp),
        written_at,
    })
}

async fn accept(server: &Store, entries: &[Entry]) -> Vec<Result<Confirmation, NotAccepted>> {
    let signed: Vec<_> = entries
        .iter()
        .map(|entry| (entry.clone(), Signature::from_bytes([1])))
        .collect();
    let sign = |_: &Accepted, _: &Signature, place: Place| {
        Signature::from_bytes(place.number.to_be_bytes())
    };
    // Alle Teile der Nummer müssen das Speichern überstehen.
    let term = Term {
        promotions: 1,
        revision: 2,
    };
    server
        .accept(&signed, term, &judge, &|_| false, &sign)
        .await
        .unwrap()
}

async fn confirmed(server: &Store, entries: &[Entry]) -> Vec<Confirmation> {
    let outcomes = accept(server, entries).await;
    outcomes.into_iter().map(Result::unwrap).collect()
}

#[tokio::test]
async fn server_numbers_without_gaps_and_repeats_the_same_confirmation() {
    let directory = TempDir::new().unwrap();
    let server = open(&directory, "server.db").await;
    let entries = [
        Entry::Change(change(1, 5)),
        Entry::Change(change(100, 6)),
        Entry::Decision(decision(7, Scope::Deletion)),
        Entry::Change(change(2, 8)),
    ];
    let first = accept(&server, &entries).await;
    let numbers: Vec<_> = first
        .iter()
        .map(|outcome| outcome.as_ref().ok().map(|c| c.place.number))
        .collect();
    assert_eq!(numbers, [Some(1), None, Some(2), Some(3)]);
    assert_eq!(first[1], Err(Refusal::Outdated.into()));

    assert_eq!(accept(&server, &entries).await, first);
    server.close().await;
    let server = open(&directory, "server.db").await;
    let stored = server.confirmations_after(0, 10).await.unwrap();
    assert_eq!(stored, first.into_iter().flatten().collect::<Vec<_>>());
    assert_eq!(
        server.confirmations_after(1, 1).await.unwrap(),
        stored[1..2]
    );
    assert_eq!(
        server.last_confirmation().await.unwrap().as_ref(),
        stored.last()
    );
}

#[tokio::test]
async fn id_used_twice_is_refused_and_the_first_change_stays() {
    let directory = TempDir::new().unwrap();
    let server = open(&directory, "server.db").await;
    confirmed(&server, &[Entry::Change(change(1, 5))]).await;
    let outcome = accept(&server, &[Entry::Change(change(1, 6))]).await;
    assert_eq!(outcome, [Err(Refusal::DuplicateId.into())]);
    assert_eq!(server.load().await.unwrap().iter().count(), 1);
}

#[tokio::test]
async fn confirmation_empties_the_outbox_and_corrects_the_time() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let from_future = change(1, 9_000);
    let chosen = decision(9_001, Scope::Field(Field::new("title")));
    write(&device, &from_future).await;
    device.save_decision(&chosen).await.unwrap();
    device.save_decision(&chosen).await.unwrap();
    let outgoing = device.outgoing(KIM, DEVICE).await.unwrap();
    assert_eq!(
        outgoing,
        [Entry::Change(from_future.clone()), Entry::Decision(chosen)]
    );
    assert_eq!(device.snapshot().await.unwrap().pending_decisions.len(), 1);

    let confirmations = confirmed(&server, &outgoing).await;
    // Auch doppelt darf eine Bestätigung ankommen.
    for _ in 0..2 {
        device.confirm(&confirmations).await.unwrap();
        // Die App kann noch die alte Fassung haben und erneut speichern.
        write(&device, &from_future).await;
        assert_eq!(device.outgoing(KIM, DEVICE).await.unwrap(), []);
        assert_eq!(device.outbox().await.unwrap(), []);
        let snapshot = device.snapshot().await.unwrap();
        assert_eq!(snapshot, server.snapshot().await.unwrap());
        assert_eq!(snapshot.history.latest_timestamp().unwrap().time(), NOW);
        assert_eq!(snapshot.decisions.iter().count(), 1);
        assert_eq!(snapshot.pending_decisions, []);
    }
    let copy = device.confirmations_after(0, 10).await.unwrap();
    assert_eq!(copy, confirmations);
}

#[tokio::test]
async fn devices_learn_who_may_resolve_conflicts() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let entries = [Entry::Change(change(1, 5)), Entry::Change(change(2, 6))];
    device
        .confirm(&confirmed(&server, &entries).await)
        .await
        .unwrap();
    let snapshot = device.snapshot().await.unwrap();
    assert_eq!(snapshot.may_resolve, [Id::from_u128(1)].into());
}

#[tokio::test]
async fn only_own_entries_of_the_signed_in_person_are_sent_in_order() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    let (late, early) = (change(1, 9), change(2, 3));
    let mut by_alex = change(3, 4);
    by_alex.author = ALEX;
    let mut from_elsewhere = change(4, 5);
    from_elsewhere.timestamp = Timestamp::from_parts(NOW, 0, Id::from_u128(0xb));
    for content in [&late, &early, &by_alex, &from_elsewhere] {
        write(&store, content).await;
    }
    let decision = decision(5, Scope::Deletion);
    store.save_decision(&decision).await.unwrap();
    assert_eq!(
        store.outgoing(KIM, DEVICE).await.unwrap(),
        [
            Entry::Change(early),
            Entry::Decision(decision),
            Entry::Change(late)
        ]
    );
    assert_eq!(
        store.outgoing(ALEX, DEVICE).await.unwrap(),
        [Entry::Change(by_alex)]
    );
}

/// Eine neue Datei darf den Hauptserver erst nach ihrem Inhalt erreichen.
#[tokio::test]
async fn files_wait_until_the_main_server_has_their_content() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    let content = FileContent {
        hash: [7; 32],
        size: 5,
    };
    let name = FileName::new("Plan.pdf").unwrap();
    let file = FileNode::object(Id::from_u128(1), Id::from_u128(77));
    let actions = FileNode::create_file(&name, None, content);
    let mut of_file: Vec<_> = (10..)
        .zip(actions)
        .map(|(id, action)| ChangeContent {
            object: file,
            action,
            ..change(id, id as u64)
        })
        .collect();
    // Später noch gelöscht. Auch das wartet.
    of_file.push(ChangeContent {
        object: file,
        action: Action::Delete,
        ..change(20, 20)
    });
    let other = change(30, 30);
    store.add_new_content(content).await.unwrap();
    for content in of_file.iter().chain([&other]) {
        write(&store, content).await;
    }
    let mut choice = decision(40, Scope::Deletion);
    choice.choice.object = file;
    store.save_decision(&choice).await.unwrap();
    store.close().await;

    let store = open(&directory, "device.db").await;
    let outgoing = async || store.outgoing(KIM, DEVICE).await.unwrap();
    assert_eq!(outgoing().await, [Entry::Change(other)]);
    assert_eq!(store.outbox().await.unwrap().len(), of_file.len() + 1);
    assert_eq!(store.file_objects().await.unwrap(), [(file, false)].into());

    let mut saved = store.saved();
    saved.borrow_and_update();
    store.remove_new_content(content).await.unwrap();
    assert!(saved.has_changed().unwrap());
    assert_eq!(outgoing().await.len(), of_file.len() + 2);
}

/// Löschen lässt der Hauptserver nur eine Version, die er kennt.
#[tokio::test]
async fn deleting_a_foreign_version_waits_for_it() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    let plugin = Plugin::object(Id::from_u128(60));
    let version = |id, author, value, seen: &[u128]| ChangeContent {
        author,
        object: plugin,
        action: Action::Set {
            field: Field::new("plugin.version.1.0"),
            value,
        },
        seen: seen.iter().copied().map(Id::from_u128).collect(),
        ..change(id, id as u64)
    };
    let added = version(1, ALEX, Value::Text("1.0".to_owned()), &[]);
    let added = Change {
        content: ChangeContent {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(1), 0, Id::from_u128(0xb)),
            ..added
        },
        signature: None,
    };
    let saved = store.save_foreign(std::slice::from_ref(&added), |_| [0; 32]);
    saved.await.unwrap();
    let deleted = version(2, KIM, Value::Empty, &[1]);
    write(&store, &deleted).await;
    let renamed = ChangeContent {
        action: Action::Set {
            field: PluginField::Title.to_field(),
            value: Value::Text("Farben".to_owned()),
        },
        ..version(3, KIM, Value::Empty, &[1])
    };
    write(&store, &renamed).await;
    let outgoing = async || store.outgoing(KIM, DEVICE).await.unwrap();
    assert_eq!(outgoing().await, [Entry::Change(renamed.clone())]);
    assert_eq!(store.outbox().await.unwrap().len(), 3);

    store.save(&[added], Delivery::Confirmed).await.unwrap();
    let both = [deleted, renamed].map(Entry::Change);
    assert_eq!(outgoing().await, both);
}

/// Sonst zeigte ein früherer PC Dateien, die seine Person nicht sehen darf.
#[tokio::test]
async fn pc_remembers_changes_of_others_until_none_is_left() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    assert!(!store.has_collected().await.unwrap());
    for _ in 0..2 {
        store.start_collecting().await.unwrap();
    }
    let foreign = Change {
        content: ChangeContent {
            author: ALEX,
            ..change(1, 1)
        },
        signature: None,
    };
    let saved = store.save_foreign(std::slice::from_ref(&foreign), |_| [0; 32]);
    saved.await.unwrap();
    write(&store, &change(2, 2)).await;
    store.finish_collecting(KIM).await.unwrap();
    store.close().await;

    let store = open(&directory, "device.db").await;
    assert!(store.has_collected().await.unwrap());
    let removed = store.remove_refused_foreign(&foreign.content);
    removed.await.unwrap();
    // Eigenes darf die Person immer sehen.
    store.finish_collecting(KIM).await.unwrap();
    assert!(!store.has_collected().await.unwrap());
}

/// Käme die Löschung zuerst an, hielte der Hauptserver die Kennung für vergeben und lehnte
/// die Datei ab.
#[tokio::test]
async fn changes_wait_for_files_another_device_still_has_to_send() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    let server = open(&directory, "server.db").await;
    let (theirs, ours) = [77, 78]
        .map(|object| FileNode::object(Id::from_u128(1), Id::from_u128(object)))
        .into();
    let create = |object: ObjectRef, first: u64| {
        let content = FileContent {
            hash: [7; 32],
            size: 5,
        };
        let name = FileName::new("Plan.pdf").unwrap();
        let actions = FileNode::create_file(&name, None, content);
        let changes = (first..)
            .zip(actions)
            .map(move |(id, action)| ChangeContent {
                object,
                action,
                ..change(u128::from(id), id)
            });
        changes.collect::<Vec<_>>()
    };
    let elsewhere = |content: ChangeContent| ChangeContent {
        timestamp: Timestamp::from_parts(content.timestamp.time(), 0, Id::from_u128(0xb)),
        author: ALEX,
        ..content
    };
    let delete = |object, id: u64| ChangeContent {
        object,
        action: Action::Delete,
        ..change(u128::from(id), id)
    };
    let their_file: Vec<_> = create(theirs, 10).into_iter().map(elsewhere).collect();
    let mut foreign = their_file.clone();
    foreign.push(elsewhere(delete(ours, 40)));
    let foreign: Vec<_> = foreign
        .into_iter()
        .map(|content| Change {
            content,
            signature: Some(Signature::from_bytes([1])),
        })
        .collect();
    store.save_foreign(&foreign, |_| [0; 32]).await.unwrap();
    let own = create(ours, 20);
    let deleted = delete(theirs, 30);
    for content in own.iter().chain([&deleted]) {
        write(&store, content).await;
    }

    // Auf das Eigene wartet nichts, auch wenn andere damit schon etwas getan haben.
    let mut expected: Vec<_> = own.into_iter().map(Entry::Change).collect();
    assert_eq!(store.outgoing(KIM, DEVICE).await.unwrap(), expected);
    let their_file: Vec<_> = their_file.into_iter().map(Entry::Change).collect();
    let answers = confirmed(&server, &their_file).await;
    store.confirm(&answers).await.unwrap();
    expected.push(Entry::Change(deleted));
    assert_eq!(store.outgoing(KIM, DEVICE).await.unwrap(), expected);
}

#[tokio::test]
async fn refused_entries_stay_visible_until_the_person_discards_them() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    let refused = [
        (
            Entry::Change(change(1, 5)),
            Refusal::MissingPermission(Permission::EditProjects),
        ),
        (
            Entry::Decision(decision(6, Scope::Deletion)),
            Refusal::AlreadyDecided,
        ),
    ];
    write(&store, &change(1, 5)).await;
    write(&store, &change(2, 7)).await;
    store
        .save_decision(&decision(6, Scope::Deletion))
        .await
        .unwrap();
    for (entry, reason) in &refused {
        store.refuse(entry, *reason).await.unwrap();
    }
    store.close().await;

    let store = open(&directory, "device.db").await;
    assert_eq!(store.refused().await.unwrap(), refused);
    assert_eq!(
        store.outgoing(KIM, DEVICE).await.unwrap(),
        [Entry::Change(change(2, 7))]
    );
    assert_eq!(store.outbox().await.unwrap().len(), 1);
    let snapshot = store.snapshot().await.unwrap();
    assert_eq!(snapshot.history.iter().count(), 1);
    assert_eq!(snapshot.pending_decisions, []);

    // Was nicht abgelehnt ist, lässt sich so nicht löschen.
    let waiting = Entry::Change(change(2, 7));
    store.discard_refused(&waiting).await.unwrap();
    for (entry, _) in &refused {
        store.discard_refused(entry).await.unwrap();
    }
    assert_eq!(store.refused().await.unwrap(), []);
    assert_eq!(store.outgoing(KIM, DEVICE).await.unwrap(), [waiting]);
}

#[tokio::test]
async fn only_unconfirmed_decisions_can_be_discarded() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let (sent, waiting) = (decision(5, Scope::Deletion), decision(6, Scope::Deletion));
    device.save_decision(&sent).await.unwrap();
    let confirmations = confirmed(&server, &[Entry::Decision(sent.clone())]).await;
    device.confirm(&confirmations).await.unwrap();
    device.save_decision(&waiting).await.unwrap();

    device.discard_decision(&sent).await.unwrap();
    device.discard_decision(&waiting).await.unwrap();
    let state = device.snapshot().await.unwrap();
    assert_eq!(state.decisions.iter().collect::<Vec<_>>(), [&sent]);
    assert_eq!(state.pending_decisions, []);
}

#[tokio::test]
async fn history_of_objects_has_everything_but_refused_changes() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let elsewhere = |id, project, object| ChangeContent {
        object: ObjectRef {
            project: Id::from_u128(project),
            object: Id::from_u128(object),
        },
        ..change(id, id as u64)
    };
    let confirmations = confirmed(&server, &[Entry::Change(change(1, 1))]).await;
    device.confirm(&confirmations).await.unwrap();
    for content in [
        change(2, 2),
        change(3, 3),
        elsewhere(4, 1, 9),
        elsewhere(5, 9, 2),
    ] {
        write(&device, &content).await;
    }
    let refused = Entry::Change(change(3, 3));
    device.refuse(&refused, Refusal::Outdated).await.unwrap();

    let ids = async |objects: &[ObjectRef]| {
        let objects = objects.iter().copied().collect();
        let history = device.history_of(&objects).await.unwrap();
        let ids = history.iter().map(|(change, _)| change.id.as_u128());
        ids.collect::<BTreeSet<_>>()
    };
    assert_eq!(ids(&[CASE]).await, [1, 2].into());
    let other = elsewhere(5, 9, 2).object;
    assert_eq!(ids(&[CASE, other]).await, [1, 2, 5].into());
    assert_eq!(ids(&[]).await, [].into());
}

#[tokio::test]
async fn confirmation_outweighs_a_refusal() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let entry = Entry::Change(change(1, 5));
    write(&device, &change(1, 5)).await;
    device.refuse(&entry, Refusal::Outdated).await.unwrap();
    let confirmations = confirmed(&server, std::slice::from_ref(&entry)).await;
    device.confirm(&confirmations).await.unwrap();
    device.refuse(&entry, Refusal::Outdated).await.unwrap();
    assert_eq!(device.refused().await.unwrap(), []);
    assert_eq!(device.load().await.unwrap().iter().count(), 1);
}

#[tokio::test]
async fn starting_over_brings_back_the_original_entries() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let entries = [
        Entry::Change(change(1, 9_000)),
        Entry::Decision(decision(9_001, Scope::Deletion)),
    ];
    write(&device, &change(1, 9_000)).await;
    let confirmations = confirmed(&server, &entries).await;
    device.confirm(&confirmations).await.unwrap();

    // Ein älterer Server, der frühere Bestätigungen nicht zurücknimmt.
    device.start_over(None).await.unwrap();
    assert_eq!(device.last_confirmation().await.unwrap(), None);
    assert_eq!(device.outgoing(KIM, DEVICE).await.unwrap(), entries);
    device.confirm(&confirmations).await.unwrap();
    assert_eq!(
        device.snapshot().await.unwrap(),
        server.snapshot().await.unwrap()
    );
}

/// Der Server hat ein Backup eingespielt und kennt nur noch den ersten Eintrag.
#[tokio::test]
async fn former_confirmations_bring_entries_back_unchanged() {
    let directory = TempDir::new().unwrap();
    let (server, restored, device) = (
        open(&directory, "server.db").await,
        open(&directory, "restored.db").await,
        open(&directory, "device.db").await,
    );
    let mut foreign = change(5, 6);
    foreign.timestamp = Timestamp::from_parts(foreign.timestamp.time(), 0, Id::from_u128(0xb));
    let entries = [
        Entry::Change(change(1, 3)),
        Entry::Change(change(2, 9_000)),
        Entry::Change(foreign),
        Entry::Decision(decision(7, Scope::Deletion)),
    ];
    let confirmations = confirmed(&server, &entries).await;
    device.confirm(&confirmations).await.unwrap();
    let before = device.snapshot().await.unwrap();
    let known = confirmed(&restored, &entries[..1]).await;

    let (old, new) = (Id::from_u128(1), Id::from_u128(2));
    device.follow_data_state(old).await.unwrap();
    device.start_over(Some(new)).await.unwrap();
    assert_eq!(device.data_state().await.unwrap(), Some(new));
    assert_eq!(device.last_confirmation().await.unwrap(), None);
    // Für die Person ändert sich nichts, und nichts gilt als ungesendet.
    assert_eq!(device.snapshot().await.unwrap(), before);
    assert_eq!(device.outgoing(KIM, DEVICE).await.unwrap(), []);
    let former = device.former_confirmations(10).await.unwrap();
    assert_eq!(former, confirmations);

    device.confirm(&known).await.unwrap();
    // Ein zweiter Neubeginn mittendrin verliert davon nichts.
    device.start_over(Some(old)).await.unwrap();
    device.confirm(&known).await.unwrap();
    let missing = device.former_confirmations(10).await.unwrap();
    assert_eq!(missing, confirmations[1..]);

    let sign = |_: &Accepted, _: &Signature, _: Place| Signature::from_bytes([3]);
    for _ in 0..2 {
        // Auch doppelt darf etwas zurückkommen.
        let term = Term::default();
        let outcomes = restored
            .readmit(&missing, term, &|_| false, &sign)
            .await
            .unwrap();
        let again: Vec<_> = outcomes.into_iter().map(Result::unwrap).collect();
        device.confirm(&again).await.unwrap();
        assert_eq!(restored.last_number().await.unwrap(), 4);
    }
    assert_eq!(device.former_confirmations(10).await.unwrap(), []);
    // Auch die damals berichtigte Zeit und das Recht zu entscheiden bleiben.
    assert_eq!(restored.snapshot().await.unwrap(), before);
    assert_eq!(device.snapshot().await.unwrap(), before);
}

#[tokio::test]
async fn former_entries_can_be_refused_or_dropped() {
    let directory = TempDir::new().unwrap();
    let (server, device) = (
        open(&directory, "server.db").await,
        open(&directory, "device.db").await,
    );
    let entries = [
        Entry::Change(change(1, 9_000)),
        Entry::Decision(decision(9_001, Scope::Deletion)),
    ];
    let confirmations = confirmed(&server, &entries).await;
    device.confirm(&confirmations).await.unwrap();
    device.start_over(Some(Id::from_u128(1))).await.unwrap();

    let refusal = Refusal::AlreadyDecided;
    device.refuse(&entries[1], refusal).await.unwrap();
    let refused = device.refused().await.unwrap();
    assert_eq!(refused, [(entries[1].clone(), refusal)]);
    assert_eq!(device.snapshot().await.unwrap().decisions.iter().count(), 0);

    device.drop_former(&confirmations[..1]).await.unwrap();
    assert_eq!(device.former_confirmations(10).await.unwrap(), []);
    assert_eq!(device.outgoing(KIM, DEVICE).await.unwrap(), entries[..1]);
    // Jetzige Bestätigungen gehen dabei nicht verloren.
    device.confirm(&confirmations[..1]).await.unwrap();
    device.drop_former(&confirmations[..1]).await.unwrap();
    assert_eq!(device.outgoing(KIM, DEVICE).await.unwrap(), []);
}

#[tokio::test]
async fn one_place_cannot_be_given_to_two_entries() {
    let directory = TempDir::new().unwrap();
    let device = open(&directory, "device.db").await;
    let first = confirmed(
        &open(&directory, "one.db").await,
        &[Entry::Change(change(1, 5))],
    )
    .await;
    let mut second = confirmed(
        &open(&directory, "two.db").await,
        &[Entry::Change(change(2, 5))],
    )
    .await;
    second[0].server_signature = Signature::from_bytes([9]);
    device.confirm(&first).await.unwrap();
    let error = device.confirm(&second).await.unwrap_err();
    assert!(matches!(error, StoreError::PlaceTaken { number: 1 }));
    assert_eq!(device.load().await.unwrap().iter().count(), 1);
}

#[tokio::test]
async fn keys_are_stored_once_and_private() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    assert_eq!(store.own_secret([1; 32]).await.unwrap(), [1; 32]);
    assert_eq!(store.own_secret([2; 32]).await.unwrap(), [1; 32]);

    assert_eq!(store.main_server().await.unwrap(), None);
    for number in [0, u32::MAX] {
        let server = MainServer {
            public_key: [3; 32],
            term: Term {
                promotions: number,
                revision: number,
            },
        };
        store.save_main_server(&server).await.unwrap();
        assert_eq!(store.main_server().await.unwrap(), Some(server));
    }
    store.forget_main_server().await.unwrap();
    assert_eq!(store.main_server().await.unwrap(), None);

    #[cfg(unix)]
    for file in std::fs::read_dir(directory.path()).unwrap() {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.unwrap().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}

/// SQLite lässt Schreiber nicht der Reihe nach an die Datenbank. Bei viel
/// Andrang ginge einer sonst irgendwann mit einem Fehler leer aus.
#[tokio::test(flavor = "multi_thread")]
async fn writers_get_their_turn_in_order() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "server.db").await;
    let mut writers = Vec::new();
    for id in 1..=20 {
        let store = store.clone();
        writers.push(tokio::spawn(async move {
            let slow = |entry: Entry, known: Known<'_>| {
                std::thread::sleep(Duration::from_millis(50));
                judge(entry, known)
            };
            let sign = |_: &Accepted, _: &Signature, _: Place| Signature::from_bytes([1]);
            let entry = Entry::Change(change(id, id as u64));
            let signed = [(entry, Signature::from_bytes([1]))];
            let accepted = store
                .accept(&signed, Term::default(), &slow, &|_| false, &sign)
                .await;
            accepted.unwrap().remove(0).unwrap().place.number
        }));
        // Damit feststeht, wer zuerst da war.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for (expected, writer) in (1..).zip(writers) {
        assert_eq!(writer.await.unwrap(), expected);
    }
}

#[tokio::test]
async fn hidden_bookings_are_replaced_as_a_whole() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "device.db").await;
    let day = Day::from_days_since_1970;
    let need = |material, days: Option<(i32, i32)>, quantity| HiddenBooking {
        material: Id::from_u128(material),
        period: days.map(|(first, last)| Period::new(day(first), day(last)).unwrap()),
        quantity,
    };
    // Zwei Projekte können genau dasselbe brauchen.
    let twice = need(1, Some((-3, 20_000)), u32::MAX);
    let first = [twice, twice, need(1, None, 2)];
    assert!(!store.save_hidden_bookings(&[]).await.unwrap());
    assert!(store.save_hidden_bookings(&first).await.unwrap());
    let mut reversed = first;
    reversed.reverse();
    assert!(!store.save_hidden_bookings(&reversed).await.unwrap());
    store.close().await;

    let store = open(&directory, "device.db").await;
    let known = async || store.snapshot().await.unwrap().hidden_bookings;
    assert_eq!(known().await, [need(1, None, 2), twice, twice]);
    let second = [need(2, Some((5, 5)), 1)];
    assert!(store.save_hidden_bookings(&second).await.unwrap());
    assert_eq!(known().await, second);
    assert!(store.save_hidden_bookings(&[]).await.unwrap());
    assert_eq!(known().await, []);
}
