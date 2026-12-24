//! Prüft den Abgleich mit dem echten Server und echten Geräten über das Netz.

mod common;

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use common::{ALEX, Device, KIM, Mode, PATIENCE, Proxy, Server, case, eventually, now, title};
use ep_core::{
    Accepted, Action, Answer, Change, ChangeContent, Confirmation, Entry, Field, Id, MainServer,
    ObjectRef, Permission, Place, Project, Refusal, ServerList, Signature, Term, Timestamp, Value,
    WallTime,
};
use ep_store::Snapshot;
use ep_sync::{
    ClientMessage, EntryDigest, Fault, Handshake, Hello, Proof, Receipt, SecretKey, ServerMessage,
    SignedEntry, Standing, Welcome,
    client::{Link, Problem, device_key},
};
use futures_util::{SinkExt, StreamExt, future::join_all};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

const EDIT: &[Permission] = &[Permission::ReadProjects, Permission::EditProjects];

/// Wartet, bis alle denselben Stand haben und nichts mehr unterwegs ist.
async fn converge(server: &Server, devices: &[&Device]) -> Snapshot {
    eventually("alle haben denselben Stand", async || {
        let expected = server.store.snapshot().await.unwrap();
        for device in devices {
            if !device.waiting().await.is_empty()
                || device.store.snapshot().await.unwrap() != expected
            {
                return None;
            }
        }
        Some(expected)
    })
    .await
}

fn count(snapshot: &Snapshot) -> usize {
    snapshot.history.iter().count()
}

#[tokio::test]
async fn devices_that_worked_offline_end_up_with_the_same_state() {
    let server = Server::start(EDIT).await;
    let mut one = Device::new(&server, ALEX).await;
    let mut two = Device::new(&server, ALEX).await;
    one.write(case(1), "title", "alt").await;
    one.write(case(1), "note", "nur auf eins").await;
    one.write(case(2), "title", "neu auf eins").await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    two.write(case(1), "title", "neu").await;
    two.write(case(3), "title", "neu auf zwei").await;

    one.connect(&server.address()).await;
    two.connect(&server.address()).await;
    let state = converge(&server, &[&one, &two]).await;
    assert_eq!(count(&state), 5);
    assert_eq!(title(&state, case(1)), "neu");
    assert_eq!(title(&state, case(2)), "neu auf eins");
    assert_eq!(title(&state, case(3)), "neu auf zwei");

    // Ab jetzt geht jede Änderung sofort an das andere Gerät.
    one.write(case(1), "title", "live").await;
    let state = converge(&server, &[&one, &two]).await;
    assert_eq!(count(&state), 6);
    assert_eq!(title(&two.store.snapshot().await.unwrap(), case(1)), "live");
}

#[tokio::test]
async fn admin_decides_a_conflict_and_everyone_gets_the_answer() {
    let server = Server::start(EDIT).await;
    let mut admin = Device::new(&server, KIM).await;
    let mut user = Device::new(&server, ALEX).await;
    admin.write(case(1), "title", "von Kim").await;
    user.write(case(1), "title", "von Alex").await;
    admin.connect(&server.address()).await;
    user.connect(&server.address()).await;
    let state = converge(&server, &[&admin, &user]).await;
    // Dass Kim entscheiden darf, hat der Server festgelegt und verteilt.
    assert_eq!(state.may_resolve.len(), 1);
    assert_eq!(title(&state, case(1)), "von Kim");

    admin.answer(case(1), &Answer::KeepUser(ALEX)).await;
    let state = eventually("die Entscheidung ist überall", async || {
        let state = user.store.snapshot().await.unwrap();
        (state.decisions.iter().count() == 1).then_some(state)
    })
    .await;
    assert_eq!(title(&state, case(1)), "von Alex");
    converge(&server, &[&admin, &user]).await;
}

#[tokio::test]
async fn second_decision_is_refused_with_the_reason() {
    let server = Server::start(EDIT).await;
    let mut first = Device::new(&server, KIM).await;
    let mut second = Device::new(&server, KIM).await;
    let mut user = Device::new(&server, ALEX).await;
    first.write(case(1), "title", "von Kim").await;
    user.write(case(1), "title", "von Alex").await;
    for device in [&mut first, &mut second, &mut user] {
        device.connect(&server.address()).await;
    }
    converge(&server, &[&first, &second, &user]).await;
    second.disconnect();
    second.answer(case(1), &Answer::KeepMine).await;
    first.answer(case(1), &Answer::KeepUser(ALEX)).await;
    converge(&server, &[&first, &user]).await;

    second.connect(&server.address()).await;
    let state = converge(&server, &[&first, &second, &user]).await;
    assert_eq!(title(&state, case(1)), "von Alex");
    let refused = second.store.refused().await.unwrap();
    assert!(matches!(
        refused[..],
        [(Entry::Decision(_), Refusal::AlreadyDecided)]
    ));
}

