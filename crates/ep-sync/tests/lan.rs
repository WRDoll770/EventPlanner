//! PC und Gerät im lokalen Netz gegenüber einer anderen Seite, die sich nicht an
//! die Regeln hält.

use std::{collections::BTreeSet, time::Duration};

use ep_core::{
    Accepted, AccountName, Action, Change, ChangeContent, ChatMessage, ChatTarget, Choice,
    Confirmation, Decision, DevicePass, Entry, Field, Id, ObjectRef, Permission, Place, Project,
    Scope, StockItem, StockUnit, TempServerPc, Term, Timestamp, Value, WallTime, WikiPage,
};
use ep_store::{Delivery, MainServer, SignedPlace, Store, WithheldPlace};
use ep_sync::{
    EntryDigest, PublicKey, Receipt, SecretKey, SignedEntry, Standing,
    client::{
        device_key,
        lan::{BridgeTalk, Lan, LanEnded, LanStatus},
    },
    frame,
    lan::{GuestMessage, PcMessage, Taken},
    limits,
};
use tempfile::TempDir;
use tokio::{io::DuplexStream, sync::watch, task::JoinHandle, time::timeout};

const ALEX: Id = Id::from_u128(0x20);
const KIM: Id = Id::from_u128(0x10);
const PROJECT: Id = Id::from_u128(10);
const PATIENCE: Duration = Duration::from_secs(30);

fn secret(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

fn main_server() -> SecretKey {
    secret(1)
}

fn guest_key() -> SecretKey {
    secret(3)
}

/// Eine Änderung von Alex auf dem Gerät mit diesem Schlüssel.
fn change(device: &SecretKey, number: u128) -> ChangeContent {
    let time = WallTime::from_unix_millis(1_000 + number as u64);
    ChangeContent {
        timestamp: Timestamp::from_parts(time, 0, device.public().id()),
        id: Id::from_u128(number),
        author: ALEX,
        object: ObjectRef {
            project: PROJECT,
            object: Id::from_u128(number),
        },
        action: Action::Set {
            field: Field::new("title"),
            value: Value::Text("Kiste".into()),
        },
        seen: [].into(),
        seen_decisions: [].into(),
    }
}

fn digest_of(change: &ChangeContent) -> [u8; 32] {
    EntryDigest::of(&Entry::Change(change.clone())).to_bytes()
}

/// Die Nachricht, die die Änderung mit dieser Kennung anlegt.
fn message_object(number: u128) -> ObjectRef {
    ChatMessage::object(Id::from_u128(1_000 + number))
}

/// Alex schreibt auf diesem Gerät eine Nachricht.
fn message(device: &SecretKey, number: u128, target: ChatTarget) -> ChangeContent {
    ChangeContent {
        object: message_object(number),
        action: ChatMessage::create(target, "Hallo", &[]).unwrap(),
        ..change(device, number)
    }
}

/// Alex löscht die Nachricht aus der Änderung `message`.
fn deletion(device: &SecretKey, number: u128, message: u128) -> ChangeContent {
    ChangeContent {
        object: message_object(message),
        action: Action::Delete,
        ..change(device, number)
    }
}

fn sign(change: &ChangeContent, device: &SecretKey) -> SignedEntry {
    SignedEntry::new(Entry::Change(change.clone()), device)
}

fn receipt(signed: SignedEntry, number: u64, standing: Standing, server: &SecretKey) -> Receipt {
    let place = Place {
        term: Term {
            promotions: 0,
            revision: 0,
        },
        number,
    };
    let accepted = Accepted {
        written_at: signed.entry.timestamp(),
        entry: signed.entry,
        may_resolve: false,
    };
    Receipt {
        standing,
        confirmation: Confirmation {
            server_signature: Receipt::sign(server, standing, &accepted, &signed.signature, place),
            accepted,
            device_signature: signed.signature,
            place,
        },
    }
}

/// Die Seite, die geprüft wird.
struct Side {
    lan: Lan,
    _directory: TempDir,
}

impl Side {
    /// Als hätte der Hauptserver der Person am PC diesen Eintrag vorenthalten.
    async fn withhold(&self, confirmation: &Confirmation) {
        let place = WithheldPlace {
            place: SignedPlace {
                place: confirmation.place,
                signature: confirmation.server_signature.clone(),
            },
            entry: EntryDigest::of(&confirmation.accepted.original()).to_bytes(),
        };
        self.lan.store.withhold(&[place], &[]).await.unwrap();
    }

    async fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("device.db"))
            .await
            .unwrap();
        store
            .save_main_server(&MainServer {
                public_key: main_server().public().to_bytes(),
                term: Term {
                    promotions: 0,
                    revision: 0,
                },
            })
            .await
            .unwrap();
        let key = device_key(&store).await.unwrap();
        let pc = TempServerPc {
            key: secret(2).public().into(),
            projects: BTreeSet::from([PROJECT]),
        };
        Self {
            lan: Lan {
                store,
                key,
                pc,
                direct: None,
                files: None,
                has_libraries: true,
            },
            _directory: directory,
        }
    }

    fn serve(&self) -> Peer {
        self.serve_with(&[Permission::ReadProjects, Permission::EditProjects])
    }

    fn serve_with(&self, permissions: &[Permission]) -> Peer {
        let (own, other) = tokio::io::duplex(1024);
        let lan = self.lan.clone();
        let pass = DevicePass {
            device: guest_key().public().into(),
            account: ALEX,
            name: AccountName::new("Alex").unwrap(),
            is_admin: false,
            permissions: permissions.iter().copied().collect(),
            in_projects: [].into(),
            downloads_everywhere: false,
            issued_at: WallTime::from_unix_millis(0),
            valid_until: WallTime::from_unix_millis(u64::MAX),
            temp_server: Some(lan.pc.clone()),
        };
        let task = tokio::spawn(async move {
            {
                lan.serve(own, &pass, &watch::Sender::new(0), BridgeTalk::none())
                    .await
            }
        });
        Peer {
            stream: other,
            task,
        }
    }

    fn follow(&self) -> (Peer, watch::Receiver<LanStatus>) {
        let (own, other) = tokio::io::duplex(1024);
        let lan = self.lan.clone();
        let status = watch::Sender::new(LanStatus::default());
        let receiver = status.subscribe();
        let task =
            tokio::spawn(async move { lan.follow(own, KIM, &status, BridgeTalk::none()).await });
        let peer = Peer {
            stream: other,
            task,
        };
        (peer, receiver)
    }

    async fn stored(&self) -> Vec<Id> {
        let history = self.lan.store.load().await.unwrap();
        let mut ids: Vec<_> = history.iter().map(|(change, _)| change.id).collect();
        ids.sort();
        ids
    }
}

