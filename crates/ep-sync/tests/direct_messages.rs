//! Verschlossene Direktnachrichten über den temporären Server, gegenüber einer anderen
//! Seite, die sich nicht an die Regeln hält.

use std::{collections::BTreeSet, slice, sync::Arc, time::Duration};

use ep_core::{
    AccountName, Action, Attachment, Change, ChangeContent, ChatMessage, ChatTarget, DevicePass,
    Entry, FileContent, FileName, Id, ObjectRef, Permission, TempServerPc, Timestamp, WallTime,
};
use ep_store::{Delivery, SealedContent, Store};
use ep_sync::{
    EntryDigest, KeyList, ListedDevice, SealingKey, SecretKey, SignedEntry, SignedKeyList,
    client::{
        device_key,
        direct::Direct,
        envelope::{self, Address, FileKey, Letter, opening_key},
        lan::{BridgeTalk, Lan, LanEnded, LanStatus},
    },
    frame,
    lan::{Envelope, EnvelopeId, GuestMessage, PcMessage, Sealed, SealedFiles, SealedPart, Taken},
    lan_cipher::sealed_size,
    limits,
};
use tempfile::TempDir;
use tokio::{io::DuplexStream, sync::watch, task::JoinHandle, time::timeout};

const KIM: Id = Id::from_u128(0x10);
const ALEX: Id = Id::from_u128(0x20);
const ZOE: Id = Id::from_u128(0x30);
const NOW: WallTime = WallTime::from_unix_millis(1_000_000);
const PATIENCE: Duration = Duration::from_secs(30);
const BOTH: [Permission; 2] = [Permission::ReadDirect, Permission::WriteDirect];

