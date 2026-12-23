//! Prüft den zweiten Hauptserver mit zwei echten Servern über das Netz.

mod common;

use std::{
    cell::RefCell,
    fs,
    io::{self, Read, Write},
    sync::LazyLock,
};

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};

use common::{
    ALEX, Device, KIM, Mode, Proxy, Server, case, eventually, http, noise, put_file, title,
};
use ep_core::{Id, MainServer, Permission, ServerList, Term};
use ep_store::{ContentHash, LocalLogin, Store};
use ep_sync::{
    PublicKey, SecretKey,
    client::device_key,
    peer::{
        FirstMessage, Hex, Lost, PeerFault, PeerHandshake, PeerReceiver, PeerSender,
        SUPPORTED_VERSIONS, SecondMessage, Side, connect,
    },
};
use serde_json::{Value, json};

const EDIT: &[Permission] = &[
    Permission::ReadProjects,
    Permission::EditProjects,
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::DownloadFiles,
];

/// Zwei Server und die Leitung von Server 1 zu Server 2.
struct Pair {
    first: Server,
    second: Server,
    line: Proxy,
    /// Anmeldung des Admins. Nur eine, weil auch jede neue kopiert wird.
    admin: String,
}

impl Pair {
    /// Beide laufen, sind aber noch nicht verbunden.
    async fn new() -> Self {
        LazyLock::force(&LOGGING);
        let first = Server::start(EDIT).await;
        let second = Server::start_empty().await;
        let line = Proxy::start(&second).await;
        Self {
            admin: first.cookie(KIM).await,
            first,
            second,
            line,
        }
    }

    async fn connected() -> Self {
        let pair = Self::new().await;
        let (status, body) = pair.pair(pair.second.code()).await;
        assert_eq!(status, 201, "{body}");
        pair
    }

    fn body(&self, code: &str) -> Value {
        json!({
            "address": self.line.address(),
            "code": code,
            "own_address": self.first.address(),
        })
    }

    async fn pair(&self, code: &str) -> (u16, Value) {
        let path = "/api/main-servers/second";
        send(&self.first, "POST", path, &self.admin, &self.body(code)).await
    }

    async fn status(&self) -> Value {
        let (status, body) = send(
            &self.first,
            "GET",
            "/api/main-servers",
            &self.admin,
            &Value::Null,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        body["second"].clone()
    }

    async fn complete(&self) {
        eventually("die Kopie ist vollständig", async || {
            (self.status().await["is_complete"] == true).then_some(())
        })
        .await;
    }

    async fn problem(&self, expected: &str) -> Value {
        eventually(expected, async || {
            let status = self.status().await;
            let problem = status["problem"].as_str()?;
            problem.contains(expected).then(|| status.clone())
        })
        .await
    }

    /// Wartet und vergleicht dann wirklich alles.
    async fn assert_same(&self) {
        eventually("beide Server haben dasselbe", async || {
            let (one, two) = (&self.first, &self.second);
            let is_same = one.store.snapshot().await.unwrap()
                == two.store.snapshot().await.unwrap()
                && one.store.confirmations_after(0, 100_000).await.unwrap()
                    == two.store.confirmations_after(0, 100_000).await.unwrap()
                && one.store.server_copy().await.unwrap().tables
                    == two.store.server_copy().await.unwrap().tables
                && one.store.server_lists().await.unwrap()
                    == two.store.server_lists().await.unwrap()
                && contents(one) == contents(two);
            is_same.then_some(())
        })
        .await;
    }
}

/// Alle Dateien mit ihrem Inhalt.
fn contents(server: &Server) -> Vec<(ContentHash, Vec<u8>)> {
    let mut found: Vec<_> = server
        .files()
        .list()
        .unwrap()
        .into_iter()
        .map(|(hash, _)| {
            let mut bytes = Vec::new();
            let stored = server.files().find(hash).unwrap().unwrap();
            stored.open().unwrap().read_to_end(&mut bytes).unwrap();
            (hash, bytes)
        })
        .collect();
    found.sort_unstable();
    found
}

fn put(server: &Server, bytes: &[u8]) -> ContentHash {
    put_file(server.files(), bytes)
}

async fn request(
    server: &Server,
    method: &str,
    path: &str,
    person: Id,
    body: &Value,
) -> (u16, Value) {
    let cookie = server.cookie(person).await;
    send(server, method, path, &cookie, body).await
}

async fn send(
    server: &Server,
    method: &str,
    path: &str,
    cookie: &str,
    body: &Value,
) -> (u16, Value) {
    let answer = http(server.socket_address(), method, path, cookie, body).await;
    (answer.status, answer.body)
}

/// Was der neue Server fragt, siehe `src/main_servers/request.rs`.
impl Pair {
    async fn join_with(&self, code: &str, first_address: &str) -> (u16, Value) {
        let body = json!({
            "code": code,
            "first_address": first_address,
            "own_address": self.line.address(),
        });
        send(&self.second, "POST", "/api/setup/second", "", &body).await
    }