/// Die andere Seite, von Hand gesteuert.
struct Peer {
    stream: DuplexStream,
    task: JoinHandle<LanEnded>,
}

impl Peer {
    async fn send(&mut self, text: &str) {
        frame::write(&mut self.stream, text, limits::MESSAGE)
            .await
            .unwrap();
    }

    async fn receive(&mut self) -> Vec<u8> {
        let message = frame::read(&mut self.stream, limits::MESSAGE);
        timeout(PATIENCE, message).await.unwrap().unwrap()
    }

    async fn next_from_pc(&mut self) -> PcMessage {
        loop {
            let message = PcMessage::from_json(&self.receive().await).unwrap();
            if message != PcMessage::Ping {
                return message;
            }
        }
    }

    async fn next_from_guest(&mut self) -> GuestMessage {
        loop {
            let message = GuestMessage::from_json(&self.receive().await).unwrap();
            if message != GuestMessage::Ping {
                return message;
            }
        }
    }

    async fn push(&mut self, entries: Vec<SignedEntry>) {
        self.send(&GuestMessage::Own(entries).to_json()).await;
    }

    async fn ended(self) -> LanEnded {
        timeout(PATIENCE, self.task).await.unwrap().unwrap()
    }
}

/// Ein Gast, der am PC schon begrüßt ist und selbst nichts kennt.
async fn guest_of(side: &Side) -> Peer {
    let mut peer = side.serve();
    assert_eq!(peer.next_from_pc().await, PcMessage::Known(0));
    peer.send(&GuestMessage::Known(0).to_json()).await;
    peer
}

