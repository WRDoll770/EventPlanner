//! Das Gerät gegenüber einem Server, der sich anders verhält als unserer: einer,
//! der nur einspringt, der Falsches schickt oder der ein anderer ist als bisher.

use std::time::Duration;

use ep_core::{
    Accepted, Action, Change, ChangeContent, Confirmation, Entry, Field, Id, ObjectRef, Place,
    Refusal, ServerList, SignedServerList, SwitchTimes, Term, Timestamp, Value, WallTime,
};
use ep_store::{Delivery, Store};
use ep_sync::{
    ClientMessage, DataState, Handshake, Receipt, RefusalReceipt, SecretKey, ServerMessage,
    SignedEntry, Standing, Welcome, Withheld,
    client::{Link, Problem, Settings, Status, SyncClient, device_key},
};
use futures_util::{SinkExt, StreamExt};
use tempfile::TempDir;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

const ALEX: Id = Id::from_u128(0x20);
const PATIENCE: Duration = Duration::from_secs(30);
const FIRST_TERM: Term = Term {
    promotions: 0,
    revision: 0,
};
const LATER_TERM: Term = Term {
    promotions: 1,
    revision: 0,
};

/// Freigabe eines älteren Servers.
const READY: ServerMessage = ServerMessage::Ready {
    resumed: true,
    data_state: None,
    lists: Vec::new(),
    remembers_refusals: false,
};

struct Device {
    store: Store,
    id: Id,
    _directory: TempDir,
}

impl Device {
    async fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("device.db"))
            .await
            .unwrap();
        Self {
            id: device_key(&store).await.unwrap().public().id(),
            store,
            _directory: directory,
        }
    }

    fn change(&self, number: u128, text: &str) -> Change {
        let time = WallTime::from_unix_millis(number as u64);
        let content = ChangeContent {
            timestamp: Timestamp::from_parts(time, 0, self.id),
            id: Id::from_u128(number),
            author: ALEX,
            object: ObjectRef {
                project: Id::from_u128(1),
                object: Id::from_u128(number),
            },
            action: Action::Set {
                field: Field::new("title"),
                value: Value::Text(text.into()),
            },
            seen: [].into(),
            seen_decisions: [].into(),
        };
        Change {
            content,
            signature: None,
        }
    }

    async fn save(&self, changes: &[Change]) {
        self.store.save(changes, Delivery::Pending).await.unwrap();
    }

    async fn write(&self, number: u128) -> Entry {
        let change = self.change(number, "Kiste");
        self.save(std::slice::from_ref(&change)).await;
        Entry::Change(change.content)
    }

    async fn waiting(&self) -> Vec<Entry> {
        self.store.outgoing(ALEX, self.id).await.unwrap()
    }

    async fn connect(&self, server: &FakeServer) -> SyncClient {
        self.connect_to(server.address(), SwitchTimes::default())
            .await
    }

    async fn connect_to(&self, address: String, times: SwitchTimes) -> SyncClient {
        let settings = Settings {
            addresses: vec![address],
            session: "sitzung=erfunden".into(),
            times,
        };
        SyncClient::start(self.store.clone(), settings)
            .await
            .unwrap()
    }
}

struct FakeServer {
    listener: TcpListener,
    key: SecretKey,
    standing: Standing,
    term: Term,
    lists: Vec<SignedServerList>,
}