fn secret(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

fn main_server() -> SecretKey {
    secret(1)
}

/// Das Gerät von Alex, an der von Hand gesteuerten Seite.
fn of_alex() -> SecretKey {
    secret(3)
}

fn change(device: &SecretKey, number: u128, author: Id, action: Action) -> ChangeContent {
    let time = WallTime::from_unix_millis(1_000 + number as u64);
    ChangeContent {
        timestamp: Timestamp::from_parts(time, 0, device.public().id()),
        id: Id::from_u128(number),
        author,
        object: ChatMessage::object(Id::from_u128(1_000 + number)),
        action,
        seen: [].into(),
        seen_decisions: [].into(),
    }
}

fn text(to: Id) -> Action {
    ChatMessage::create(ChatTarget::Person(to), "Hallo", &[]).unwrap()
}

fn deletion_of(object: ObjectRef, change: ChangeContent) -> ChangeContent {
    ChangeContent {
        object,
        action: Action::Delete,
        ..change
    }
}

fn sign(change: &ChangeContent, device: &SecretKey) -> SignedEntry {
    SignedEntry::new(Entry::Change(change.clone()), device)
}

fn letter(signed: &SignedEntry, files: Vec<FileKey>) -> Letter {
    Letter {
        entry: signed.clone(),
        files,
    }
}

fn message_with(to: Id, contents: &[FileContent]) -> Action {
    let attachments = contents.iter().map(|content| Attachment {
        name: FileName::new("Plan.pdf").unwrap(),
        content: *content,
        voice: None,
    });
    let attachments: Vec<_> = attachments.collect();
    ChatMessage::create(ChatTarget::Person(to), "", &attachments).unwrap()
}

const fn file(number: u8, size: u64) -> FileContent {
    FileContent {
        hash: [number; 32],
        size,
    }
}

fn listed(device: &SecretKey, account: Id, sealing: Option<SealingKey>) -> ListedDevice {
    ListedDevice {
        key: device.public(),
        account,
        sealing,
    }
}

/// Kims Gerät, das geprüft wird.
struct Side {
    lan: Lan,
    sealing: SealingKey,
    _directory: TempDir,
}

impl Side {
    async fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("device.db"))
            .await
            .unwrap();
        let key = device_key(&store).await.unwrap();
        let sealing = opening_key(&store).await.unwrap().public();
        let lan = Lan {
            store,
            key,
            pc: TempServerPc {
                key: secret(2).public().into(),
                projects: BTreeSet::from([Id::from_u128(10)]),
            },
            direct: Some(Direct {
                account: KIM,
                servers: vec![main_server().public()],
                now: Arc::new(|| NOW),
                given: None,
            }),
            files: None,
            has_libraries: true,
        };
        Self {
            lan,
            sealing,
            _directory: directory,
        }
    }

    fn own(&self) -> ListedDevice {
        listed(&self.lan.key, KIM, Some(self.sealing))
    }

    async fn know(&self, devices: Vec<ListedDevice>) {
        let list = SignedKeyList::sign(&KeyList::issue(devices, NOW), &main_server());
        self.save_list(&list).await;
    }

    async fn save_list(&self, list: &SignedKeyList) {
        let store = &self.lan.store;
        store
            .save_message_key_list(&list.content, &list.signature)
            .await
            .unwrap();
    }

    async fn write(&self, contents: &[ChangeContent]) {
        let changes: Vec<_> = contents
            .iter()
            .map(|content| Change {
                content: content.clone(),
                signature: None,
            })
            .collect();
        let store = &self.lan.store;
        store.save(&changes, Delivery::Pending).await.unwrap();
    }

    fn serve(&self, permissions: &[Permission]) -> Peer {
        let lan = self.lan.clone();
        let pass = pass(&of_alex(), ALEX, permissions, &lan.pc);
        Peer::new(|stream| {
            tokio::spawn(async move {
                let revision = watch::Sender::new(0);
                lan.serve(stream, &pass, &revision, BridgeTalk::none())
                    .await
            })
        })
    }

    fn follow(&self) -> (Peer, watch::Receiver<LanStatus>) {
        let lan = self.lan.clone();
        let status = watch::Sender::new(LanStatus::default());
        let receiver = status.subscribe();
        let peer = Peer::new(|stream| {
            tokio::spawn(async move { lan.follow(stream, KIM, &status, BridgeTalk::none()).await })
        });
        (peer, receiver)
    }

    async fn stored(&self) -> Vec<u128> {
        let history = self.lan.store.load().await.unwrap();
        let mut ids: Vec<_> = history.iter().map(|(one, _)| one.id.as_u128()).collect();
        ids.sort_unstable();
        ids
    }

    /// Ein Umschlag von Alex an Kim, für dieses Gerät.
    fn envelope(&self, signed: &SignedEntry, id: u128) -> Envelope {
        self.envelope_with(signed, id, Vec::new())
    }

    fn envelope_with(&self, signed: &SignedEntry, id: u128, files: Vec<FileKey>) -> Envelope {
        let id = EnvelopeId {
            change: Id::from_u128(id),
            from_device: of_alex().public().id(),
        };
        let address = Address {
            change: id.change,
            from_device: id.from_device,
            from: ALEX,
            to: KIM,
            device: self.lan.key.public().id(),
        };
        Envelope {
            id,
            from: ALEX,
            to: KIM,
            content: envelope::seal(&letter(signed, files), &address, self.sealing).unwrap(),
        }
    }
}

fn pass(
    device: &SecretKey,
    account: Id,
    permissions: &[Permission],
    pc: &TempServerPc,
) -> DevicePass {
    DevicePass {
        device: device.public().into(),
        account,
        name: AccountName::new("Alex").unwrap(),
        is_admin: false,
        permissions: permissions.iter().copied().collect(),
        in_projects: [].into(),
        downloads_everywhere: false,
        issued_at: WallTime::from_unix_millis(0),
        valid_until: WallTime::from_unix_millis(u64::MAX),
        temp_server: Some(pc.clone()),
    }
}

/// Die andere Seite, von Hand gesteuert.
struct Peer {
    stream: DuplexStream,
    task: JoinHandle<LanEnded>,
}

impl Peer {
    fn new(start: impl FnOnce(DuplexStream) -> JoinHandle<LanEnded>) -> Self {
        let (own, stream) = tokio::io::duplex(1024);
        Self {
            stream,
            task: start(own),
        }
    }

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

    async fn greet_pc(&mut self) {
        assert_eq!(self.next_from_pc().await, PcMessage::Known(0));
        self.send(&GuestMessage::Known(0).to_json()).await;
    }