#[tokio::test]
async fn pc_takes_nothing_that_is_not_from_this_device_and_person() {
    let guest = guest_key();
    let good = change(&guest, 1);
    let foreign_device = change(&secret(4), 2);
    let foreign_author = ChangeContent {
        author: KIM,
        ..change(&guest, 3)
    };
    let mut altered = sign(&change(&guest, 4), &guest);
    altered.entry = Entry::Change(ChangeContent {
        action: Action::Delete,
        ..change(&guest, 4)
    });
    let decision = Entry::Decision(Decision {
        timestamp: good.timestamp,
        author: ALEX,
        choice: Choice {
            object: good.object,
            conflict: Id::from_u128(1),
            scope: Scope::Deletion,
            contenders: [Id::from_u128(1)].into(),
            keep: Id::from_u128(1),
        },
    });
    for wrong in [
        sign(&foreign_device, &guest),
        sign(&foreign_device, &secret(4)),
        sign(&foreign_author, &guest),
        altered,
        SignedEntry::new(decision, &guest),
    ] {
        let side = Side::new().await;
        let mut peer = guest_of(&side).await;
        peer.push(vec![sign(&good, &guest), wrong]).await;
        let ended = peer.ended().await;
        assert!(
            matches!(ended, LanEnded::Protocol | LanEnded::BadSignature),
            "{ended:?}"
        );
        // Auch das Richtige aus derselben Nachricht gilt nicht.
        assert_eq!(side.stored().await, []);
    }
}

#[tokio::test]
async fn pc_answers_every_change_and_saves_it_only_once() {
    let guest = guest_key();
    let side = Side::new().await;
    let mut taken = change(&secret(5), 3);
    taken.author = KIM;
    let known = Change {
        content: taken,
        signature: None,
    };
    let store = &side.lan.store;
    store.save(&[known], Delivery::Pending).await.unwrap();

    let mut peer = guest_of(&side).await;
    let mut elsewhere = change(&guest, 2);
    elsewhere.object.project = Id::from_u128(11);
    let entries = vec![
        sign(&change(&guest, 1), &guest),
        sign(&elsewhere, &guest),
        sign(&change(&guest, 3), &guest),
    ];
    for _ in 0..2 {
        peer.push(entries.clone()).await;
        let expected = [
            (Id::from_u128(1), Taken::Saved),
            (Id::from_u128(2), Taken::NotShared),
            (Id::from_u128(3), Taken::DuplicateId),
        ];
        assert_eq!(
            peer.next_from_pc().await,
            PcMessage::Answers(expected.to_vec())
        );
    }
    let expected = [Id::from_u128(1), Id::from_u128(3)];
    assert_eq!(side.stored().await, expected);
    // Nichts davon verlässt den PC als eigene Änderung.
    let own = side.lan.key.public().id();
    assert_eq!(store.outgoing(ALEX, own).await.unwrap(), []);
}

#[tokio::test]
async fn pc_checks_who_confirmed_what_a_device_brings() {
    let side = Side::new().await;
    let mut peer = guest_of(&side).await;
    let other = secret(6);
    let signed = |number| sign(&change(&other, number), &other);
    let receipts = vec![
        receipt(signed(1), 1, Standing::Final, &main_server()),
        receipt(signed(2), 2, Standing::Final, &guest_key()),
        receipt(signed(3), 3, Standing::Provisional, &main_server()),
    ];
    peer.send(&GuestMessage::Confirmed(receipts).to_json())
        .await;
    // Das Echte kommt auch bei diesem Gast an, weil er es nicht selbst schrieb.
    assert_eq!(
        peer.next_from_pc().await,
        PcMessage::Changes(vec![signed(1)])
    );
    assert_eq!(side.stored().await, [Id::from_u128(1)]);
    // Es zählt trotzdem nicht als Bestätigung, sonst fehlte später etwas davor.
    assert_eq!(side.lan.store.last_place().await.unwrap(), None);
}