impl FakeServer {
    async fn new() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            key: SecretKey::from_bytes(&[2; 32]),
            standing: Standing::Final,
            term: FIRST_TERM,
            lists: Vec::new(),
        }
    }

    fn address(&self) -> String {
        format!("http://{}", self.listener.local_addr().unwrap())
    }

    /// Nimmt die nächste Verbindung an und begrüßt das Gerät.
    async fn greet(&self) -> Peer {
        self.greet_with(&self.key).await
    }

    /// Nennt immer den eigenen Schlüssel, unterschreibt aber mit `secret`.
    async fn greet_with(&self, secret: &SecretKey) -> Peer {
        let (stream, _) = timeout(PATIENCE, self.listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut peer = Peer(accept_async(stream).await.unwrap());
        let Some(ClientMessage::Hello(hello)) = peer.receive().await else {
            panic!("kein Hello");
        };
        let handshake = Handshake {
            offered: hello.versions,
            version: 1,
            device: hello.device,
            device_nonce: hello.nonce,
            server: self.key.public(),
            server_nonce: [5; 32],
            standing: self.standing,
            term: self.term,
            time: WallTime::from_unix_millis(1),
            account: ALEX,
        };
        peer.send(&ServerMessage::Welcome(Welcome {
            version: handshake.version,
            server: handshake.server,
            nonce: handshake.server_nonce,
            standing: handshake.standing,
            term: handshake.term,
            time: handshake.time,
            account: handshake.account,
            signature: handshake.sign_as_server(secret),
        }))
        .await;
        peer
    }

    async fn accept(&self) -> Peer {
        let mut peer = self.greet().await;
        let Some(ClientMessage::Proof(_)) = peer.receive().await else {
            panic!("kein Nachweis");
        };
        peer.send(&ServerMessage::Ready {
            resumed: true,
            data_state: None,
            lists: self.lists.clone(),
            remembers_refusals: false,
        })
        .await;
        peer
    }

    /// Wie [`Self::accept`], kennt aber den Stand des Geräts nicht mehr.
    async fn accept_from_the_start(&self, data_state: Option<DataState>) -> Peer {
        let mut peer = self.greet().await;
        let Some(ClientMessage::Proof(proof)) = peer.receive().await else {
            panic!("kein Nachweis");
        };
        assert_eq!(proof.last.unwrap().place.number, 1);
        peer.send(&ServerMessage::Ready {
            resumed: false,
            data_state,
            lists: Vec::new(),
            remembers_refusals: data_state.is_some(),
        })
        .await;
        peer
    }

    fn confirm(&self, signed: &SignedEntry, number: u64) -> Receipt {
        let place = Place {
            term: self.term,
            number,
        };
        receipt(&self.key, self.standing, signed, place)
    }
}

fn receipt(key: &SecretKey, standing: Standing, signed: &SignedEntry, place: Place) -> Receipt {
    let accepted = Accepted {
        entry: signed.entry.clone(),
        written_at: signed.entry.timestamp(),
        may_resolve: false,
    };
    Receipt {
        standing,
        confirmation: Confirmation {
            server_signature: Receipt::sign(key, standing, &accepted, &signed.signature, place),
            accepted,
            device_signature: signed.signature.clone(),
            place,
        },
    }
}

struct Peer(WebSocketStream<TcpStream>);

impl Peer {
    async fn send(&mut self, message: &ServerMessage) {
        self.0.send(Message::text(message.to_json())).await.unwrap();
    }

    /// `None`, wenn das Gerät die Verbindung beendet hat.
    async fn receive(&mut self) -> Option<ClientMessage> {
        match timeout(PATIENCE, self.0.next()).await.expect("nichts kam") {
            Some(Ok(Message::Text(text))) => Some(ClientMessage::from_json(&text).unwrap()),
            Some(Ok(other)) if !other.is_close() => panic!("{other:?}"),
            _ => None,
        }
    }

    async fn pushed(&mut self) -> Vec<SignedEntry> {
        match self.receive().await {
            Some(ClientMessage::Push(entries)) => entries,
            other => panic!("{other:?}"),
        }
    }
}

async fn wait_for(client: &SyncClient, check: impl FnMut(&Status) -> bool) -> Status {
    let mut status = client.status();
    let found = timeout(PATIENCE, status.wait_for(check)).await;
    found.expect("zu lange gewartet").unwrap().clone()
}

fn entries(signed: &[SignedEntry]) -> Vec<Entry> {
    signed.iter().map(|signed| signed.entry.clone()).collect()
}