    async fn greet_guest(&mut self) {
        assert_eq!(self.next_from_guest().await, GuestMessage::Known(0));
        self.send(&PcMessage::Known(0).to_json()).await;
    }

    async fn seal(&mut self, change: u128, parts: Vec<SealedPart>) {
        let change = Id::from_u128(change);
        let message = Sealed {
            change,
            to: ZOE,
            parts,
            files: None,
        };
        self.send(&GuestMessage::Sealed(vec![message]).to_json())
            .await;
    }

    async fn ended(self) -> LanEnded {
        timeout(PATIENCE, self.task).await.unwrap().unwrap()
    }
}

fn part(device: &SecretKey, size: usize) -> SealedPart {
    SealedPart {
        device: device.public().id(),
        content: vec![9; size],
    }
}

fn answer(change: u128, taken: Taken) -> PcMessage {
    PcMessage::Answers(vec![(Id::from_u128(change), taken)])
}

#[tokio::test]
async fn pc_passes_on_only_with_the_rights_and_names_the_sender_itself() {
    let side = Side::new().await;
    let envelope = |change| Envelope {
        id: EnvelopeId {
            change: Id::from_u128(change),
            from_device: of_alex().public().id(),
        },
        from: ALEX,
        to: ZOE,
        content: vec![9; 100],
    };
    // Alex schreibt hier an ein Gerät mit demselben Schlüssel, damit eine Verbindung
    // reicht.
    let mut peer = side.serve(&BOTH);
    peer.greet_pc().await;
    peer.seal(1, vec![part(&of_alex(), 100)]).await;
    let mut seen = vec![peer.next_from_pc().await, peer.next_from_pc().await];
    seen.sort_by_key(|message| matches!(message, PcMessage::Envelopes(_)));
    let expected = [
        answer(1, Taken::Saved),
        PcMessage::Envelopes(vec![envelope(1)]),
    ];
    assert_eq!(seen, expected);
    drop(peer);

    // Ohne Empfangsbestätigung kommt er noch einmal, danach nicht mehr.
    let mut peer = side.serve(&[Permission::ReadDirect]);
    peer.greet_pc().await;
    let expected = PcMessage::Envelopes(vec![envelope(1)]);
    assert_eq!(peer.next_from_pc().await, expected);
    peer.send(&GuestMessage::Received(vec![envelope(1).id]).to_json())
        .await;
    peer.seal(2, vec![part(&of_alex(), 100)]).await;
    assert_eq!(
        peer.next_from_pc().await,
        answer(2, Taken::MissingPermission)
    );
    drop(peer);

    let mut peer = side.serve(&[Permission::WriteDirect]);
    peer.greet_pc().await;
    peer.seal(3, vec![part(&of_alex(), 100)]).await;
    assert_eq!(peer.next_from_pc().await, answer(3, Taken::Saved));
    drop(peer);

    // Wer nur schreiben darf, bekam ihn nicht. Der erste ist schon angekommen.
    let mut peer = side.serve(&BOTH);
    peer.greet_pc().await;
    let expected = PcMessage::Envelopes(vec![envelope(3)]);
    assert_eq!(peer.next_from_pc().await, expected);
    // Von all dem steht nichts bei den Änderungen am PC.
    assert_eq!(side.stored().await, []);

    peer.seal(4, vec![part(&of_alex(), envelope::LARGEST + 1)])
        .await;
    assert!(matches!(peer.ended().await, LanEnded::Protocol));
}