/// Sonst läge beim PC wieder, was der Hauptserver ihm gerade vorenthalten hat.
#[tokio::test]
async fn pc_takes_no_confirmation_up_to_its_own_last_one() {
    let side = Side::new().await;
    let other = secret(6);
    let signed = |number: u128| sign(&change(&other, number), &other);
    let receipt = |number: u64| {
        let signed = signed(number.into());
        receipt(signed, number, Standing::Final, &main_server())
    };
    let first = receipt(1).confirmation;
    side.withhold(&first).await;
    let mut peer = side.serve();
    assert_eq!(peer.next_from_pc().await, PcMessage::Known(1));
    peer.send(&GuestMessage::Known(0).to_json()).await;
    let receipts = vec![receipt(1), receipt(2)];
    peer.send(&GuestMessage::Confirmed(receipts).to_json())
        .await;
    let expected = PcMessage::Changes(vec![signed(2)]);
    assert_eq!(peer.next_from_pc().await, expected);
    assert_eq!(side.stored().await, [Id::from_u128(2)]);
}

/// Ein Gast weiß nicht immer, dass der Hauptserver seine Änderung schon hat, und schickt
/// sie dem PC nach einem Abbruch noch einmal. Käme sie dort wieder an, bliebe sie für
/// immer liegen, denn der Hauptserver nennt sie kein zweites Mal.
#[tokio::test]
async fn pc_does_not_take_back_what_the_main_server_withheld() {
    let side = Side::new().await;
    let guest = guest_key();
    let withheld = sign(&change(&guest, 1), &guest);
    let new = sign(&change(&guest, 2), &guest);
    let confirmed = receipt(withheld.clone(), 1, Standing::Final, &main_server());
    side.withhold(&confirmed.confirmation).await;

    let mut peer = side.serve();
    assert_eq!(peer.next_from_pc().await, PcMessage::Known(1));
    peer.send(&GuestMessage::Known(0).to_json()).await;
    peer.push(vec![withheld, new]).await;
    // Für den Gast ist beides gut aufgehoben.
    let saved = |number| (Id::from_u128(number), Taken::Saved);
    let answers = PcMessage::Answers(vec![saved(1), saved(2)]);
    assert_eq!(peer.next_from_pc().await, answers);
    assert_eq!(side.stored().await, [Id::from_u128(2)]);
}

#[tokio::test]
async fn pc_sends_nothing_to_a_guest_who_may_not_read() {
    let side = Side::new().await;
    let mut peer = side.serve_with(&[Permission::EditProjects]);
    assert_eq!(peer.next_from_pc().await, PcMessage::Known(0));
    peer.send(&GuestMessage::Known(0).to_json()).await;
    let other = secret(6);
    let foreign = sign(&change(&other, 1), &other);
    let receipts = vec![receipt(foreign, 1, Standing::Final, &main_server())];
    peer.send(&GuestMessage::Confirmed(receipts).to_json())
        .await;
    // Das Eigene nimmt der PC, und mehr als die Antwort darauf kommt nie.
    for _ in 0..3 {
        peer.push(vec![sign(&change(&guest_key(), 2), &guest_key())])
            .await;
        let answer = PcMessage::Answers(vec![(Id::from_u128(2), Taken::Saved)]);
        assert_eq!(peer.next_from_pc().await, answer);
    }
    assert_eq!(side.stored().await, [Id::from_u128(1), Id::from_u128(2)]);
}

const HERE: ChatTarget = ChatTarget::Project(PROJECT);
const ELSEWHERE: ChatTarget = ChatTarget::Project(Id::from_u128(11));
const DIRECT: ChatTarget = ChatTarget::Person(KIM);

#[tokio::test]
async fn pc_takes_only_messages_of_shared_projects_and_checks_them() {
    let side = Side::new().await;
    let guest = guest_key();
    let of_kim = ChangeContent {
        author: KIM,
        ..message(&secret(5), 1, HERE)
    };
    let known = Change {
        content: of_kim,
        signature: None,
    };
    let store = &side.lan.store;
    store.save(&[known], Delivery::Pending).await.unwrap();

    let mut peer = side.serve_with(&[Permission::WriteChat]);
    assert_eq!(peer.next_from_pc().await, PcMessage::Known(0));
    peer.send(&GuestMessage::Known(0).to_json()).await;
    let entries = [
        message(&guest, 2, HERE),
        // Dieselbe Nachricht noch einmal, mit anderem Inhalt.
        ChangeContent {
            object: message_object(2),
            ..message(&guest, 3, HERE)
        },
        message(&guest, 4, ELSEWHERE),
        message(&guest, 5, DIRECT),
        // Die Nachricht steht in derselben Gruppe.
        deletion(&guest, 6, 2),
        deletion(&guest, 7, 1),
        deletion(&guest, 8, 5),
        change(&guest, 9),
    ];
    let entries: Vec<_> = entries.iter().map(|one| sign(one, &guest)).collect();
    let expected = [
        (2, Taken::Saved),
        (3, Taken::NotAllowed),
        (4, Taken::NotShared),
        (5, Taken::NotShared),
        (6, Taken::Saved),
        (7, Taken::NotAllowed),
        (8, Taken::NotShared),
        (9, Taken::MissingPermission),
    ];
    let expected = expected.map(|(id, taken)| (Id::from_u128(id), taken));
    // Nach einem Abbruch kommt alles noch einmal.
    for _ in 0..2 {
        peer.push(entries.clone()).await;
        let answer = PcMessage::Answers(expected.to_vec());
        assert_eq!(peer.next_from_pc().await, answer);
    }
    assert_eq!(side.stored().await, [1, 2, 6].map(Id::from_u128));
}