#[tokio::test]
async fn provisional_answers_keep_everything_in_the_outbox() {
    let mut server = FakeServer::new().await;
    server.standing = Standing::Provisional;
    let device = Device::new().await;
    let (first, second) = (device.write(1).await, device.write(2).await);
    let client = device.connect(&server).await;
    let mut peer = server.accept().await;
    let pushed = peer.pushed().await;
    assert_eq!(entries(&pushed), [first.clone(), second.clone()]);
    // Die eine bestätigt der Server vorläufig, die andere lehnt er vorläufig ab.
    let receipt = server.confirm(&pushed[0], 1);
    peer.send(&ServerMessage::Confirmed(vec![receipt])).await;
    let refusal = Refusal::MissingPermission(ep_core::Permission::EditProjects);
    let refusal = RefusalReceipt::new(&server.key, server.standing, &second, refusal);
    peer.send(&ServerMessage::Refused(vec![refusal])).await;

    // Beides ist beantwortet, darum kommt danach nur Neues.
    let third = device.write(3).await;
    client.wake();
    assert_eq!(entries(&peer.pushed().await), std::slice::from_ref(&third));
    assert_eq!(
        device.waiting().await,
        [first.clone(), second.clone(), third.clone()]
    );
    assert!(device.store.refused().await.unwrap().is_empty());
    assert!(device.store.last_confirmation().await.unwrap().is_none());
    drop(peer);

    // Der Hauptserver ist zurück und bekommt alles.
    server.standing = Standing::Final;
    let mut peer = server.accept().await;
    let pushed = peer.pushed().await;
    assert_eq!(entries(&pushed), [first, second, third]);
    let receipts = (1..).zip(&pushed);
    let receipts = receipts.map(|(number, signed)| server.confirm(signed, number));
    peer.send(&ServerMessage::Confirmed(receipts.collect()))
        .await;
    let before = client.status().borrow().revision;
    if !device.waiting().await.is_empty() {
        wait_for(&client, |status| status.revision > before).await;
    }
    assert!(device.waiting().await.is_empty());
}

#[tokio::test]
async fn wrong_answers_never_empty_the_outbox() {
    type Answer = fn(&FakeServer, &SignedEntry) -> ServerMessage;
    type Check = fn(&Problem) -> bool;
    let answers: [(Answer, Check); 8] = [
        (
            |server, signed| {
                let place = Place {
                    term: server.term,
                    number: 1,
                };
                let receipt = receipt(&stranger(), server.standing, signed, place);
                ServerMessage::Confirmed(vec![receipt])
            },
            |problem| matches!(problem, Problem::BadSignature),
        ),
        (
            // Unterwegs wird aus vorläufig endgültig.
            |server, signed| {
                let place = Place {
                    term: server.term,
                    number: 1,
                };
                let mut receipt = receipt(&server.key, Standing::Provisional, signed, place);
                receipt.standing = Standing::Final;
                ServerMessage::Confirmed(vec![receipt])
            },
            |problem| matches!(problem, Problem::BadSignature),
        ),
        (
            // Nummer 1 fehlt.
            |server, signed| ServerMessage::Confirmed(vec![server.confirm(signed, 2)]),
            |problem| matches!(problem, Problem::Protocol(_)),
        ),
        (
            |server, signed| {
                let confirmation = server.confirm(signed, 1).confirmation;
                ServerMessage::Withheld(vec![Withheld::new(&stranger(), &confirmation)])
            },
            |problem| matches!(problem, Problem::BadSignature),
        ),
        (
            |server, signed| {
                let confirmation = server.confirm(signed, 2).confirmation;
                ServerMessage::Withheld(vec![Withheld::new(&server.key, &confirmation)])
            },
            |problem| matches!(problem, Problem::Protocol(_)),
        ),
        (
            |_, signed| {
                let refusal = Refusal::Outdated;
                let receipt =
                    RefusalReceipt::new(&stranger(), Standing::Final, &signed.entry, refusal);
                ServerMessage::Refused(vec![receipt])
            },
            |problem| matches!(problem, Problem::BadSignature),
        ),
        (
            // Richtig unterschrieben, meint aber einen anderen Eintrag.
            |server, signed| {
                let other = signed.entry.clone().with_timestamp(Timestamp::from_parts(
                    WallTime::from_unix_millis(77),
                    0,
                    Id::from_u128(1),
                ));
                let refusal = Refusal::Outdated;
                let receipt = RefusalReceipt::new(&server.key, Standing::Final, &other, refusal);
                ServerMessage::Refused(vec![receipt])
            },
            |problem| matches!(problem, Problem::Protocol(_)),
        ),
        (
            |_, _| READY,
            |problem| matches!(problem, Problem::Protocol(_)),
        ),
    ];
    for (index, (answer, is_expected)) in answers.into_iter().enumerate() {
        let server = FakeServer::new().await;
        let device = Device::new().await;
        let entry = device.write(1).await;
        let client = device.connect(&server).await;
        let mut peer = server.accept().await;
        let pushed = peer.pushed().await;
        peer.send(&answer(&server, &pushed[0])).await;
        let status = wait_for(&client, |status| matches!(status.link, Link::Offline(_))).await;
        let Link::Offline(problem) = status.link else {
            unreachable!()
        };
        assert!(is_expected(&problem), "Fall {index}: {problem:?}");
        assert_eq!(device.waiting().await, [entry], "Fall {index}");
        assert!(device.store.refused().await.unwrap().is_empty());
    }
}