/// Das Gerät hat die Frage beantwortet, ohne das Recht zu prüfen.
#[tokio::test]
async fn decision_without_the_permission_is_refused_and_the_question_stays_open() {
    let server = Server::start(EDIT).await;
    let mut admin = Device::new(&server, KIM).await;
    let mut user = Device::new(&server, ALEX).await;
    admin.write(case(1), "title", "von Kim").await;
    user.write(case(1), "title", "von Alex").await;
    admin.connect(&server.address()).await;
    user.connect(&server.address()).await;
    converge(&server, &[&admin, &user]).await;

    user.answer(case(1), &Answer::KeepMine).await;
    let state = converge(&server, &[&admin, &user]).await;
    let missing = Refusal::MissingPermission(Permission::ResolveConflicts);
    let refused = user.store.refused().await.unwrap();
    assert!(matches!(&refused[..], [(Entry::Decision(_), refusal)] if *refusal == missing));
    assert_eq!(state.decisions.iter().count(), 0);
    assert_eq!(title(&state, case(1)), "von Kim");

    // Die Frage ist noch offen, der Admin kann sie beantworten.
    admin.answer(case(1), &Answer::KeepMine).await;
    let state = converge(&server, &[&admin, &user]).await;
    assert_eq!(state.decisions.iter().count(), 1);
}

/// Der Abbruch trifft, bevor der Server die Änderung hat.
#[tokio::test]
async fn interruption_before_the_server_stores_loses_nothing() {
    let server = Server::start(EDIT).await;
    let proxy = Proxy::start(&server).await;
    let mut one = Device::new(&server, ALEX).await;
    one.connect(&proxy.address()).await;
    one.online().await;

    proxy.set(Mode::SwallowUp);
    let digest = one.write(case(1), "title", "x").await;
    proxy.swallowed().await;
    proxy.set(Mode::Down);
    assert_eq!(count(&server.store.snapshot().await.unwrap()), 0);
    assert_eq!(one.waiting().await, [digest]);

    proxy.set(Mode::Open);
    assert_eq!(count(&converge(&server, &[&one]).await), 1);
}

/// Der Server hat gespeichert, aber das Gerät erfährt es nicht.
#[tokio::test]
async fn interruption_before_the_confirmation_arrives_stores_only_once() {
    let server = Server::start(EDIT).await;
    let proxy = Proxy::start(&server).await;
    let mut one = Device::new(&server, ALEX).await;
    let mut two = Device::new(&server, ALEX).await;
    two.connect(&server.address()).await;
    one.connect(&proxy.address()).await;
    one.online().await;

    proxy.set(Mode::SwallowDown);
    let entry = one.write(case(1), "title", "x").await;
    converge(&server, &[&two]).await;
    eventually("der Server hat gespeichert", async || {
        (count(&server.store.snapshot().await.unwrap()) == 1).then_some(())
    })
    .await;
    proxy.set(Mode::Down);
    assert_eq!(one.waiting().await, [entry]);

    proxy.set(Mode::Open);
    assert_eq!(count(&converge(&server, &[&one, &two]).await), 1);
    let confirmations = server.store.confirmations_after(0, 10).await.unwrap();
    assert_eq!(confirmations.len(), 1);
}

/// Das Gerät hat die Bestätigung schon.
#[tokio::test]
async fn interruption_after_the_confirmation_repeats_nothing() {
    let server = Server::start(EDIT).await;
    let proxy = Proxy::start(&server).await;
    let mut one = Device::new(&server, ALEX).await;
    one.connect(&proxy.address()).await;
    one.write(case(1), "title", "x").await;
    converge(&server, &[&one]).await;

    proxy.set(Mode::Down);
    one.offline().await;
    let entry = one.write(case(1), "title", "y").await;
    assert_eq!(one.waiting().await, [entry]);
    proxy.set(Mode::Open);
    assert_eq!(count(&converge(&server, &[&one]).await), 2);
}

/// Bricht die Verbindung nach jeder möglichen Datenmenge ab, in kleinen
/// Schritten von der Anmeldung bis nach der letzten Bestätigung.
#[tokio::test]
async fn interruption_at_any_point_neither_loses_nor_duplicates() {
    // Mehrere kleine Gruppen, weil jedes Gerät alles aus seiner Gruppe speichert.
    let cuts: usize = join_all((0..5).map(interrupt_a_group)).await.iter().sum();
    // Sonst prüfte der Test keine Abbrüche.
    assert!(cuts >= 20, "{cuts}");
}

/// Acht Geräte an einem Server, deren Leitung jeweils an einer anderen Stelle
/// abreißt. Liefert, wie viele wirklich abgerissen sind.
async fn interrupt_a_group(group: usize) -> usize {
    const STEP: usize = 150;
    const SIZE: usize = 8;
    let server = Server::start(EDIT).await;
    let devices = join_all((0..SIZE).map(async |index| {
        let proxy = Proxy::start(&server).await;
        // Verteilt, damit jede Gruppe frühe und späte Abbrüche hat.
        proxy.cut_once_after((index * 5 + group) * STEP);
        let mut device = Device::new(&server, ALEX).await;
        for field in ["title", "note", "place"] {
            device.write(case(100 + index as u128), field, "x").await;
        }
        device.connect(&proxy.address()).await;
        eventually("der Postausgang ist leer", async || {
            device.waiting().await.is_empty().then_some(())
        })
        .await;
        (device, proxy)
    }))
    .await;
    let cuts = devices.iter().filter(|(_, proxy)| proxy.was_cut()).count();
    let devices: Vec<_> = devices.iter().map(|(device, _)| device).collect();
    let state = converge(&server, &devices).await;
    assert_eq!(count(&state), SIZE * 3);
    let confirmations = server.store.confirmations_after(0, 1000).await.unwrap();
    let numbers: Vec<_> = confirmations.iter().map(|c| c.place.number).collect();
    assert_eq!(numbers, (1..=SIZE as u64 * 3).collect::<Vec<_>>());
    cuts
}