#[tokio::test]
async fn pc_gives_messages_only_to_those_who_may_read_the_chat() {
    let other = secret(6);
    // Bestätigtes und Unbestätigtes, jeweils auch mit Direktnachrichten.
    let confirmed = [
        message(&other, 1, HERE),
        message(&other, 2, DIRECT),
        message(&other, 3, ELSEWHERE),
        deletion(&other, 4, 1),
        deletion(&other, 5, 2),
        change(&other, 6),
    ];
    let pending = [
        message(&other, 11, DIRECT),
        message(&other, 12, HERE),
        deletion(&other, 13, 11),
        change(&other, 14),
    ];
    for (permission, expected) in [
        (Permission::ReadChat, [vec![1, 4], vec![12]]),
        (Permission::ReadProjects, [vec![6], vec![14]]),
        (Permission::ReadDirect, [vec![], vec![]]),
    ] {
        let side = Side::new().await;
        let store = &side.lan.store;
        let receipts = (1..).zip(&confirmed).map(|(number, content)| {
            receipt(
                sign(content, &other),
                number,
                Standing::Final,
                &main_server(),
            )
            .confirmation
        });
        store.confirm(&receipts.collect::<Vec<_>>()).await.unwrap();
        let foreign = pending.iter().map(|content| {
            let signed = sign(content, &other);
            Change {
                content: content.clone(),
                signature: Some(signed.signature),
            }
        });
        store
            .save_foreign(&foreign.collect::<Vec<_>>(), digest_of)
            .await
            .unwrap();

        let mut peer = side.serve_with(&[permission, Permission::EditProjects]);
        assert_eq!(peer.next_from_pc().await, PcMessage::Known(6));
        peer.send(&GuestMessage::Known(0).to_json()).await;
        let all: Vec<_> = confirmed.iter().chain(&pending).collect();
        for numbers in expected {
            if numbers.is_empty() {
                continue;
            }
            let wanted = numbers.iter().map(|number| {
                let id = Id::from_u128(*number);
                sign(all.iter().find(|one| one.id == id).unwrap(), &other)
            });
            let expected = PcMessage::Changes(wanted.collect());
            assert_eq!(peer.next_from_pc().await, expected, "{permission:?}");
        }
        // Danach kommt nur noch die Antwort.
        peer.push(vec![sign(&change(&guest_key(), 20), &guest_key())])
            .await;
        let answer = PcMessage::Answers(vec![(Id::from_u128(20), Taken::Saved)]);
        assert_eq!(peer.next_from_pc().await, answer, "{permission:?}");
    }
}

/// Alex ändert auf diesem Gerät etwas unter dieser Kennung.
fn change_in(object: ObjectRef, device: &SecretKey, number: u128) -> ChangeContent {
    ChangeContent {
        object,
        ..change(device, number)
    }
}