/// Schlüssel von jemandem, der nicht der Hauptserver ist.
fn stranger() -> SecretKey {
    SecretKey::from_bytes(&[9; 32])
}

#[tokio::test]
async fn device_only_trusts_the_server_it_knows() {
    let mut server = FakeServer::new().await;
    let device = Device::new().await;
    let entry = device.write(1).await;
    let client = device.connect(&server).await;
    drop(server.accept().await);

    server.key = stranger();
    let mut peer = server.greet().await;
    // Der Fremde bekommt weder den Nachweis des Geräts noch Daten.
    assert_eq!(peer.receive().await, None);
    let status = wait_for(&client, |status| matches!(status.link, Link::Stopped(_))).await;
    let Link::Stopped(problem) = status.link else {
        unreachable!()
    };
    assert!(matches!(*problem, Problem::OtherServer), "{problem:?}");
    assert_eq!(device.waiting().await, [entry]);
}

#[tokio::test]
async fn server_without_its_secret_key_is_not_trusted() {
    let server = FakeServer::new().await;
    let device = Device::new().await;
    let client = device.connect(&server).await;
    let mut peer = server.greet_with(&stranger()).await;
    assert_eq!(peer.receive().await, None);
    let status = wait_for(&client, |status| matches!(status.link, Link::Offline(_))).await;
    let Link::Offline(problem) = status.link else {
        unreachable!()
    };
    assert!(matches!(*problem, Problem::BadSignature), "{problem:?}");
    assert_eq!(device.store.main_server().await.unwrap(), None);
}

#[tokio::test]
async fn server_with_an_older_role_gets_nothing() {
    let mut server = FakeServer::new().await;
    server.term = LATER_TERM;
    let device = Device::new().await;
    device.write(1).await;
    let client = device.connect(&server).await;
    drop(server.accept().await);

    server.term = FIRST_TERM;
    let mut peer = server.greet().await;
    assert_eq!(peer.receive().await, None);
    let is_outdated = |status: &Status| {
        matches!(&status.link, Link::Offline(problem)
                 if matches!(**problem, Problem::OutdatedServer))
    };
    wait_for(&client, is_outdated).await;
}