#[tokio::test]
async fn change_without_permission_is_refused_and_the_device_learns_why() {
    let server = Server::start(&[]).await;
    let mut user = Device::new(&server, ALEX).await;
    let mut admin = Device::new(&server, KIM).await;
    let entry = user.write(case(1), "title", "verboten").await;
    user.connect(&server.address()).await;
    admin.connect(&server.address()).await;
    let missing = Refusal::MissingPermission(Permission::EditProjects);
    let refused = eventually("die Ablehnung kommt an", async || {
        let refused = user.store.refused().await.unwrap();
        (!refused.is_empty()).then_some(refused)
    })
    .await;
    assert_eq!(refused, [(entry, missing)]);
    assert_eq!(count(&converge(&server, &[&user, &admin]).await), 0);

    // Rechte wirken sofort, auch auf offenen Verbindungen.
    server.allow(EDIT).await;
    user.write(case(1), "title", "erlaubt").await;
    assert_eq!(count(&converge(&server, &[&user, &admin]).await), 1);
    server.allow(&[Permission::ReadProjects]).await;
    user.write(case(1), "title", "wieder verboten").await;
    eventually("die zweite Ablehnung kommt an", async || {
        (user.store.refused().await.unwrap().len() == 2).then_some(())
    })
    .await;
    assert_eq!(count(&converge(&server, &[&user, &admin]).await), 1);
}

#[tokio::test]
async fn clock_in_the_future_does_not_win_forever() {
    const YEAR: u64 = 365 * 24 * 60 * 60 * 1000;
    let server = Server::start(EDIT).await;
    let mut wrong = Device::new(&server, ALEX).await;
    let mut right = Device::new(&server, ALEX).await;
    wrong.clock_error = YEAR;
    wrong.write(case(1), "title", "falsche Uhr").await;
    wrong
        .write(case(1), "title", "falsche Uhr, zweiter Stand")
        .await;
    wrong.connect(&server.address()).await;
    right.connect(&server.address()).await;
    let state = converge(&server, &[&wrong, &right]).await;
    assert_eq!(title(&state, case(1)), "falsche Uhr, zweiter Stand");
    assert!(state.history.latest_timestamp().unwrap().time() <= now());

    right.write(case(1), "title", "richtige Uhr").await;
    let state = converge(&server, &[&wrong, &right]).await;
    assert_eq!(title(&state, case(1)), "richtige Uhr");

    // Das Gerät kennt jetzt seine Abweichung.
    let clock = wrong.sync.as_ref().unwrap().status().borrow().clone();
    let local = WallTime::from_unix_millis(now().as_unix_millis() + 1000);
    assert!(clock.correct(local) <= local);
}

#[tokio::test]
async fn entry_that_is_too_large_does_not_block_the_others() {
    let server = Server::start(EDIT).await;
    let mut one = Device::new(&server, ALEX).await;
    let mut two = Device::new(&server, ALEX).await;
    let too_large = one.write(case(1), "note", &"x".repeat(1024 * 1024)).await;
    // Zusammen mehr als eine Nachricht fasst.
    for index in 0..12 {
        one.write(case(index), "note", &"ä".repeat(400_000)).await;
    }
    one.connect(&server.address()).await;
    two.connect(&server.address()).await;
    assert_eq!(count(&converge(&server, &[&one, &two]).await), 12);
    assert_eq!(
        one.store.refused().await.unwrap(),
        [(too_large, Refusal::TooLarge)]
    );
}

#[tokio::test]
async fn changes_of_another_person_wait_until_they_sign_in() {
    let server = Server::start(EDIT).await;
    let mut shared = Device::new(&server, ALEX).await;
    let from_alex = shared.write(case(1), "title", "von Alex").await;
    shared.person = KIM;
    shared.write(case(2), "title", "von Kim").await;
    shared.connect(&server.address()).await;
    eventually("nur die Änderung von Alex wartet noch", async || {
        (shared.waiting().await == [from_alex.clone()]).then_some(())
    })
    .await;
    assert_eq!(count(&server.store.snapshot().await.unwrap()), 1);
    shared.person = ALEX;
    shared.connect(&server.address()).await;
    assert_eq!(count(&converge(&server, &[&shared]).await), 2);
}