#[tokio::test]
async fn pc_checks_the_right_to_write_material_and_wiki() {
    let guest = guest_key();
    let entries = [
        change_in(StockItem::object(Id::from_u128(50)), &guest, 1),
        change_in(StockUnit::object(Id::from_u128(51)), &guest, 2),
        change_in(WikiPage::object(Id::from_u128(52)), &guest, 3),
        change_in(Project::object(Id::from_u128(11)), &guest, 4),
    ];
    let (saved, denied) = (Taken::Saved, Taken::MissingPermission);
    for (permission, expected) in [
        (Permission::EditMaterial, [saved, saved, denied]),
        (Permission::EditWiki, [denied, denied, saved]),
        (Permission::ReadMaterial, [denied; 3]),
        (Permission::EditProjects, [denied; 3]),
    ] {
        let side = Side::new().await;
        let mut peer = side.serve_with(&[permission]);
        assert_eq!(peer.next_from_pc().await, PcMessage::Known(0));
        peer.send(&GuestMessage::Known(0).to_json()).await;
        peer.push(entries.iter().map(|one| sign(one, &guest)).collect())
            .await;
        let answers = (1..).map(Id::from_u128);
        let answers: Vec<_> = answers
            .zip(expected.into_iter().chain([Taken::NotShared]))
            .collect();
        let stored = answers.iter().filter(|(_, taken)| *taken == Taken::Saved);
        let stored: Vec<_> = stored.map(|(id, _)| *id).collect();
        let answer = PcMessage::Answers(answers);
        assert_eq!(peer.next_from_pc().await, answer, "{permission:?}");
        assert_eq!(side.stored().await, stored, "{permission:?}");
    }
}

#[tokio::test]
async fn pc_gives_material_and_wiki_only_to_those_who_may_read_them() {
    let other = secret(6);
    let confirmed = [
        change_in(StockItem::object(Id::from_u128(50)), &other, 1),
        change_in(WikiPage::object(Id::from_u128(51)), &other, 2),
    ];
    let pending = [
        change_in(StockUnit::object(Id::from_u128(52)), &other, 11),
        change_in(WikiPage::object(Id::from_u128(53)), &other, 12),
    ];
    for (permission, expected) in [
        (Permission::ReadMaterial, Some(0)),
        (Permission::ReadWiki, Some(1)),
        (Permission::EditMaterial, None),
        (Permission::ReadProjects, None),
    ] {
        let side = Side::new().await;
        let store = &side.lan.store;
        let receipts = (1..).zip(&confirmed).map(|(number, content)| {
            let signed = sign(content, &other);
            receipt(signed, number, Standing::Final, &main_server()).confirmation
        });
        store.confirm(&receipts.collect::<Vec<_>>()).await.unwrap();
        let foreign = pending.iter().map(|content| Change {
            content: content.clone(),
            signature: Some(sign(content, &other).signature),
        });
        let foreign: Vec<_> = foreign.collect();
        store.save_foreign(&foreign, digest_of).await.unwrap();

        let mut peer = side.serve_with(&[permission, Permission::EditProjects]);
        assert_eq!(peer.next_from_pc().await, PcMessage::Known(2));
        peer.send(&GuestMessage::Known(0).to_json()).await;
        if let Some(wanted) = expected {
            for group in [&confirmed, &pending] {
                let changes = PcMessage::Changes(vec![sign(&group[wanted], &other)]);
                assert_eq!(peer.next_from_pc().await, changes, "{permission:?}");
            }
        }
        // Danach kommt nur noch die Antwort.
        peer.push(vec![sign(&change(&guest_key(), 20), &guest_key())])
            .await;
        let answer = PcMessage::Answers(vec![(Id::from_u128(20), Taken::Saved)]);
        assert_eq!(peer.next_from_pc().await, answer, "{permission:?}");
    }
}

/// Ein PC mit einer älteren App nimmt Material und Wiki nicht an. Der Abgleich der Projekte
/// läuft trotzdem weiter, und alles bleibt für den Hauptserver im Postausgang.
#[tokio::test]
async fn older_pc_refuses_material_and_the_rest_goes_on() {
    let side = Side::new().await;
    let (own, store) = (&side.lan.key, &side.lan.store);
    let write = async |content: ChangeContent| {
        let content = ChangeContent {
            author: KIM,
            ..content
        };
        let own_change = Change {
            content: content.clone(),
            signature: None,
        };
        store.save(&[own_change], Delivery::Pending).await.unwrap();
        GuestMessage::Own(vec![sign(&content, own)])
    };
    let material = write(change_in(StockItem::object(Id::from_u128(50)), own, 1)).await;
    let (mut peer, mut status) = side.follow();
    assert_eq!(peer.next_from_guest().await, GuestMessage::Known(0));
    peer.send(&PcMessage::Known(0).to_json()).await;
    assert_eq!(peer.next_from_guest().await, material);
    let refused = vec![(Id::from_u128(1), Taken::NotShared)];
    peer.send(&PcMessage::Answers(refused).to_json()).await;
    let project = write(change(own, 2)).await;
    assert_eq!(peer.next_from_guest().await, project);
    let other = secret(6);
    let news = PcMessage::Changes(vec![sign(&change(&other, 3), &other)]);
    peer.send(&news.to_json()).await;
    let arrived = timeout(PATIENCE, status.wait_for(|status| status.revision == 1));
    arrived.await.unwrap().unwrap();
    assert_eq!(store.outbox().await.unwrap().len(), 3);
}