/// Der Server hat den ersten Eintrag schon, das Gerät weiß es nur noch nicht.
/// Die Bestätigung trifft ein, während es den Postausgang liest, um denselben
/// Eintrag noch einmal zu senden. Darauf antwortet der Server nicht extra.
#[tokio::test(flavor = "multi_thread")]
async fn confirmation_during_sending_does_not_stop_the_outbox() {
    // Viele große Einträge, damit das Lesen lange genug dauert.
    const ENTRIES: u128 = 2000;
    let text = "x".repeat(20_000);
    for delay in (0..8).map(|step| Duration::from_millis(step * 10)) {
        let server = FakeServer::new().await;
        let device = Device::new().await;
        let changes: Vec<_> = (1..=ENTRIES)
            .map(|number| device.change(number, if number == 1 { "Kiste" } else { &text }))
            .collect();
        device.save(&changes).await;
        let key = device_key(&device.store).await.unwrap();
        let first = Entry::Change(changes[0].content.clone());
        let receipt = server.confirm(&SignedEntry::new(first.clone(), &key), 1);
        let confirmed = ServerMessage::Confirmed(vec![receipt]);

        let _client = device.connect(&server).await;
        let mut peer = server.accept().await;
        tokio::time::sleep(delay).await;
        peer.send(&confirmed).await;
        let mut pushed = peer.pushed().await;
        pushed.retain(|signed| signed.entry != first);
        let receipts = (2..).zip(&pushed);
        let receipts = receipts.map(|(number, signed)| server.confirm(signed, number));
        peer.send(&ServerMessage::Confirmed(receipts.collect()))
            .await;
        // Das Gerät macht mit den nächsten weiter.
        assert!(!peer.pushed().await.is_empty(), "{delay:?}");
    }
}

/// Was tut das Gerät, wenn der Server eine Bestätigung nicht mehr kennt?
#[tokio::test]
async fn forgotten_confirmation_goes_back_to_a_server_that_can_use_it() {
    let new_state = DataState {
        id: Id::from_u128(5),
        newest: 0,
    };
    for (data_state, other_key) in [
        (Some(new_state), false),
        // Ein älterer Server versteht das nicht.
        (None, false),
        // Die Bestätigung hat ein anderer Server unterschrieben.
        (Some(new_state), true),
    ] {
        let mut server = FakeServer::new().await;
        let device = Device::new().await;
        let entry = device.write(1).await;
        let client = device.connect(&server).await;
        let mut peer = server.accept().await;
        let receipt = server.confirm(&peer.pushed().await[0], 1);
        peer.send(&ServerMessage::Confirmed(vec![receipt.clone()]))
            .await;
        wait_for(&client, |status| status.revision > 0).await;
        drop((client, peer));
        if other_key {
            server.key = stranger();
            device.store.forget_main_server().await.unwrap();
        }

        let _client = device.connect(&server).await;
        let mut peer = server.accept_from_the_start(data_state).await;
        if data_state.is_some() && !other_key {
            let returned = peer.receive().await.unwrap();
            assert_eq!(returned, ClientMessage::Return(vec![receipt]));
        } else {
            assert_eq!(peer.pushed().await[0].entry, entry);
        }
    }
}