#[tokio::test]
async fn ended_session_stops_the_connection() {
    let server = Server::start(EDIT).await;
    let mut device = Device::new(&server, ALEX).await;
    device.connect(&server.address()).await;
    device.online().await;
    server.sign_out(ALEX).await;
    let entry = device.write(case(1), "title", "x").await;
    let problem = device.stopped().await;
    assert!(matches!(*problem, Problem::Fault(Fault::NotSignedIn)));
    // Auch ein neuer Versuch scheitert, und die Änderung wartet weiter.
    device.connect(&server.address()).await;
    assert!(matches!(*device.stopped().await, Problem::NotSignedIn));
    assert_eq!(device.waiting().await, [entry]);
    assert_eq!(count(&server.store.snapshot().await.unwrap()), 0);
}

/// Rechte gelten sofort, auch wenn das Gerät die ganze Zeit verbunden bleibt.
#[tokio::test]
async fn withdrawn_permission_counts_on_an_open_connection() {
    let server = Server::start(EDIT).await;
    let mut device = Device::new(&server, ALEX).await;
    device.connect(&server.address()).await;
    device.write(case(1), "title", "erlaubt").await;
    converge(&server, &[&device]).await;

    server.allow(&[]).await;
    device.write(case(1), "title", "verboten").await;
    let refused = eventually("die Ablehnung kommt an", async || {
        let refused = device.store.refused().await.unwrap();
        (!refused.is_empty()).then_some(refused)
    })
    .await;
    assert_eq!(refused.len(), 1);
    device.online().await;
    let snapshot = server.store.snapshot().await.unwrap();
    assert_eq!(title(&snapshot, case(1)), "erlaubt");

    server.allow(EDIT).await;
    device.write(case(1), "title", "wieder erlaubt").await;
    let state = converge(&server, &[&device]).await;
    assert_eq!(title(&state, case(1)), "wieder erlaubt");
}