/// Über einen PC, der nur zum Hauptserver weiterreicht, laufen keine Änderungen.
#[tokio::test]
async fn nothing_goes_to_a_pc_that_only_passes_on() {
    let side = Side::new().await;
    let own = &side.lan.key;
    let contents = [
        change(own, 1),
        change_in(StockItem::object(Id::from_u128(50)), own, 2),
        change_in(WikiPage::object(Id::from_u128(51)), own, 3),
    ];
    let changes = contents.map(|content| Change {
        content: ChangeContent {
            author: KIM,
            ..content
        },
        signature: None,
    });
    let store = &side.lan.store;
    store.save(&changes, Delivery::Pending).await.unwrap();
    let side = Side {
        lan: side.lan.clone().without_projects(),
        _directory: side._directory,
    };
    let (mut peer, _status) = side.follow();
    assert_eq!(peer.next_from_guest().await, GuestMessage::Known(0));
    peer.send(&PcMessage::Known(0).to_json()).await;
    let silence = timeout(Duration::from_secs(1), peer.next_from_guest());
    assert!(silence.await.is_err());
}

#[tokio::test]
async fn direct_messages_and_other_projects_never_leave_the_device() {
    let side = Side::new().await;
    let (own, store) = (&side.lan.key, &side.lan.store);
    let contents = [
        message(own, 1, DIRECT),
        message(own, 2, ELSEWHERE),
        message(own, 3, HERE),
        deletion(own, 4, 1),
        deletion(own, 5, 2),
        // Von welchem Chat, weiß dieses Gerät nicht.
        deletion(own, 6, 99),
        deletion(own, 7, 3),
    ];
    let changes = contents.map(|content| Change {
        content: ChangeContent {
            author: KIM,
            ..content
        },
        signature: None,
    });
    store.save(&changes, Delivery::Pending).await.unwrap();
    let (mut peer, _status) = side.follow();
    assert_eq!(peer.next_from_guest().await, GuestMessage::Known(0));
    peer.send(&PcMessage::Known(0).to_json()).await;
    let shared = [&changes[2], &changes[6]].map(|change| sign(&change.content, own));
    let sent = peer.next_from_guest().await;
    assert_eq!(sent, GuestMessage::Own(shared.to_vec()));

    // Auch von einem fremden PC nimmt es davon nichts an.
    let other = secret(6);
    let foreign = [
        message(&other, 11, DIRECT),
        message(&other, 12, ELSEWHERE),
        message(&other, 13, HERE),
        deletion(&other, 14, 11),
        deletion(&other, 15, 13),
    ];
    let foreign = foreign.iter().map(|one| sign(one, &other)).collect();
    let mut news = side.lan.store.saved();
    peer.send(&PcMessage::Changes(foreign).to_json()).await;
    timeout(PATIENCE, news.changed()).await.unwrap().unwrap();
    let expected = [1, 2, 3, 4, 5, 6, 7, 13, 15].map(Id::from_u128);
    assert_eq!(side.stored().await, expected);
}