fn key(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

/// Eine Liste mit diesen beiden Servern, unterschrieben von `signer`.
fn list(term: Term, [first, second]: [u8; 2], signer: u8) -> SignedServerList {
    let server = |number: u8| ep_core::MainServer {
        key: key(number).public().into(),
        address: format!("https://s{number}.example.com"),
    };
    let list = ServerList::from_parts(term, server(first), Some(server(second)));
    key(signer).sign_list(list.unwrap())
}

/// Server 2 springt ein und wird danach befördert. Eigenes verlässt den
/// Postausgang erst, wenn Server 1 es bestätigt.
#[tokio::test]
async fn device_follows_the_signed_server_lists() {
    let mut server = FakeServer::new().await;
    server.lists = vec![list(FIRST_TERM, [2, 3], 2)];
    let device = Device::new().await;
    device.write(1).await;
    let client = device.connect(&server).await;
    let mut peer = server.accept().await;
    let from_first = server.confirm(&peer.pushed().await[0], 1);
    // Diese Bestätigung kommt nicht mehr an.
    drop((client, peer));

    server.key = key(3);
    server.standing = Standing::Provisional;
    let second = device.write(2).await;
    let client = device.connect(&server).await;
    let mut peer = server.accept().await;
    let pushed = peer.pushed().await;
    assert_eq!(pushed.len(), 2);
    let provisional = server.confirm(&pushed[1], 2);
    // Was Server 1 früher bestätigt hat, darf Server 2 weitergeben.
    let receipts = vec![from_first, provisional];
    peer.send(&ServerMessage::Confirmed(receipts)).await;
    wait_for(&client, |status| status.revision > 0).await;
    assert_eq!(device.waiting().await, std::slice::from_ref(&second));
    drop((client, peer));

    server.standing = Standing::Final;
    server.term = LATER_TERM;
    server.lists.push(list(LATER_TERM, [3, 2], 3));
    let client = device.connect(&server).await;
    let mut peer = server.accept().await;
    let pushed = peer.pushed().await;
    assert_eq!(pushed[0].entry, second);
    let confirmed = vec![server.confirm(&pushed[0], 2)];
    peer.send(&ServerMessage::Confirmed(confirmed)).await;
    wait_for(&client, |status| status.revision > 0).await;
    assert!(device.waiting().await.is_empty());
    assert_eq!(
        device
            .store
            .last_place()
            .await
            .unwrap()
            .unwrap()
            .place
            .number,
        2
    );
    drop((client, peer));

    // Der abgelöste Server 1 weiß davon noch nichts.
    server.key = key(2);
    server.term = FIRST_TERM;
    let client = device.connect(&server).await;
    assert_eq!(server.greet().await.receive().await, None);
    let is_outdated = |status: &Status| {
        matches!(&status.link, Link::Offline(problem)
                 if matches!(**problem, Problem::OutdatedServer))
    };
    wait_for(&client, is_outdated).await;
}

/// Kein Server kann sich selbst eine Rolle geben.
#[tokio::test]
async fn device_rejects_roles_that_nobody_signed() {
    let known = list(FIRST_TERM, [2, 3], 2);
    for (index, (number, standing, term, extra)) in [
        // Server 2 behauptet, er wäre Server 1.
        (3, Standing::Final, FIRST_TERM, None),
        (3, Standing::Final, LATER_TERM, None),
        // Server 1 bestätigt nie nur vorläufig.
        (2, Standing::Provisional, FIRST_TERM, None),
        // Die neue Liste stammt von einem Fremden.
        (
            3,
            Standing::Final,
            LATER_TERM,
            Some(list(LATER_TERM, [3, 2], 9)),
        ),
        // Zwei Listen mit derselben Nummer.
        (
            3,
            Standing::Final,
            FIRST_TERM,
            Some(list(FIRST_TERM, [3, 2], 3)),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut server = FakeServer::new().await;
        server.lists = vec![known.clone()];
        let device = Device::new().await;
        let client = device.connect(&server).await;
        let peer = server.accept().await;
        wait_for(&client, |status| matches!(status.link, Link::Online)).await;
        drop((client, peer));

        server.key = key(number);
        server.standing = standing;
        server.term = term;
        server.lists.extend(extra);
        let entry = device.write(1).await;
        let client = device.connect(&server).await;
        let mut peer = server.accept().await;
        assert_eq!(peer.receive().await, None, "Fall {index}");
        let is_down = |status: &Status| matches!(status.link, Link::Offline(_) | Link::Stopped(_));
        wait_for(&client, is_down).await;
        assert_eq!(device.waiting().await, [entry], "Fall {index}");
        let lists = device.store.server_lists().await.unwrap();
        assert_eq!(lists, std::slice::from_ref(&known), "Fall {index}");
    }
}