#[tokio::test]
async fn guest_keeps_only_what_the_named_person_really_wrote() {
    let side = Side::new().await;
    let (alex, zoe) = (of_alex(), secret(4));
    let key = Some(SealingKey([5; 32]));
    side.know(vec![
        side.own(),
        listed(&alex, ALEX, key),
        listed(&zoe, ZOE, key),
    ])
    .await;
    let good = change(&alex, 1, ALEX, text(KIM));
    let deletion = deletion_of(good.object, change(&alex, 2, ALEX, Action::Delete));
    let mut envelopes = vec![
        side.envelope(&sign(&good, &alex), 1),
        side.envelope(&sign(&deletion, &alex), 2),
    ];
    let signed =
        |number, author, to, device| sign(&change(&alex, number, author, text(to)), device);
    envelopes.extend([
        // Als Zoe geschrieben, von Zoes Gerät unterschrieben, an Zoe gerichtet.
        side.envelope(&signed(3, ZOE, KIM, &alex), 3),
        side.envelope(&signed(4, ALEX, KIM, &zoe), 4),
        side.envelope(&signed(5, ALEX, ZOE, &alex), 5),
        // Andere Kennung innen, fremde Uhr.
        side.envelope(&signed(6, ALEX, KIM, &alex), 7),
        side.envelope(&sign(&change(&zoe, 8, ALEX, text(KIM)), &alex), 8),
        // Eine Löschung ohne Nachricht.
        side.envelope(&sign(&change(&alex, 9, ALEX, Action::Delete), &alex), 9),
    ]);
    // Der PC lügt über den Absender oder verändert etwas.
    envelopes.push(Envelope {
        from: ZOE,
        ..side.envelope(&signed(10, ALEX, KIM, &alex), 10)
    });
    let mut altered = side.envelope(&signed(11, ALEX, KIM, &alex), 11);
    altered.content[40] ^= 1;
    envelopes.push(altered);
    let mut unlisted = side.envelope(&signed(12, ALEX, KIM, &alex), 12);
    unlisted.id.from_device = secret(6).public().id();
    envelopes.push(unlisted);

    let (mut peer, status) = side.follow();
    peer.greet_guest().await;
    for _ in 0..2 {
        peer.send(&PcMessage::Envelopes(envelopes.clone()).to_json())
            .await;
        // Auch Unbrauchbares muss der PC nicht länger aufheben.
        let all = envelopes.iter().map(|one| one.id).collect();
        assert_eq!(peer.next_from_guest().await, GuestMessage::Received(all));
        assert_eq!(side.stored().await, [1, 2]);
    }
    assert_eq!(
        status.borrow().revision,
        1,
        "beim zweiten Mal war nichts neu"
    );
    // Fremdes geht nicht als Eigenes zum Hauptserver.
    let own = side.lan.key.public().id();
    assert_eq!(side.lan.store.outgoing(KIM, own).await.unwrap(), []);
}

#[tokio::test]
async fn without_a_valid_list_nothing_is_opened_or_sealed() {
    let alex = of_alex();
    for (server, devices_known, issued_at) in [
        // Von einem fremden Server, abgelaufen, gar keine.
        (secret(9), true, NOW),
        (main_server(), true, WallTime::from_unix_millis(0)),
        (main_server(), false, NOW),
    ] {
        let mut side = Side::new().await;
        if issued_at != NOW {
            let end = WallTime::from_unix_millis(DevicePass::LIFETIME.as_millis() as u64);
            side.lan.direct.as_mut().unwrap().now = Arc::new(move || end);
        }
        if devices_known {
            let devices = vec![side.own(), listed(&alex, ALEX, Some(side.sealing))];
            let list = KeyList::issue(devices, issued_at);
            side.save_list(&SignedKeyList::sign(&list, &server)).await;
        }
        let own_device = side.lan.key.clone();
        side.write(&[change(&own_device, 1, KIM, text(ALEX))]).await;
        let (mut peer, _status) = side.follow();
        peer.greet_guest().await;
        let signed = sign(&change(&alex, 2, ALEX, text(KIM)), &alex);
        peer.send(&PcMessage::Envelopes(vec![side.envelope(&signed, 2)]).to_json())
            .await;
        // Es kommt weder ein Umschlag noch eine Bestätigung, der PC hebt ihn weiter auf.
        let quiet = timeout(Duration::from_millis(300), peer.next_from_guest()).await;
        assert!(quiet.is_err(), "{quiet:?}");
        assert_eq!(side.stored().await, [1]);
    }
}