#[tokio::test]
async fn device_takes_only_foreign_changes_from_shared_projects() {
    let side = Side::new().await;
    let (mut peer, mut status) = side.follow();
    assert_eq!(peer.next_from_guest().await, GuestMessage::Known(0));
    peer.send(&PcMessage::Known(0).to_json()).await;

    let other = secret(6);
    let mut elsewhere = change(&other, 2);
    elsewhere.object.project = Id::from_u128(11);
    let mut file = change(&other, 3);
    file.action = Action::Set {
        field: Field::new("file.name"),
        value: Value::Text("plan.pdf".into()),
    };
    // Unter dem Namen dieses Geräts ginge es sonst später an den Hauptserver.
    let as_own = change(&side.lan.key, 4);
    let changes = vec![
        sign(&change(&other, 1), &other),
        sign(&elsewhere, &other),
        sign(&file, &other),
        sign(&as_own, &other),
    ];
    peer.send(&PcMessage::Changes(changes).to_json()).await;
    let news = timeout(PATIENCE, status.wait_for(|status| status.revision == 1));
    news.await.unwrap().unwrap();
    assert_eq!(side.stored().await, [Id::from_u128(1)]);
}

#[tokio::test]
async fn device_brings_what_the_pc_is_missing() {
    let side = Side::new().await;
    let other = secret(6);
    let receipts: Vec<_> = (1..=3)
        .map(|number: u8| {
            let signed = sign(&change(&other, number.into()), &other);
            receipt(signed, number.into(), Standing::Final, &main_server())
        })
        .collect();
    let confirmations: Vec<_> = receipts.iter().map(|r| r.confirmation.clone()).collect();
    side.lan.store.confirm(&confirmations).await.unwrap();

    let (mut peer, _status) = side.follow();
    assert_eq!(peer.next_from_guest().await, GuestMessage::Known(3));
    peer.send(&PcMessage::Known(1).to_json()).await;
    let expected = GuestMessage::Confirmed(receipts[1..].to_vec());
    assert_eq!(peer.next_from_guest().await, expected);
}

#[tokio::test]
async fn messages_out_of_order_end_the_connection() {
    let side = Side::new().await;
    let mut twice = guest_of(&side).await;
    twice.send(&GuestMessage::Known(0).to_json()).await;
    assert!(matches!(twice.ended().await, LanEnded::Protocol));

    let mut garbage = side.serve();
    garbage.send("hallo").await;
    assert!(matches!(garbage.ended().await, LanEnded::Protocol));

    let gone = guest_of(&side).await;
    drop(gone.stream);
    let ended = timeout(PATIENCE, gone.task).await.unwrap().unwrap();
    assert!(matches!(ended, LanEnded::Lost));
}

/// Beide Seiten senden gleichzeitig viel mehr, als in die Puffer passt.
#[tokio::test]
async fn full_buffers_do_not_block_both_sides() {
    let (pc, device) = (Side::new().await, Side::new().await);
    let long = "x".repeat(100_000);
    let mut expected = BTreeSet::new();
    for (side, start, author) in [(&pc, 100, KIM), (&device, 200, ALEX)] {
        let changes: Vec<_> = (start..start + 40)
            .map(|number| {
                expected.insert(Id::from_u128(number));
                let mut content = change(&side.lan.key, number);
                content.author = author;
                content.action = Action::Set {
                    field: Field::new("note"),
                    value: Value::Text(long.as_str().into()),
                };
                Change {
                    content,
                    signature: None,
                }
            })
            .collect();
        let store = &side.lan.store;
        store.save(&changes, Delivery::Pending).await.unwrap();
    }
    let (left, right) = tokio::io::duplex(1024);
    let key: PublicKey = device.lan.key.public();
    let pass = DevicePass {
        device: key.into(),
        account: ALEX,
        name: AccountName::new("Alex").unwrap(),
        is_admin: true,
        permissions: [].into_iter().collect(),
        in_projects: [].into(),
        downloads_everywhere: false,
        issued_at: WallTime::from_unix_millis(0),
        valid_until: WallTime::from_unix_millis(u64::MAX),
        temp_server: None,
    };
    let revision = watch::Sender::new(0);
    let status = watch::Sender::new(LanStatus::default());
    let expected: Vec<_> = expected.into_iter().collect();
    let done = async {
        while pc.stored().await != expected || device.stored().await != expected {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        ended = pc.lan.serve(left, &pass, &revision, BridgeTalk::none()) => panic!("{ended}"),
        ended = device.lan.follow(right, ALEX, &status, BridgeTalk::none()) => panic!("{ended}"),
        done = timeout(PATIENCE, done) => done.unwrap(),
    }
}