/// Ohne eigene Nachricht des Geräts und ohne auf das nächste Lebenszeichen zu
/// warten.
#[tokio::test]
async fn blocking_an_account_disconnects_its_devices_at_once() {
    let body = format!(r#"{{"account":"{ALEX}","blocked":true}}"#);
    disconnects_alex_at_once("PUT /api/accounts/blocked", &body).await;
}

#[tokio::test]
async fn deleting_an_account_disconnects_its_devices_at_once() {
    disconnects_alex_at_once(&format!("DELETE /api/accounts/{ALEX}"), "").await;
}

/// Kims Anfrage trennt Alex, aber nicht Kim selbst.
async fn disconnects_alex_at_once(request: &str, body: &str) {
    let server = Server::start(EDIT).await;
    let mut alex = Device::new(&server, ALEX).await;
    let mut kim = Device::new(&server, KIM).await;
    for device in [&mut alex, &mut kim] {
        device.connect(&server.address()).await;
        device.online().await;
    }
    // Hier käme sonst zufällig das erste Lebenszeichen dazwischen.
    tokio::time::sleep(Duration::from_secs(1)).await;

    let start = Instant::now();
    let answer = send_as_kim(&server, request, body).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    let problem = alex.stopped().await;
    assert!(matches!(*problem, Problem::Fault(Fault::NotSignedIn)));
    assert!(start.elapsed() < Duration::from_secs(10));
    kim.online().await;
}

/// Schickt eine Anfrage wie `DELETE /pfad` als Kim und liefert die Antwort.
async fn send_as_kim(server: &Server, request: &str, body: &str) -> String {
    let request = format!(
        "{request} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Cookie: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        server.cookie(KIM).await,
        body.len()
    );
    let mut stream = TcpStream::connect(server.socket_address()).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn devices_reconnect_after_a_server_restart() {
    let mut server = Server::start(EDIT).await;
    let proxy = Proxy::start(&server).await;
    let mut one = Device::new(&server, ALEX).await;
    one.connect(&proxy.address()).await;
    one.write(case(1), "title", "vorher").await;
    converge(&server, &[&one]).await;
    server.stop().await;
    one.offline().await;
    one.write(case(1), "title", "währenddessen").await;

    server.restart().await;
    proxy.forward_to(&server);
    let state = converge(&server, &[&one]).await;
    assert_eq!(title(&state, case(1)), "währenddessen");
    assert_eq!(count(&state), 2);
}

/// Eine Verbindung, die sich nicht wie die App verhalten muss.
struct Raw {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    key: SecretKey,
    understands_withheld: bool,
    understands_hidden_bookings: bool,
}

impl Raw {
    async fn open(server: &Server, person: Id) -> Self {
        let url = server.address().replace("http", "ws") + "/api/sync";
        let mut request = url.into_client_request().unwrap();
        let cookie = server.cookie(person).await.parse().unwrap();
        request.headers_mut().insert("cookie", cookie);
        let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let key = SecretKey::from_bytes(&[42; 32]);
        Self {
            socket,
            key,
            understands_withheld: false,
            understands_hidden_bookings: false,
        }
    }

    async fn send(&mut self, message: &ClientMessage) {
        let text = Message::text(message.to_json());
        self.socket.send(text).await.unwrap();
    }

    async fn receive(&mut self) -> ServerMessage {
        loop {
            let message = tokio::time::timeout(PATIENCE, self.socket.next()).await;
            if let Message::Text(text) = message.unwrap().unwrap().unwrap() {
                return ServerMessage::from_json(&text).unwrap();
            }
        }
    }

    /// Prüft, dass der Server auf das Ende der Verbindung wartet.
    ///
    /// Legte er sofort auf, käme bei Geräten unter Windows statt des Grundes oft
    /// nur „Verbindung zurückgesetzt“ an.
    async fn closes_cleanly(mut self) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.send(&ClientMessage::Push(vec![])).await;
        let mut was_closed = false;
        while let Some(message) = tokio::time::timeout(PATIENCE, self.socket.next())
            .await
            .unwrap()
        {
            was_closed |= message.unwrap().is_close();
        }
        assert!(was_closed);
    }

    async fn hello(&mut self, versions: Vec<u32>) -> ServerMessage {
        let hello = Hello {
            versions,
            device: self.key.public(),
            nonce: [1; 32],
        };
        self.send(&ClientMessage::Hello(hello)).await;
        self.receive().await
    }

    /// Meldet sich mit `versions` an und unterschreibt mit `key`.
    async fn sign_in(&mut self, versions: Vec<u32>, key: &SecretKey) -> ServerMessage {
        let ServerMessage::Welcome(welcome) = self.hello(versions.clone()).await else {
            panic!("keine Begrüßung");
        };
        let handshake = handshake(&welcome, versions, self.key.public());
        handshake.verify_server(&welcome.signature).unwrap();
        self.send(&ClientMessage::Proof(Proof {
            signature: handshake.sign_as_device(key),
            last: None,
            data_state: None,
            withheld: self.understands_withheld.then(Vec::new),
            understands_lists: false,
            understands_hidden_bookings: self.understands_hidden_bookings,
        }))
        .await;
        self.receive().await
    }

    async fn signed_in(server: &Server, person: Id) -> Self {
        let mut raw = Self::open(server, person).await;
        let key = raw.key.clone();
        assert!(is_ready(&raw.sign_in(vec![1], &key).await));
        raw
    }

    fn change(&self, author: Id, device: Id) -> Entry {
        Entry::Change(ChangeContent {
            timestamp: Timestamp::from_parts(now(), 0, device),
            id: Id::from_u128(1),
            author,
            object: case(1),
            action: Action::Set {
                field: Field::new("title"),
                value: Value::Empty,
            },
            seen: BTreeSet::new(),
            seen_decisions: BTreeSet::new(),
        })
    }
}

fn is_ready(answer: &ServerMessage) -> bool {
    matches!(answer, ServerMessage::Ready { resumed: true, .. })
}

fn handshake(welcome: &Welcome, offered: Vec<u32>, device: ep_sync::PublicKey) -> Handshake {
    Handshake {
        offered,
        version: welcome.version,
        device,
        device_nonce: [1; 32],
        server: welcome.server,
        server_nonce: welcome.nonce,
        standing: welcome.standing,
        term: welcome.term,
        time: welcome.time,
        account: welcome.account,
    }
}

#[tokio::test]
async fn server_does_not_believe_author_device_or_signature() {
    let server = Server::start(EDIT).await;
    let other_key = SecretKey::from_bytes(&[43; 32]);
    let raw = Raw::signed_in(&server, ALEX).await;
    let own = raw.key.public().id();
    let someone_else = raw.change(KIM, own);
    let other_device = raw.change(ALEX, other_key.public().id());
    let honest = raw.change(ALEX, own);
    let mut changed = SignedEntry::new(honest.clone(), &raw.key);
    let later = Timestamp::from_parts(WallTime::from_unix_millis(1), 0, own);
    changed.entry = changed.entry.with_timestamp(later);
    for (entry, expected) in [
        (SignedEntry::new(someone_else, &raw.key), Fault::WrongSender),
        (SignedEntry::new(other_device, &raw.key), Fault::WrongSender),
        (
            SignedEntry::new(honest.clone(), &other_key),
            Fault::BadSignature,
        ),
        (changed, Fault::BadSignature),
    ] {
        let mut raw = Raw::signed_in(&server, ALEX).await;
        raw.send(&ClientMessage::Push(vec![entry])).await;
        assert_eq!(raw.receive().await, ServerMessage::Fault(expected));
        raw.closes_cleanly().await;
    }
    assert_eq!(count(&server.store.snapshot().await.unwrap()), 0);

    // Ohne Fehler geht derselbe Weg. Der Server sagt nicht, dass Alex
    // entscheiden darf, denn das Recht fehlt.
    let mut raw = raw;
    raw.send(&ClientMessage::Push(vec![SignedEntry::new(
        honest, &raw.key,
    )]))
    .await;
    let ServerMessage::Confirmed(receipts) = raw.receive().await else {
        panic!("keine Bestätigung");
    };
    assert!(!receipts[0].confirmation.accepted.may_resolve);
}

/// Eine App von vor der Zugriffsprüfung bekommt keine Dateinamen, sondern die
/// Aufforderung, sie zu aktualisieren. Alles andere geht mit ihr wie bisher.
#[tokio::test]
async fn older_app_never_gets_files_it_may_not_show() {
    let server = Server::start(EDIT).await;
    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    kim.write(case(1), "title", "Aufgabe").await;
    converge(&server, &[&kim]).await;
    let mut old = Raw::signed_in(&server, ALEX).await;
    assert!(matches!(old.receive().await, ServerMessage::Confirmed(_)));

    kim.write(case(2), "file.name", "Geheim.pdf").await;
    assert_eq!(old.receive().await, ServerMessage::Fault(Fault::Version));
    old.closes_cleanly().await;
    let mut admin = Raw::signed_in(&server, KIM).await;
    assert!(matches!(admin.receive().await, ServerMessage::Confirmed(_)));
}

/// Eine App von vor dem Rollentausch hielte den neuen Server 1 für einen fremden. Sie
/// bekommt stattdessen die Aufforderung, sie zu aktualisieren.
#[tokio::test]
async fn older_app_is_told_to_update_after_the_roles_changed() {
    let mut server = Server::start(EDIT).await;
    let former = SecretKey::from_bytes(&[44; 32]);
    let own = device_key(&server.store).await.unwrap();
    let main_server = |key: &SecretKey, port: u16| MainServer {
        key: key.public().into(),
        address: format!("http://127.0.0.1:{port}"),
    };
    // Dort lauscht niemand.
    let (one, two) = (main_server(&former, 9), main_server(&own, 10));
    let before = ServerList::new(one.clone());
    let term = Term {
        promotions: 0,
        revision: 1,
    };
    let swapped = ServerList::from_parts(term, two, Some(one)).unwrap();
    let lists = [former.sign_list(before), former.sign_list(swapped)];
    assert!(server.store.add_server_lists(None, &lists).await.unwrap());
    server.stop().await;
    server.restart().await;

    let mut old = Raw::open(&server, ALEX).await;
    let key = old.key.clone();
    let answer = old.sign_in(vec![1], &key).await;
    assert_eq!(answer, ServerMessage::Fault(Fault::Version));
    old.closes_cleanly().await;
    let mut current = Device::new(&server, ALEX).await;
    current.connect(&server.address()).await;
    current.write(case(1), "title", "geht").await;
    converge(&server, &[&current]).await;
}

/// Was über die Leitung geht, verrät weder Namen noch Kennung oder Prüfsumme.
#[tokio::test]
async fn placeholder_says_nothing_about_the_file() {
    let server = Server::start(EDIT).await;
    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    let secret = case(0xabcdef);
    // Kürzere Texte stehen manchmal zufällig in einer Prüfsumme oder Unterschrift.
    let (id, hash) = (secret.object.to_string(), "ab".repeat(32));
    let content = format!("{hash} 77");
    server.has_uploaded(KIM, content.parse().unwrap()).await;
    kim.write(secret, "file.name", "Geheim.pdf").await;
    kim.write(secret, "file.content", &content).await;
    converge(&server, &[&kim]).await;

    let mut raw = Raw::open(&server, ALEX).await;
    raw.understands_withheld = true;
    let key = raw.key.clone();
    assert!(is_ready(&raw.sign_in(vec![1], &key).await));
    let mut places = 0;
    while places < 2 {
        let message = raw.receive().await;
        let text = message.to_json();
        for part in ["Geheim", "file.", &hash, " 77", &id] {
            assert!(!text.contains(part), "{text}");
        }
        let ServerMessage::Withheld(withheld) = message else {
            panic!("{message:?}");
        };
        places += withheld.len();
    }
}

/// Von einem verborgenen Projekt kommen nur Material, Menge und Zeitraum an, und nur
/// bei Geräten, die das verstehen.
#[tokio::test]
async fn hidden_project_reveals_only_the_material_it_needs() {
    let server = Server::start(&[Permission::ReadMaterial]).await;
    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    let project = Id::from_u128(0xabcdef);
    let entry = ObjectRef {
        project,
        object: Id::from_u128(0xfedcba),
    };
    let material = Id::from_u128(0x123456);
    kim.write(Project::object(project), "name", "Geheime Gala")
        .await;
    kim.write(Project::object(project), "location", "Geheime Halle")
        .await;
    for (field, value) in [
        ("packing.material", Value::Id(material)),
        ("packing.quantity", Value::Integer(8)),
    ] {
        let field = Field::new(field);
        kim.change(entry, Action::Set { field, value }).await;
    }
    converge(&server, &[&kim]).await;

    for understands_hidden_bookings in [true, false] {
        let mut raw = Raw::open(&server, ALEX).await;
        raw.understands_withheld = true;
        raw.understands_hidden_bookings = understands_hidden_bookings;
        let key = raw.key.clone();
        assert!(is_ready(&raw.sign_in(vec![1], &key).await));
        let mut places = 0;
        while places < 4 {
            let message = raw.receive().await;
            let ServerMessage::Withheld(withheld) = message else {
                panic!("{message:?}");
            };
            places += withheld.len();
        }
        if understands_hidden_bookings {
            let expected = format!(
                r#"{{"type":"hidden_bookings","bookings":[{{"material":"{material}","quantity":8}}]}}"#
            );
            assert_eq!(raw.receive().await.to_json(), expected);
        }
        // Danach kommt nichts mehr, bis sich etwas ändert.
        let more = tokio::time::timeout(Duration::from_millis(300), raw.receive()).await;
        assert!(more.is_err(), "{more:?}");
    }
}

/// Zurückbringen darf jeder Angemeldete alles, aber nur, was dieser Server selbst
/// endgültig bestätigt hatte.
#[tokio::test]
async fn returned_entry_needs_a_genuine_final_confirmation() {
    let server = Server::start(EDIT).await;
    let key = device_key(&server.store).await.unwrap();
    let raw = Raw::signed_in(&server, ALEX).await;
    let entry = raw.change(KIM, Id::from_u128(0xb));
    let returned = |signer: &SecretKey, standing| {
        let accepted = Accepted {
            written_at: entry.timestamp(),
            entry: entry.clone(),
            may_resolve: true,
        };
        let device_signature = Signature::from_bytes([1]);
        let place = Place {
            term: Term::default(),
            number: 5,
        };
        let sign = Receipt::sign;
        Receipt {
            standing,
            confirmation: Confirmation {
                server_signature: sign(signer, standing, &accepted, &device_signature, place),
                accepted,
                device_signature,
                place,
            },
        }
    };
    let mut changed = returned(&key, Standing::Final);
    changed.confirmation.accepted.may_resolve = false;
    for wrong in [
        returned(&raw.key, Standing::Final),
        returned(&key, Standing::Provisional),
        changed,
    ] {
        let mut raw = Raw::signed_in(&server, ALEX).await;
        raw.send(&ClientMessage::Return(vec![wrong])).await;
        let fault = ServerMessage::Fault(Fault::BadSignature);
        assert_eq!(raw.receive().await, fault);
    }
    assert_eq!(count(&server.store.snapshot().await.unwrap()), 0);

    let mut raw = raw;
    let genuine = returned(&key, Standing::Final);
    raw.send(&ClientMessage::Return(vec![genuine.clone()]))
        .await;
    let ServerMessage::Confirmed(receipts) = raw.receive().await else {
        panic!("keine Bestätigung");
    };
    let confirmed = &receipts[0].confirmation;
    assert_eq!(confirmed.accepted, genuine.confirmation.accepted);
    assert_eq!(confirmed.place.number, 1);
}

#[tokio::test]
async fn device_must_prove_its_key_and_share_a_version() {
    let server = Server::start(EDIT).await;
    let mut raw = Raw::open(&server, ALEX).await;
    let other_key = SecretKey::from_bytes(&[43; 32]);
    let answer = raw.sign_in(vec![1], &other_key).await;
    assert_eq!(answer, ServerMessage::Fault(Fault::BadSignature));

    for versions in [vec![], vec![0], vec![2, 3]] {
        let mut raw = Raw::open(&server, ALEX).await;
        let answer = raw.hello(versions).await;
        assert_eq!(answer, ServerMessage::Fault(Fault::Version));
        raw.closes_cleanly().await;
    }
    // Ein neueres Gerät, das die vorherige Version noch kann.
    let mut raw = Raw::open(&server, ALEX).await;
    let key = raw.key.clone();
    let answer = raw.sign_in(vec![1, 2], &key).await;
    assert!(is_ready(&answer));

    // Vor der Anmeldung nimmt der Server nichts anderes an.
    let mut raw = Raw::open(&server, ALEX).await;
    raw.send(&ClientMessage::Push(vec![])).await;
    let answer = raw.receive().await;
    assert_eq!(answer, ServerMessage::Fault(Fault::BadMessage));
}

#[tokio::test]
async fn connection_needs_a_session_and_the_own_website() {
    let server = Server::start(EDIT).await;
    let cookie = server.cookie(ALEX).await;
    for (cookie, site, expected) in [
        ("", None, Some(401)),
        (&*cookie, Some("cross-site"), Some(403)),
        (&*cookie, Some("same-site"), Some(403)),
        (&*cookie, Some("same-origin"), None),
        (&*cookie, None, None),
    ] {
        let url = server.address().replace("http", "ws") + "/api/sync";
        let mut request = url.into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert("cookie", cookie.parse().unwrap());
        if let Some(site) = site {
            headers.insert("sec-fetch-site", site.parse().unwrap());
        }
        let status = match tokio_tungstenite::connect_async(request).await {
            Ok(_) => None,
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                Some(response.status().as_u16())
            }
            Err(error) => panic!("{error}"),
        };
        assert_eq!(status, expected, "{site:?}");
    }
}