#[tokio::test]
async fn own_messages_are_sealed_for_every_device_that_may_read() {
    let side = Side::new().await;
    let own_device = side.lan.key.clone();
    let (alex, tablet, second) = (of_alex(), secret(5), secret(6));
    let key = Some(side.sealing);
    let list = |zoes| {
        vec![
            side.own(),
            listed(&second, KIM, key),
            listed(&alex, ALEX, key),
            listed(&tablet, ALEX, key),
            // Zoe darf nur schreiben.
            listed(&secret(7), ZOE, zoes),
        ]
    };
    side.know(list(None)).await;
    let with_file = message_with(ALEX, &[file(1, 1)]);
    let to_alex = change(&own_device, 1, KIM, text(ALEX));
    side.write(&[
        to_alex.clone(),
        change(&own_device, 2, KIM, text(ZOE)),
        change(&own_device, 3, KIM, with_file),
    ])
    .await;

    let (mut peer, _status) = side.follow();
    peer.greet_guest().await;
    let next = async |peer: &mut Peer| {
        let GuestMessage::Sealed(sealed) = peer.next_from_guest().await else {
            panic!("etwas anderes kam unverschlossen an");
        };
        let shown = sealed.into_iter().map(|one| {
            let devices = one.parts.iter().map(|part| part.device);
            (one.change.as_u128(), one.to, devices.collect())
        });
        shown.collect::<Vec<(u128, Id, BTreeSet<Id>)>>()
    };
    let ids = |devices: &[&SecretKey]| devices.iter().map(|one| one.public().id()).collect();
    let for_alex = || ids(&[&alex, &tablet, &second]);
    assert_eq!(next(&mut peer).await, [(1, ALEX, for_alex())]);

    let deletion = change(&own_device, 4, KIM, Action::Delete);
    side.write(&[deletion_of(to_alex.object, deletion)]).await;
    assert_eq!(next(&mut peer).await, [(4, ALEX, for_alex())]);

    // Mit einer neuen Liste geht nach, was vorher warten musste.
    side.know(list(key)).await;
    side.write(&[change(&own_device, 5, KIM, text(ZOE))]).await;
    let mut all = next(&mut peer).await;
    while all.last().is_none_or(|(id, ..)| *id != 5) {
        all.extend(next(&mut peer).await);
    }
    let to_zoe: Vec<_> = all.iter().filter(|(_, to, _)| *to == ZOE).collect();
    let for_zoe: BTreeSet<_> = ids(&[&secret(7), &second]);
    assert_eq!(to_zoe, [&(2, ZOE, for_zoe.clone()), &(5, ZOE, for_zoe)]);
    assert!(
        all.iter().all(|(id, ..)| *id != 3),
        "eine ältere App nimmt keine Dateien"
    );
}

#[tokio::test]
async fn person_at_the_pc_writes_and_reads_like_everyone_else() {
    let side = Side::new().await;
    let alex = of_alex();
    side.know(vec![side.own(), listed(&alex, ALEX, Some(side.sealing))])
        .await;
    let own_device = side.lan.key.clone();
    let revision = watch::Sender::new(0);
    let mut changes = revision.subscribe();
    let lan = side.lan.clone();
    let own_pass = pass(&own_device, KIM, &BOTH, &lan.pc);
    let _own = tokio::spawn(async move { lan.exchange_own(&own_pass, &revision).await });

    let mut peer = side.serve(&BOTH);
    peer.greet_pc().await;
    side.write(&[change(&own_device, 1, KIM, text(ALEX))]).await;
    let PcMessage::Envelopes(envelopes) = peer.next_from_pc().await else {
        panic!("die Nachricht kam nicht verschlossen an");
    };
    assert_eq!((envelopes[0].from, envelopes[0].to), (KIM, ALEX));

    let signed = sign(&change(&alex, 2, ALEX, text(KIM)), &alex);
    let Envelope { content, .. } = side.envelope(&signed, 2);
    let device = own_device.public().id();
    let message = Sealed {
        change: Id::from_u128(2),
        to: KIM,
        parts: vec![SealedPart { device, content }],
        files: None,
    };
    peer.send(&GuestMessage::Sealed(vec![message]).to_json())
        .await;
    assert_eq!(peer.next_from_pc().await, answer(2, Taken::Saved));
    let arrived = changes.wait_for(|revision| *revision == 1);
    timeout(PATIENCE, arrived).await.unwrap().unwrap();
    assert_eq!(side.stored().await, [1, 2]);
}