    async fn join(&self) -> (u16, Value) {
        let address = self.first.address();
        self.join_with(self.second.code(), &address).await
    }

    /// Fragt an und liefert die Zahl, die der neue Server zeigt.
    async fn number(&self) -> String {
        let (status, body) = self.join().await;
        assert_eq!((status, &body["state"]), (200, &json!("waiting")), "{body}");
        body["number"].as_str().unwrap().to_owned()
    }

    async fn requests(&self) -> Vec<Value> {
        let path = "/api/main-servers";
        let (_, body) = send(&self.first, "GET", path, &self.admin, &Value::Null).await;
        body["requests"].as_array().unwrap().clone()
    }

    async fn only_request(&self) -> Value {
        let requests = self.requests().await;
        assert_eq!(requests.len(), 1, "{requests:?}");
        requests[0]["id"].clone()
    }

    async fn accept(&self, cookie: &str, request: &Value, number: &str) -> (u16, Value) {
        let path = "/api/main-servers/requests/accept";
        let body = json!({ "request": request, "number": number });
        send(&self.first, "POST", path, cookie, &body).await
    }

    async fn is_unpaired(&self) -> bool {
        self.first.store.server_list().await.unwrap().is_none()
            && self.second.store.server_list().await.unwrap().is_none()
    }
}

#[tokio::test]
async fn new_server_asks_and_an_admin_accepts() {
    let pair = Pair::new().await;
    put(&pair.first, b"Rider");
    let number = pair.number().await;
    // Solange niemand entschieden hat, bleibt alles gleich.
    assert_eq!(pair.number().await, number);
    let request = pair.only_request().await;
    let shown = &pair.requests().await[0];
    assert_eq!(shown["address"], json!(pair.line.address()));
    assert_eq!(shown["first_address"], json!(pair.first.address()));
    // Die Zahl verrät Server 1 niemandem, sonst bewiese das Abtippen nichts.
    let all = shown.to_string();
    assert!(!all.contains(&number) && !all.contains(&number.replace(' ', "")));

    let alex = pair.first.cookie(ALEX).await;
    assert_eq!(pair.accept("", &request, &number).await.0, 401);
    assert_eq!(pair.accept(&alex, &request, &number).await.0, 403);
    let path = "/api/main-servers/requests/decline";
    let body = json!({ "request": request });
    for (cookie, status) in [("", 401), (alex.as_str(), 403)] {
        let answer = send(&pair.first, "POST", path, cookie, &body).await;
        assert_eq!(answer.0, status);
    }
    let wrong = if number == "000 000" {
        "000 001"
    } else {
        "000 000"
    };
    assert_eq!(pair.accept(&pair.admin, &request, wrong).await.0, 403);
    assert!(pair.is_unpaired().await);

    let (status, body) = pair.accept(&pair.admin, &request, &number).await;
    assert_eq!(status, 201, "{body}");
    assert!(pair.requests().await.is_empty());
    pair.complete().await;
    pair.assert_same().await;
    let list = pair.first.store.server_list().await.unwrap().unwrap();
    assert_eq!(list.first().address, pair.first.address());
    assert_eq!(list.second().unwrap().address, pair.line.address());

    // Daran erkennt die Website des neuen Servers, dass es geklappt hat.
    let (_, info) = send(&pair.second, "GET", "/api/server", "", &Value::Null).await;
    assert_eq!(info["is_set_up"], true);
    assert_eq!(pair.join().await.0, 409);
    assert_eq!(pair.accept(&pair.admin, &request, &number).await.0, 404);
}

#[tokio::test]
async fn only_who_knows_the_code_can_let_a_new_server_ask() {
    let pair = Pair::new().await;
    let first = pair.first.address();
    let (status, _) = pair.join_with("ABCDE-FGHJK-LMNPQ-RSTUV", &first).await;
    assert_eq!(status, 403);
    assert!(pair.requests().await.is_empty());

    pair.number().await;
    let path = "/api/setup/second/cancel";
    let body = json!({ "code": "falsch" });
    assert_eq!(send(&pair.second, "POST", path, "", &body).await.0, 403);
    // Server 1 ist schon eingerichtet und wird kein zweiter mehr.
    let body = json!({
        "code": pair.first.code(),
        "first_address": pair.second.address(),
        "own_address": first,
    });
    let answer = send(&pair.first, "POST", "/api/setup/second", "", &body).await;
    assert_eq!(answer.0, 409);
}

#[tokio::test]
async fn declined_server_can_ask_again() {
    let pair = Pair::new().await;
    pair.number().await;
    let old = pair.only_request().await;
    let path = "/api/main-servers/requests/decline";
    let body = json!({ "request": old });
    let (status, _) = send(&pair.first, "POST", path, &pair.admin, &body).await;
    assert_eq!(status, 204);
    assert!(pair.requests().await.is_empty());
    let (status, body) = pair.join().await;
    assert_eq!((status, &body["state"]), (200, &json!("declined")));

    let number = pair.number().await;
    let new = pair.only_request().await;
    assert_ne!(new, old);
    assert_eq!(pair.accept(&pair.admin, &new, &number).await.0, 201);
}

#[tokio::test]
async fn cancelled_request_connects_nobody() {
    let pair = Pair::new().await;
    let number = pair.number().await;
    let path = "/api/setup/second/cancel";
    let body = json!({ "code": pair.second.code() });
    assert_eq!(send(&pair.second, "POST", path, "", &body).await.0, 204);

    let request = pair.only_request().await;
    let (status, body) = pair.accept(&pair.admin, &request, &number).await;
    assert_eq!(status, 404, "{body}");
    assert!(pair.requests().await.is_empty());
    assert!(pair.is_unpaired().await);
    // Der Weg mit dem Einmalcode geht weiterhin.
    assert_eq!(pair.pair(pair.second.code()).await.0, 201);
}

/// Jeder kann behaupten, unter der Adresse eines fremden Servers zu laufen. Selbst
/// wenn ein Admin darauf hereinfällt, wird dieser Server nicht verbunden.
#[tokio::test]
async fn foreign_request_does_not_connect_the_new_server() {
    let pair = Pair::new().await;
    pair.number().await;
    let own = pair.only_request().await;
    let body = json!({
        "address": pair.line.address(),
        "first_address": pair.first.address(),
        "secret": "07".repeat(32),
    });
    let path = "/api/main-servers/requests";
    let (status, answer) = send(&pair.first, "POST", path, "", &body).await;
    assert_eq!(status, 200, "{answer}");
    let requests = pair.requests().await;
    let foreign = requests.iter().find(|one| one["id"] != own).unwrap();
    let number = answer["number"].as_str().unwrap();
    let (status, _) = pair.accept(&pair.admin, &foreign["id"], number).await;
    assert_eq!(status, 404);
    assert!(pair.is_unpaired().await);
    assert_eq!(pair.only_request().await, own);
}

#[tokio::test]
async fn request_survives_a_restart_of_the_first_server() {
    let mut pair = Pair::new().await;
    pair.number().await;
    let address = pair.first.address();
    pair.first.stop().await;
    let (status, body) = pair.join_with(pair.second.code(), &address).await;
    assert_eq!(status, 502, "{body}");
    pair.first.restart().await;
    let number = pair.number().await;
    let request = pair.only_request().await;
    assert_eq!(pair.accept(&pair.admin, &request, &number).await.0, 201);
}

#[tokio::test]
async fn new_server_explains_why_it_cannot_ask() {
    let pair = Pair::new().await;
    let code = pair.second.code();
    let line = pair.line.address();
    let empty = Server::start_empty().await;
    for (address, status, reason) in [
        ("s1.example.com", 422, "https://"),
        ("http://s1.example.com", 422, "https://"),
        (line.as_str(), 422, "des neuen Servers selbst"),
        ("http://127.0.0.1:1", 502, "antwortet niemand"),
        (&empty.address(), 502, "noch nicht eingerichtet"),
    ] {
        let (found, body) = pair.join_with(code, address).await;
        assert_eq!(found, status, "{address}: {body}");
        let error = body["error"].as_str().unwrap();
        assert!(error.contains(reason), "{address}: {error}");
    }

    let other = Server::start_empty().await;
    let body = json!({
        "address": other.address(),
        "code": other.code(),
        "own_address": pair.first.address(),
    });
    let path = "/api/main-servers/second";
    let answer = send(&pair.first, "POST", path, &pair.admin, &body).await;
    assert_eq!(answer.0, 201);
    let (status, body) = pair.join().await;
    assert_eq!(status, 502);
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("zweiten"), "{error}");
}