#[tokio::test]
async fn unreachable_server_is_reported_and_tried_again() {
    let server = Server::start(EDIT).await;
    let proxy = Proxy::start(&server).await;
    proxy.set(Mode::Down);
    let mut device = Device::new(&server, ALEX).await;
    device.write(case(1), "title", "x").await;
    device.connect(&proxy.address()).await;
    let Link::Offline(problem) = device.offline().await else {
        panic!("nicht getrennt");
    };
    assert_eq!(problem.to_string(), "Der Server ist nicht erreichbar");
    proxy.set(Mode::Open);
    assert_eq!(count(&converge(&server, &[&device]).await), 1);
}

#[tokio::test]
async fn second_address_is_used_when_the_first_fails() {
    let server = Server::start(EDIT).await;
    let proxy = Proxy::start(&server).await;
    proxy.set(Mode::Down);
    let mut device = Device::new(&server, ALEX).await;
    device.write(case(1), "title", "x").await;
    device
        .connect_to(vec![proxy.address(), server.address()])
        .await;
    assert_eq!(count(&converge(&server, &[&device]).await), 1);
}

/// Als wären die Änderungen über das lokale Netz oder Server 2 gekommen.
async fn receive_from(device: &Device, entries: &[Entry]) {
    let changes: Vec<Change> = entries
        .iter()
        .map(|entry| match entry {
            Entry::Change(content) => Change {
                content: content.clone(),
                signature: Some(Signature::from_bytes([1])),
            },
            Entry::Decision(_) => unreachable!(),
        })
        .collect();
    let digest =
        |change: &ChangeContent| EntryDigest::of(&Entry::Change(change.clone())).to_bytes();
    device.store.save_foreign(&changes, digest).await.unwrap();
}