/// So ist es, wenn die andere Seite eine ältere App hat.
#[tokio::test]
async fn nothing_about_envelopes_goes_to_an_older_app() {
    let mut side = Side::new().await;
    let alex = of_alex();
    side.know(vec![side.own(), listed(&alex, ALEX, Some(side.sealing))])
        .await;
    let own_device = side.lan.key.clone();
    side.write(&[change(&own_device, 1, KIM, text(ALEX))]).await;
    side.lan.direct = None;
    let (mut peer, _status) = side.follow();
    peer.greet_guest().await;
    let quiet = timeout(Duration::from_millis(300), peer.next_from_guest()).await;
    assert!(quiet.is_err(), "{quiet:?}");

    let mut peer = side.serve(&BOTH);
    peer.greet_pc().await;
    peer.seal(2, vec![part(&alex, 100)]).await;
    assert_eq!(peer.next_from_pc().await, answer(2, Taken::NotShared));
}

/// Was jemand an einem Gerät schreibt, steht auch auf dem zweiten.
#[tokio::test]
async fn own_messages_from_another_device_arrive() {
    let side = Side::new().await;
    let second = secret(6);
    side.know(vec![side.own(), listed(&second, KIM, Some(side.sealing))])
        .await;
    let signed = sign(&change(&second, 1, KIM, text(ALEX)), &second);
    let address = Address {
        change: Id::from_u128(1),
        from_device: second.public().id(),
        from: KIM,
        to: ALEX,
        device: side.lan.key.public().id(),
    };
    let envelope = Envelope {
        id: EnvelopeId {
            change: address.change,
            from_device: address.from_device,
        },
        from: KIM,
        to: ALEX,
        content: envelope::seal(&letter(&signed, Vec::new()), &address, side.sealing).unwrap(),
    };
    let (mut peer, _status) = side.follow();
    peer.greet_guest().await;
    peer.send(&PcMessage::Envelopes(vec![envelope.clone()]).to_json())
        .await;
    let received = GuestMessage::Received(vec![envelope.id]);
    assert_eq!(peer.next_from_guest().await, received);
    assert_eq!(side.stored().await, [1]);
}

/// Zusammen wären die Umschläge viel größer, als eine Nachricht im Netz sein darf.
#[tokio::test]
async fn longest_message_reaches_very_many_devices() {
    let side = Side::new().await;
    let own_device = side.lan.key.clone();
    let devices: Vec<_> = (0..256_u16)
        .map(|number| {
            let mut bytes = [9; 32];
            bytes[..2].copy_from_slice(&number.to_be_bytes());
            SecretKey::from_bytes(&bytes)
        })
        .collect();
    let list = devices
        .iter()
        .map(|one| listed(one, ALEX, Some(side.sealing)));
    side.know(list.collect()).await;
    let long = "🎚".repeat(ChatMessage::MAX_LENGTH);
    let action = ChatMessage::create(ChatTarget::Person(ALEX), &long, &[]).unwrap();
    side.write(&[
        change(&own_device, 1, KIM, action),
        change(&own_device, 2, KIM, text(ALEX)),
    ])
    .await;

    let pc = Side::new().await;
    let own_pass = pass(&own_device, KIM, &BOTH, &pc.lan.pc);
    let (guest, host) = tokio::io::duplex(1 << 20);
    let (pc_lan, guest_lan) = (pc.lan.clone(), side.lan.clone());
    let revision = watch::Sender::new(0);
    let status = watch::Sender::new(LanStatus::default());
    let mut answers = status.subscribe();
    let _both = tokio::spawn(async move {
        tokio::join!(
            pc_lan.serve(host, &own_pass, &revision, BridgeTalk::none()),
            guest_lan.follow(guest, KIM, &status, BridgeTalk::none()),
        )
    });
    let saved = answers.wait_for(|status| status.answers.len() == 2);
    timeout(PATIENCE, saved).await.unwrap().unwrap();
    for device in &devices {
        let device = device.public().id();
        let waiting = pc.lan.store.envelopes_for(device, 0, 10).await.unwrap();
        let changes: BTreeSet<_> = waiting.iter().map(|one| one.change.as_u128()).collect();
        assert_eq!(changes, [1, 2].into());
    }
}