#[tokio::test]
async fn second_server_gets_everything_and_then_every_change() {
    let pair = Pair::new().await;
    let mut device = Device::new(&pair.first, ALEX).await;
    for number in 1..=250 {
        device
            .write(case(number), "title", &format!("Case {number}"))
            .await;
    }
    device.connect(&pair.first.address()).await;
    put(&pair.first, b"");
    put(&pair.first, b"Rider");
    put(&pair.first, &noise(700_000, 1));
    eventually("alles liegt auf Server 1", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;

    let (status, body) = pair.pair(pair.second.code()).await;
    assert_eq!(status, 201, "{body}");
    pair.complete().await;
    pair.assert_same().await;
    let copy = pair.second.store.snapshot().await.unwrap();
    assert_eq!(copy.history.iter().count(), 250);
    let status = pair.status().await;
    assert_eq!(status["address"], json!(pair.line.address()));
    assert_eq!(status["problem"], Value::Null);

    // Das Gerät merkt nichts, obwohl jetzt eine neue Serverliste gilt.
    device.write(case(1), "title", "neu").await;
    // Danach verliert Alex das Recht dazu.
    eventually("Server 1 bestätigt", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
    put(&pair.first, b"Stageplot");
    let new = LocalLogin {
        id: Id::from_u128(0x30),
        name: ep_core::AccountName::new("Robin").unwrap(),
        password_hash: "geheimer Hash".into(),
        is_temporary: false,
    };
    assert!(pair.first.store.create_local_login(&new).await.unwrap());
    pair.first.allow(&[]).await;
    pair.assert_same().await;
    let copy = pair.second.store.snapshot().await.unwrap();
    assert_eq!(title(&copy, case(1)), "neu");
    let copied = pair.second.store.local_login(&new.name).await.unwrap();
    assert!(copied.unwrap() == new);

    let newest = pair.second.store.last_confirmation().await.unwrap();
    assert_eq!(newest.unwrap().place.term.revision, 1);
    device.connect(&pair.first.address()).await;
    device.online().await;
}

/// Die Prüfung zu „auch nach Abbruch mittendrin“.
#[tokio::test]
async fn interrupted_transfer_continues_where_it_stopped() {
    let pair = Pair::new().await;
    let mut device = Device::new(&pair.first, ALEX).await;
    for number in 1..=300 {
        device.write(case(number), "title", &"x".repeat(500)).await;
    }
    device.connect(&pair.first.address()).await;
    eventually("alles liegt auf Server 1", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
    let large = noise(6_000_000, 2);
    put(&pair.first, &large);
    let (status, body) = pair.pair(pair.second.code()).await;
    assert_eq!(status, 201, "{body}");

    // Mitten in den Konten, den Änderungen und der Datei.
    for bytes in [1_000, 60_000, 300_000, 1_500_000, 2_000_000] {
        pair.line.cut_once_after(bytes);
        eventually("die Leitung ist getrennt", async || {
            pair.line.was_cut().then_some(())
        })
        .await;
        pair.line.forget_cut();
    }
    pair.complete().await;
    pair.assert_same().await;
    // Von vorn wären es mehr als 9 MB.
    let sent = pair.line.forwarded();
    assert!(sent < 8_500_000, "{sent} Bytes übertragen");
}

#[tokio::test]
async fn first_server_works_on_while_the_second_is_off() {
    let mut pair = Pair::connected().await;
    pair.complete().await;
    let mut device = Device::new(&pair.first, ALEX).await;
    device.connect(&pair.first.address()).await;
    pair.line.set(Mode::Down);
    pair.second.stop().await;
    let status = pair.problem("nicht erreichbar").await;
    assert_eq!(status["is_connected"], false);
    assert_eq!(status["is_complete"], false);

    device.write(case(1), "title", "ohne Server 2").await;
    put(&pair.first, b"ohne Server 2");
    eventually("Server 1 bestätigt", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
    assert_eq!(pair.status().await["missing_changes"], 1);

    pair.second.restart().await;
    pair.line.forward_to(&pair.second);
    pair.line.set(Mode::Open);
    pair.complete().await;
    pair.assert_same().await;
}

#[tokio::test]
async fn there_is_only_one_local_admin_and_no_second_setup() {
    let pair = Pair::connected().await;
    let setup = json!({
        "code": pair.second.code(),
        "name": "Eve",
        "password": "Kabeltrommel-81",
    });
    let refused = async || {
        // Server 2 leitet auch das weiter, und Server 1 ist schon eingerichtet.
        let (status, body) = send(&pair.second, "POST", "/api/setup", "", &setup).await;
        assert_eq!(status, 409, "{body}");
    };
    refused().await;
    pair.complete().await;
    refused().await;

    let admin = pair.second.store.initial_setup().await.unwrap();
    assert_eq!(admin.local_admin(), Some(KIM));
    let eve = LocalLogin {
        id: Id::from_u128(0x66),
        name: ep_core::AccountName::new("Eve").unwrap(),
        password_hash: String::new(),
        is_temporary: false,
    };
    assert!(
        pair.second
            .store
            .complete_setup(&eve)
            .await
            .unwrap()
            .is_err()
    );

    let (status, _) = send(&pair.second, "GET", "/health", "", &Value::Null).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn only_an_admin_with_the_right_code_connects_an_empty_server() {
    let pair = Pair::new().await;
    let path = "/api/main-servers/second";
    let body = pair.body(pair.second.code());
    let (status, _) = request(&pair.first, "POST", path, ALEX, &body).await;
    assert_eq!(status, 403);
    let (status, _) = request(&pair.first, "GET", "/api/main-servers", ALEX, &body).await;
    assert_eq!(status, 403);

    let (status, body) = pair.pair("AAAAA-AAAAA-AAAAA-AAAAA").await;
    assert_eq!(status, 403, "{body}");
    assert!(body.to_string().contains("Einmalcode"), "{body}");
    let mut unencrypted = pair.body(pair.second.code());
    unencrypted["address"] = json!("http://s2.example.com");
    let (status, body) = request(&pair.first, "POST", path, KIM, &unencrypted).await;
    assert_eq!(status, 422, "{body}");
    for server in [&pair.first, &pair.second] {
        assert_eq!(server.store.server_list().await.unwrap(), None);
    }

    // Wer schon einen eigenen Admin hat, gibt ihn nicht her.
    let other = Server::start(EDIT).await;
    pair.line.forward_to(&other);
    let (status, body) = pair.pair(other.code()).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(other.store.server_list().await.unwrap(), None);

    pair.line.forward_to(&pair.second);
    // Kleinschreibung und fehlende Striche sind egal.
    let code = pair.second.code().replace('-', " ").to_lowercase();
    assert_eq!(pair.pair(&code).await.0, 201);
    let (status, body) = pair.pair(&code).await;
    assert_eq!(status, 409, "{body}");
}

/// Egal wo das Verbinden abbricht: Danach geht es mit demselben Code noch einmal.
#[tokio::test]
async fn interrupted_connecting_can_be_repeated() {
    let pair = Pair::new().await;
    let mut failures = 0;
    for bytes in (200..).step_by(250) {
        pair.line.cut_once_after(bytes);
        let (status, body) = pair.pair(pair.second.code()).await;
        if status == 201 {
            break;
        }
        failures += 1;
        assert_eq!(status, 502, "{body}");
        assert_eq!(pair.first.store.server_list().await.unwrap(), None);
    }
    assert!(failures > 5, "nur {failures} Abbrüche");
    pair.line.cut_once_after(usize::MAX);
    pair.complete().await;
    pair.assert_same().await;
}

/// Baut die Verbindung wie Server 1 auf, aber mit einem eigenen Schlüssel.
async fn say_hello(
    server: &Server,
    key: &SecretKey,
    claimed: PublicKey,
) -> (Result<SecondMessage, Lost>, PeerSender, PeerReceiver) {
    let (mut sender, mut receiver) = connect(&server.address()).await.unwrap();
    let hello = FirstMessage::Hello {
        versions: SUPPORTED_VERSIONS.to_vec(),
        schema: Store::SCHEMA_VERSION,
        server: claimed,
        nonce: Hex([1; 32]),
    };
    sender.send(&hello).await.unwrap();
    let SecondMessage::Welcome {
        version,
        server,
        nonce,
        sealing_key,
        ..
    } = receiver.receive().await.unwrap()
    else {
        panic!("keine Begrüßung");
    };
    let handshake = PeerHandshake {
        offered: SUPPORTED_VERSIONS.to_vec(),
        version,
        schema: Store::SCHEMA_VERSION,
        first: claimed,
        first_nonce: [1; 32],
        second: server,
        second_nonce: nonce.0,
        sealing_key,
    };
    let proof = FirstMessage::Proof {
        signature: handshake.sign(Side::First, key),
        code: None,
    };
    sender.send(&proof).await.unwrap();
    (receiver.receive().await, sender, receiver)
}

#[tokio::test]
async fn stranger_gets_no_data_from_the_second_server() {
    let pair = Pair::connected().await;
    pair.complete().await;
    let stranger = SecretKey::from_bytes(&[9; 32]);
    let first = device_key(&pair.first.store).await.unwrap().public();
    for (claimed, expected) in [
        (stranger.public(), PeerFault::UnknownServer),
        // Den Schlüssel von Server 1 kennt jeder, unterschreiben kann nur er.
        (first, PeerFault::BadSignature),
    ] {
        let answer = say_hello(&pair.second, &stranger, claimed).await.0;
        assert_eq!(answer, Ok(SecondMessage::Fault { reason: expected }));
    }
    let fresh = Server::start_empty().await;
    let answer = say_hello(&fresh, &stranger, stranger.public()).await.0;
    let reason = PeerFault::UnknownServer;
    assert_eq!(answer, Ok(SecondMessage::Fault { reason }));
}

/// Beim Trennen fragt Server 2 manchmal selbst nach, während Server 1 es ihm sagt.
#[tokio::test]
async fn list_that_the_second_server_just_got_itself_counts_as_stored() {
    let pair = Pair::connected().await;
    pair.complete().await;
    pair.line.set(Mode::Down);
    let key = device_key(&pair.first.store).await.unwrap();
    let known = pair.second.store.server_list().await.unwrap().unwrap();
    let (ready, mut sender, mut receiver) = say_hello(&pair.second, &key, key.public()).await;
    assert!(
        matches!(ready, Ok(SecondMessage::Ready { .. })),
        "{ready:?}"
    );
    let term = Term {
        revision: known.term().revision + 1,
        ..known.term()
    };
    let list = ServerList::from_parts(term, known.first().clone(), None).unwrap();
    let list = key.sign_list(list);
    let is_added = pair
        .second
        .store
        .add_server_lists(Some(known.term()), std::slice::from_ref(&list))
        .await;
    assert!(is_added.unwrap());

    let lists = vec![list.clone()];
    sender.send(&FirstMessage::Lists { lists }).await.unwrap();
    assert_eq!(receiver.receive().await, Ok(SecondMessage::ListsStored));
    assert_eq!(
        pair.second.store.server_list().await.unwrap(),
        Some(list.list)
    );
}

#[tokio::test]
async fn stranger_at_the_address_of_the_second_server_gets_nothing() {
    let pair = Pair::connected().await;
    pair.complete().await;
    let stranger = Server::start_empty().await;
    pair.line.forward_to(&stranger);
    pair.line.set(Mode::Down);
    pair.line.set(Mode::Open);
    put(&pair.first, b"geheim");
    pair.problem("anderer Server").await;
    assert!(contents(&stranger).is_empty());
    let copy = stranger.store.server_copy().await.unwrap();
    assert!(copy.tables.iter().all(|table| table.rows.is_empty()));

    pair.line.forward_to(&pair.second);
    pair.complete().await;
    pair.assert_same().await;
}

/// Zwei Listen mit derselben Nummer, siehe `compare_lists` in `ep-core`.
#[tokio::test]
async fn different_lists_with_the_same_number_stop_the_copy_and_are_reported() {
    let pair = Pair::connected().await;
    pair.complete().await;
    pair.line.set(Mode::Down);
    let known = pair.first.store.server_list().await.unwrap().unwrap();
    let term = Term {
        promotions: 1,
        revision: 0,
    };
    for (server, address) in [
        (&pair.first, "https://eins.example.com"),
        (&pair.second, "https://zwei.example.com"),
    ] {
        let first = MainServer {
            key: known.first().key,
            address: address.to_owned(),
        };
        let list = ServerList::from_parts(term, first, known.second().cloned()).unwrap();
        let signed = device_key(&server.store).await.unwrap().sign_list(list);
        let is_added = server
            .store
            .add_server_lists(Some(known.term()), &[signed])
            .await;
        assert!(is_added.unwrap());
    }
    put(&pair.first, b"nicht mehr kopieren");
    pair.line.set(Mode::Open);

    pair.problem("verschiedene Serverlisten").await;
    assert!(contents(&pair.second).is_empty());
}

#[tokio::test]
async fn damaged_file_does_not_hold_up_the_others() {
    let pair = Pair::new().await;
    let damaged = put(&pair.first, &noise(300_000, 3));
    let path = pair.first.folder().join("files/contents");
    fs::write(path.join(damaged.to_string()), noise(300_000, 4)).unwrap();
    let good = [put(&pair.first, b"eins"), put(&pair.first, b"zwei")];
    let (status, body) = pair.pair(pair.second.code()).await;
    assert_eq!(status, 201, "{body}");

    let status = pair.problem("beschädigt").await;
    assert_eq!(status["is_complete"], false);
    for hash in good {
        eventually("die guten Dateien sind da", async || {
            pair.second.files().find(hash).unwrap()
        })
        .await;
    }
    assert!(pair.second.files().find(damaged).unwrap().is_none());
}

/// Server 2 fragt nur nach Dateien, die ihm fehlen.
#[tokio::test]
async fn known_files_are_not_sent_again() {
    let pair = Pair::new().await;
    let bytes = noise(2_000_000, 5);
    put(&pair.first, &bytes);
    put(&pair.second, &bytes);
    let (status, body) = pair.pair(pair.second.code()).await;
    assert_eq!(status, 201, "{body}");
    pair.complete().await;
    pair.assert_same().await;
    assert!(pair.line.forwarded() < 500_000);
}

const ISSUER: &str = "https://login.example.com/realms/team";

async fn save_oidc(pair: &Pair, secret: &str) {
    let settings = json!({
        "issuer": ISSUER,
        "client_id": "event-planner",
        "client_secret": secret,
        "redirect_urls": ["https://s1.example.com/api/oidc/callback"],
        "access_role": "planner",
        "admin_role": "planner-admin",
    });
    let path = "/api/oidc/settings";
    let (status, body) = send(&pair.first, "PUT", path, &pair.admin, &settings).await;
    assert_eq!(status, 200, "{body}");
}

fn oidc_key(server: &Server) -> Vec<u8> {
    fs::read(server.folder().join("oidc-secret.key")).unwrap()
}

/// Entschlüsselt das Client-Secret nur mit dem, was auf diesem Server liegt.
async fn client_secret(server: &Server) -> String {
    let saved = server.store.oidc_settings().await.unwrap();
    let (settings, _) = saved.draft.unwrap();
    let encrypted = settings.encrypted_client_secret.unwrap();
    let (nonce, encrypted) = encrypted.split_first_chunk::<24>().unwrap();
    let payload = Payload {
        msg: encrypted,
        aad: settings.issuer.as_bytes(),
    };
    let key: [u8; 32] = oidc_key(server).try_into().unwrap();
    let secret = XChaCha20Poly1305::new(&key.into()).decrypt(&(*nonce).into(), payload);
    String::from_utf8(secret.unwrap()).unwrap()
}

thread_local! {
    /// Das Protokoll des Tests in diesem Thread, sofern er es aufzeichnet.
    static LOG: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        LOG.with_borrow_mut(|log| match log {
            Some(log) => log.write(bytes),
            None => Ok(bytes.len()),
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Gilt für alle Tests, bevor ein Server läuft. `tracing` merkt sich beim ersten
/// Auftreten einer Meldung, ob sie jemand braucht. Mit einem Empfänger in nur einem
/// Thread fehlte sie dort, sobald ein anderer Test sie zuerst auslöste.
static LOGGING: LazyLock<()> = LazyLock::new(|| {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(|| LogWriter)
        .init();
});

#[tokio::test]
async fn second_server_reads_the_oidc_settings_and_nobody_else_sees_the_secret() {
    // Alle Aufgaben dieses Tests laufen im selben Thread.
    LOG.set(Some(Vec::new()));

    let pair = Pair::new().await;
    pair.line.record();
    save_oidc(&pair, "erstes-geheimnis").await;
    let (status, body) = pair.pair(pair.second.code()).await;
    assert_eq!(status, 201, "{body}");
    pair.complete().await;
    pair.assert_same().await;
    let saved = pair.second.store.oidc_settings().await.unwrap();
    assert_eq!(saved.draft.unwrap().0.issuer, ISSUER);
    assert_eq!(client_secret(&pair.second).await, "erstes-geheimnis");

    // Auch eine Änderung im Betrieb und ein neuer Schlüssel kommen an.
    fs::remove_file(pair.first.folder().join("oidc-secret.key")).unwrap();
    let old_key = oidc_key(&pair.second);
    save_oidc(&pair, "zweites-geheimnis").await;
    pair.assert_same().await;
    pair.complete().await;
    assert_ne!(oidc_key(&pair.second), old_key);
    assert_eq!(client_secret(&pair.second).await, "zweites-geheimnis");

    let line = pair.line.recorded();
    let log = LOG.take().unwrap();
    let contains = |bytes: &[u8], part: &[u8]| bytes.windows(part.len()).any(|at| at == part);
    // Sonst prüfte der Rest nichts.
    assert!(contains(&line, b"oidc_key") && contains(&line, ISSUER.as_bytes()));
    assert!(contains(&log, "Server 2 ist verbunden".as_bytes()));
    for key in [old_key, oidc_key(&pair.second)] {
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        let debug = format!("{key:?}");
        for hidden in [&key[..], hex.as_bytes(), debug.as_bytes(), b"geheimnis"] {
            assert!(!contains(&line, hidden), "auf der Leitung");
            assert!(!contains(&log, hidden), "im Protokoll");
        }
    }
}