/// Kennungen der fremden Änderungen, die hier noch unbestätigt stehen.
async fn unconfirmed(device: &Device) -> BTreeSet<Id> {
    device.store.snapshot().await.unwrap().unconfirmed
}

fn ids(entries: &[Entry]) -> BTreeSet<Id> {
    let ids = entries.iter().map(|entry| match entry {
        Entry::Change(change) => change.id,
        Entry::Decision(_) => unreachable!(),
    });
    ids.collect()
}

#[tokio::test]
async fn refused_changes_of_others_disappear_everywhere() {
    let mut server = Server::start(EDIT).await;
    let mut author = Device::new(&server, ALEX).await;
    let mut away = Device::new(&server, ALEX).await;
    let mut early = Device::new(&server, KIM).await;
    let mut late = Device::new(&server, KIM).await;
    let refused = [
        author.write(case(1), "title", "abgelehnt").await,
        author.write(case(1), "note", "auch").await,
    ];
    let undecided = [away.write(case(2), "title", "noch unterwegs").await];
    for device in [&early, &late] {
        receive_from(device, &refused).await;
        receive_from(device, &undecided).await;
    }

    // Dieses Gerät fragt, bevor der Server die Änderungen überhaupt kennt.
    early.connect(&server.address()).await;
    early.online().await;
    early.write(case(3), "title", "von Kim").await;
    eventually("Kims Änderung ist bestätigt", async || {
        (unconfirmed(&early).await.len() == 3).then_some(())
    })
    .await;

    server.allow(&[]).await;
    author.connect(&server.address()).await;
    eventually("nur das Unentschiedene bleibt", async || {
        (unconfirmed(&early).await == ids(&undecided)).then_some(())
    })
    .await;
    // Beim Verfasser bleiben sie mit dem Grund. Er kann es später erfahren als die
    // anderen.
    let reason = Refusal::MissingPermission(Permission::EditProjects);
    let kept = eventually("der Verfasser kennt beide Ablehnungen", async || {
        let kept = author.store.refused().await.unwrap();
        (kept.len() == 2).then_some(kept)
    })
    .await;
    assert!(
        kept.iter()
            .all(|(entry, why)| { refused.contains(entry) && *why == reason })
    );

    // Der Server weiß es auch nach einem Neustart noch.
    author.disconnect();
    early.disconnect();
    server.stop().await;
    server.restart().await;
    late.connect(&server.address()).await;
    early.connect(&server.address()).await;
    for device in [&early, &late] {
        eventually("auch später verschwinden sie", async || {
            (unconfirmed(device).await == ids(&undecided)).then_some(())
        })
        .await;
    }
    // Kommen sie auf einer offenen Verbindung noch einmal an, genauso.
    receive_from(&early, &refused).await;
    eventually("und sie bleiben weg", async || {
        (unconfirmed(&early).await == ids(&undecided)).then_some(())
    })
    .await;

    server.allow(EDIT).await;
    away.connect(&server.address()).await;
    let state = converge(&server, &[&early, &late, &away]).await;
    assert_eq!(count(&state), 2);
}

#[tokio::test]
async fn accepted_change_of_others_stays_even_if_asked_about() {
    let server = Server::start(EDIT).await;
    let mut author = Device::new(&server, ALEX).await;
    let mut other = Device::new(&server, KIM).await;
    let entry = author.write(case(1), "title", "angenommen").await;
    receive_from(&other, std::slice::from_ref(&entry)).await;
    other.connect(&server.address()).await;
    other.online().await;
    author.connect(&server.address()).await;
    converge(&server, &[&author, &other]).await;

    // Selbst eine falsche Notiz auf dem Server löscht nichts Bestätigtes.
    let digest = ep_sync::EntryDigest::of(&entry).to_bytes();
    let refusals = [(digest, Refusal::Outdated)];
    server.store.remember_refusals(&refusals).await.unwrap();
    author.write(case(2), "title", "danach").await;
    let state = converge(&server, &[&author, &other]).await;
    assert_eq!(count(&state), 2);
}