#[tokio::test]
async fn messages_with_files_wait_until_the_pc_has_them() {
    let mut side = Side::new().await;
    let given = watch::Sender::new(BTreeSet::new());
    side.lan.direct.as_mut().unwrap().given = Some(given.subscribe());
    side.know(vec![
        side.own(),
        listed(&of_alex(), ALEX, Some(side.sealing)),
    ])
    .await;
    let own_device = side.lan.key.clone();
    let store = &side.lan.store;
    // Die zweite Datei hat der Hauptserver schon.
    let (new, uploaded) = (file(1, 5), file(2, 5));
    store.add_new_content(new).await.unwrap();
    let with_files = change(&own_device, 1, KIM, message_with(ALEX, &[new, uploaded]));
    side.write(slice::from_ref(&with_files)).await;
    let key = SealedContent {
        message: with_files.object.object,
        change: with_files.id,
        from_device: own_device.public().id(),
        content: new,
        secret: [7; 32],
        sealed: file(3, sealed_size(5).unwrap()),
    };
    store
        .save_sealed_contents(slice::from_ref(&key))
        .await
        .unwrap();

    let (mut peer, _status) = side.follow();
    peer.greet_guest().await;
    let quiet = timeout(Duration::from_millis(300), peer.next_from_guest()).await;
    assert!(quiet.is_err(), "{quiet:?}");

    given.send_modify(|given| assert!(given.insert(key.sealed)));
    let GuestMessage::Sealed(sealed) = peer.next_from_guest().await else {
        panic!("die Nachricht kam nicht verschlossen an");
    };
    let expected = SealedFiles {
        contents: vec![key.sealed],
        entry: EntryDigest::of(&Entry::Change(with_files.clone())).to_bytes(),
    };
    assert_eq!(sealed[0].files.as_ref(), Some(&expected));

    // Eine Löschung braucht keine Dateien.
    let deletion = change(&own_device, 2, KIM, Action::Delete);
    side.write(&[deletion_of(with_files.object, deletion)])
        .await;
    let GuestMessage::Sealed(sealed) = peer.next_from_guest().await else {
        panic!("die Löschung kam nicht verschlossen an");
    };
    assert_eq!(sealed[0].files, None);
}

#[tokio::test]
async fn keys_are_kept_only_for_files_of_the_message() {
    let side = Side::new().await;
    let alex = of_alex();
    side.know(vec![side.own(), listed(&alex, ALEX, Some(side.sealing))])
        .await;
    let written = change(&alex, 1, ALEX, message_with(KIM, &[file(1, 5), file(2, 5)]));
    let key = |content, size| FileKey {
        content,
        secret: [7; 32],
        sealed: file(3, size),
    };
    let right = sealed_size(5).unwrap();
    let files = vec![
        key(file(1, 5), right),
        // Falsche Größe und eine Datei, die nicht zur Nachricht gehört.
        key(file(2, 5), right + 1),
        key(file(4, 5), right),
    ];
    let envelope = side.envelope_with(&sign(&written, &alex), 1, files);
    let (mut peer, _status) = side.follow();
    peer.greet_guest().await;
    peer.send(&PcMessage::Envelopes(vec![envelope.clone()]).to_json())
        .await;
    let received = GuestMessage::Received(vec![envelope.id]);
    assert_eq!(peer.next_from_guest().await, received);
    let store = &side.lan.store;
    let kept = store.sealed_contents(written.object.object).await.unwrap();
    let kept: Vec<_> = kept.iter().map(|one| (one.content, one.sealed)).collect();
    assert_eq!(kept, [(file(1, 5), file(3, right))]);
}

#[tokio::test]
async fn pc_refuses_more_files_than_a_message_can_have() {
    let side = Side::new().await;
    let mut peer = side.serve(&BOTH);
    peer.greet_pc().await;
    let message = Sealed {
        change: Id::from_u128(1),
        to: ZOE,
        parts: vec![part(&of_alex(), 100)],
        files: Some(SealedFiles {
            contents: vec![file(1, 21); ChatMessage::MAX_ATTACHMENTS + 1],
            entry: [0; 32],
        }),
    };
    peer.send(&GuestMessage::Sealed(vec![message]).to_json())
        .await;
    assert!(matches!(peer.ended().await, LanEnded::Protocol));
}
