//! Prüft mit zwei echten Servern, dass Server 2 weiterleitet, bei einem Ausfall
//! einspringt und danach nichts fehlt.

mod common;

use std::{collections::BTreeSet, time::Duration};

use common::{
    ALEX, Device, KIM, Mode, Proxy, Server, case, eventually, gdtf, http, put_file, title,
};
use ep_core::{
    AccountName, ConflictView, FileContent, FileName, FileNode, GdtfFile, Id, Permission, Project,
    Role, SwitchTimes,
};
use ep_store::{ContentHash, Snapshot};
use ep_sync::{
    ContentKey, DeviceProof, Fault, KeyRequest, PassRequest, ProjectFileList, SealingKey,
    SecretKey, SignedKeyList,
    client::{Link, Problem, Status, device_key},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const EDIT: &[Permission] = &[
    Permission::ReadProjects,
    Permission::EditProjects,
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::DownloadFiles,
];
const PASSWORD: &str = "Kabeltrommel-81";

/// Zwei verbundene Server und die Leitungen zwischen ihnen.
struct Pair {
    first: Server,
    second: Server,
    to_first: Proxy,
    to_second: Proxy,
    /// Anmeldung des Admins, gültig auf beiden.
    admin: String,
}

impl Pair {
    async fn new() -> Self {
        let first = Server::start(EDIT).await;
        let second = Server::start_empty().await;
        let pair = Self {
            to_first: Proxy::start(&first).await,
            to_second: Proxy::start(&second).await,
            admin: first.cookie(KIM).await,
            first,
            second,
        };
        let body = json!({
            "address": pair.to_second.address(),
            "code": pair.second.code(),
            "own_address": pair.to_first.address(),
        });
        let path = "/api/main-servers/second";
        assert_eq!(pair.as_admin(&pair.first, "POST", path, body).await.0, 201);
        pair.same().await;
        pair
    }

    async fn as_admin(
        &self,
        server: &Server,
        method: &str,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        send(server, method, path, &self.admin, body).await
    }

    fn addresses(&self) -> Vec<String> {
        vec![self.first.address(), self.second.address()]
    }

    /// Ein Gerät von Alex, das zuerst Server 1 versucht und dann Server 2.
    async fn device(&self) -> Device {
        let mut device = Device::new(&self.first, ALEX).await;
        self.same().await;
        device.connect_to(self.addresses()).await;
        device.online().await;
        device
    }

    fn cut(&self) {
        self.to_first.set(Mode::Down);
        self.to_second.set(Mode::Down);
    }

    fn reconnect(&self) {
        self.to_first.set(Mode::Open);
        self.to_second.set(Mode::Open);
    }

    async fn restart_first(&mut self) {
        self.first.restart().await;
        self.to_first.forward_to(&self.first);
    }

    async fn restart_second(&mut self) {
        self.second.restart().await;
        self.to_second.forward_to(&self.second);
    }

    /// Wartet, bis beide Datenbanken dasselbe enthalten.
    async fn same(&self) {
        eventually("beide Server haben dasselbe", async || {
            let (one, two) = (&self.first.store, &self.second.store);
            let is_same = one.confirmations_after(0, 10_000).await.unwrap()
                == two.confirmations_after(0, 10_000).await.unwrap()
                && one.server_copy().await.unwrap().tables
                    == two.server_copy().await.unwrap().tables
                && one.server_lists().await.unwrap() == two.server_lists().await.unwrap()
                && one.former_confirmations(1).await.unwrap().is_empty()
                && two.former_confirmations(1).await.unwrap().is_empty();
            is_same.then_some(())
        })
        .await;
    }

    async fn stands_in(&self) {
        eventually("Server 2 springt ein", async || {
            let info = self.info(&self.second).await;
            (info["is_standing_in"] == true).then_some(())
        })
        .await;
    }

    async fn info(&self, server: &Server) -> Value {
        let path = "/api/main-servers";
        self.as_admin(server, "GET", path, Value::Null).await.1
    }

    async fn is_handed_back(&self) {
        eventually("Server 2 leitet wieder weiter", async || {
            let info = self.info(&self.second).await;
            let is_done = info["is_standing_in"] == false && !has_interim(&self.second);
            is_done.then_some(())
        })
        .await;
    }

    /// Wartet, bis der Tausch möglich ist, und tauscht.
    async fn swap(&self, first: &Server) {
        eventually("die Rollen sind getauscht", async || {
            let path = "/api/main-servers/swap";
            let (status, body) = self.as_admin(first, "POST", path, Value::Null).await;
            assert!([204, 409].contains(&status), "{status}: {body}");
            (status == 204).then_some(())
        })
        .await;
    }

    async fn remove_second(&self) -> (u16, Value) {
        let path = "/api/main-servers/second";
        self.as_admin(&self.first, "DELETE", path, Value::Null)
            .await
    }

    /// Wartet, bis der getrennte Server von allein nichts mehr annimmt.
    async fn second_is_retired(&self) {
        eventually("Server 2 weiß, dass er getrennt ist", async || {
            let path = "/api/main-servers";
            let answer = self.as_admin(&self.second, "GET", path, Value::Null).await;
            (answer.0 == 410).then_some(())
        })
        .await;
        let list = self.second.store.server_list().await.unwrap().unwrap();
        let key = device_key(&self.second.store).await.unwrap().public();
        assert_eq!(list.role_of(key.into()), None);
    }

    async fn promote(&self) -> (u16, Value) {
        let path = "/api/main-servers/promote";
        self.as_admin(&self.second, "POST", path, Value::Null).await
    }
}

async fn send(
    server: &Server,
    method: &str,
    path: &str,
    cookie: &str,
    body: Value,
) -> (u16, Value) {
    let answer = http(server.socket_address(), method, path, cookie, &body).await;
    (answer.status, answer.body)
}

/// Die beiden Anfragen, mit denen eine App eine kleine Datei hochlädt.
fn upload_requests(file: &Value) -> [(&'static str, String, Value); 2] {
    let bytes = file.to_string();
    let (hash, size) = (ContentHash::of(bytes.as_bytes()), bytes.len());
    let path = "/api/files/upload";
    let part = format!("{path}?hash={hash}&size={size}&offset=0&checksum={hash}");
    let begin = json!({ "hash": hash.to_string(), "size": size });
    [
        ("POST", path.to_owned(), begin),
        ("PUT", part, file.clone()),
    ]
}

fn has_interim(server: &Server) -> bool {
    server.store.interim_path().exists()
}

async fn role(server: &Server) -> Role {
    let list = server.store.server_list().await.unwrap().unwrap();
    let key = device_key(&server.store).await.unwrap().public();
    list.role_of(key.into()).unwrap()
}

/// Wartet, bis alle Geräte dasselbe haben und nichts mehr wartet.
async fn converge(server: &Server, devices: &[&Device]) -> Snapshot {
    eventually("alle haben denselben Stand", async || {
        for device in devices {
            if !device.waiting().await.is_empty() {
                return None;
            }
        }
        // Erst jetzt, sonst fehlt darin, was eben noch unterwegs war.
        let expected = server.store.snapshot().await.unwrap();
        for device in devices {
            if device.store.snapshot().await.unwrap() != expected {
                return None;
            }
        }
        Some(expected)
    })
    .await
}

async fn sees(device: &Device, number: u128, text: &str) {
    eventually("das Gerät sieht die Änderung", async || {
        let snapshot = device.store.snapshot().await.unwrap();
        let is_there = snapshot
            .history
            .iter()
            .any(|(change, _)| change.object == case(number));
        (is_there && title(&snapshot, case(number)) == text).then_some(())
    })
    .await;
}

async fn sign_in(server: &Server, name: &str) -> (u16, String) {
    let body = json!({ "name": name, "password": PASSWORD });
    let answer = http(server.socket_address(), "POST", "/api/session", "", &body).await;
    let cookie = answer
        .head
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "));
    let cookie = cookie.and_then(|cookie| cookie.split(';').next());
    (answer.status, cookie.unwrap_or_default().to_owned())
}

/// Gibt das Passwort auf der Seite eines Links ein.
async fn open_link(server: &Server, link: &str, password: &str) -> u16 {
    let body = format!("password={password}");
    let request = format!(
        "POST {link} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(server.socket_address()).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer.split(' ').nth(1).unwrap().parse().unwrap()
}

async fn is_signed_in(server: &Server, cookie: &str) -> bool {
    let answer = send(server, "GET", "/api/session", cookie, Value::Null);
    answer.await.0 == 200
}

/// Geräte erreichen nur Server 2, die Server sehen sich.
#[tokio::test]
async fn second_server_forwards_everything_to_the_first() {
    let pair = Pair::new().await;
    // Dieses Gerät war noch nie mit Server 1 verbunden.
    let mut device = Device::new(&pair.first, ALEX).await;
    device.connect(&pair.second.address()).await;
    device.write(case(1), "title", "über Server 2").await;
    let state = converge(&pair.first, &[&device]).await;
    assert_eq!(title(&state, case(1)), "über Server 2");
    let known = device.store.main_server().await.unwrap().unwrap();
    let first = device_key(&pair.first.store).await.unwrap().public();
    assert_eq!(known.public_key, first.to_bytes());

    // Auch Anmelden und alles andere landet auf Server 1.
    let account = json!({ "name": "Robin", "password": PASSWORD });
    let path = "/api/accounts";
    let (status, body) = pair.as_admin(&pair.second, "POST", path, account).await;
    assert_eq!(status, 201, "{body}");
    let (status, cookie) = sign_in(&pair.second, "Robin").await;
    assert_eq!(status, 204);
    assert!(is_signed_in(&pair.first, &cookie).await);
    assert!(is_signed_in(&pair.second, &cookie).await);
    let file = json!("über Server 2 hochgeladen");
    let mut states = Vec::new();
    for (method, path, body) in upload_requests(&file) {
        let (status, answer) = pair.as_admin(&pair.second, method, &path, body).await;
        assert_eq!(status, 200, "{answer}");
        states.push(answer["state"].clone());
    }
    assert_eq!(states, ["receiving", "complete"]);
    let hash = ContentHash::of(file.to_string().as_bytes());
    assert!(pair.first.files().find(hash).unwrap().is_some());
    let path = "/gibt/es/nicht";
    let (status, _) = pair.as_admin(&pair.second, "GET", path, Value::Null).await;
    assert_eq!(status, 404);
    assert!(!has_interim(&pair.second));

    // Der Weg zu Server 1 ist geschützt, der zu Server 2 hier nicht. Für das
    // App-Passwort und den Link des Kalenders zählt der ganze Weg.
    let calendar = async |path: &str, host: &str| {
        let mut stream = TcpStream::connect(pair.second.socket_address())
            .await
            .unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer.split(' ').nth(1).unwrap().to_owned()
    };
    let path = "/api/calendar-link";
    let (_, answer) = pair.as_admin(&pair.second, "POST", path, Value::Null).await;
    let link = answer["path"].as_str().unwrap();
    for (path, status) in [("/caldav/", "401"), (link, "200")] {
        assert_eq!(calendar(path, "s2.example.com").await, "403");
        assert_eq!(calendar(path, "localhost").await, status);
    }
    pair.same().await;
}

#[tokio::test]
async fn second_server_stands_in_and_hands_everything_back() {
    let mut pair = Pair::new().await;
    let account = json!({ "name": "Robin", "password": PASSWORD });
    let path = "/api/accounts";
    let (status, body) = pair.as_admin(&pair.first, "POST", path, account).await;
    assert_eq!(status, 201, "{body}");
    let name = AccountName::new("Robin").unwrap();
    let robin = pair.first.store.local_login(&name).await.unwrap().unwrap();
    let robin = robin.id.to_string();
    let (_, robins_cookie) = sign_in(&pair.first, "Robin").await;
    let one = pair.device().await;
    let two = pair.device().await;
    one.write(case(1), "title", "vorher").await;
    converge(&pair.first, &[&one, &two]).await;
    pair.same().await;

    let (project, plan) = (Id::from_u128(10), Id::from_u128(101));
    let file = json!("Bühnenplan");
    let bytes = file.to_string();
    let content = FileContent {
        hash: *put_file(pair.first.files(), bytes.as_bytes()).as_bytes(),
        size: bytes.len() as u64,
    };
    pair.first.has_uploaded(ALEX, content).await;
    let name = FileName::new("Plan.pdf").unwrap();
    for action in FileNode::create_file(&name, None, content) {
        one.change(FileNode::object(project, plan), action).await;
    }
    converge(&pair.first, &[&one, &two]).await;
    let link = json!({
        "project": project.to_string(),
        "entry": plan.to_string(),
        "password": PASSWORD,
    });
    let path = "/api/files/links";
    let (status, link) = pair.as_admin(&pair.first, "POST", path, link).await;
    assert_eq!(status, 201, "{link}");
    let link = link["path"].as_str().unwrap();
    pair.same().await;
    eventually("Server 2 hat auch die Datei", async || {
        let info = pair.info(&pair.first).await;
        (info["second"]["is_complete"] == true).then_some(())
    })
    .await;
    let confirmed = pair.second.store.last_number().await.unwrap();

    pair.first.stop().await;
    pair.stands_in().await;
    one.write(case(1), "title", "beim Einspringen").await;
    sees(&two, 1, "beim Einspringen").await;
    two.write(case(2), "title", "neu").await;
    sees(&one, 2, "neu").await;
    // Vorläufig Bestätigtes bleibt im Postausgang, und die Kopie von Server 1 bleibt
    // unverändert.
    assert_eq!(one.waiting().await.len(), 1);
    assert_eq!(pair.second.store.last_number().await.unwrap(), confirmed);

    // Anmelden und der Ausweis fürs Gerät gehen weiter.
    let (status, new_cookie) = sign_in(&pair.second, "Robin").await;
    assert_eq!(status, 204);
    let (status, ended_cookie) = sign_in(&pair.second, "Robin").await;
    assert_eq!(status, 204);
    let ended = send(
        &pair.second,
        "DELETE",
        "/api/session",
        &ended_cookie,
        Value::Null,
    );
    assert_eq!(ended.await.0, 204);
    assert!(is_signed_in(&pair.second, &new_cookie).await);
    assert!(is_signed_in(&pair.second, &robins_cookie).await);
    assert!(!is_signed_in(&pair.second, &ended_cookie).await);

    // Neue Rechte und Konten vergibt nur Server 1, und das steht auch da (E9).
    let right = json!({ "account": robin, "permission": "edit_projects", "enabled": true });
    let unblock = json!({ "account": robin, "blocked": false });
    let account = json!({ "name": "Neu", "password": PASSWORD });
    let [(_, _, begin), (_, part, bytes)] = upload_requests(&json!("neue Datei"));
    for (method, path, body) in [
        ("POST", "/api/files/upload", begin),
        ("PUT", part.as_str(), bytes),
        ("POST", "/api/files/links", Value::Null),
        ("DELETE", "/api/files/links/1", Value::Null),
        ("PUT", "/api/accounts/permission", right),
        ("POST", "/api/accounts", account),
        ("PUT", "/api/accounts/blocked", unblock),
        ("POST", "/api/main-servers/swap", Value::Null),
        ("GET", "/api/oidc/settings/test-login", Value::Null),
        ("GET", "/api/backups/drive/connect", Value::Null),
        ("GET", "/api/backups/drive/callback", Value::Null),
        ("POST", "/api/backups/drive/upload", Value::Null),
    ] {
        let (status, body) = pair.as_admin(&pair.second, method, path, body).await;
        assert_eq!(status, 503, "{path}: {body}");
        let text = body["error"].as_str().unwrap();
        assert!(
            text.contains("Server 1 ist gerade nicht erreichbar"),
            "{text}"
        );
    }
    // Lesen geht.
    let (status, _) = pair
        .as_admin(&pair.second, "GET", "/api/accounts", Value::Null)
        .await;
    assert_eq!(status, 200);
    let path = format!("/api/files/content?project={project}&entry={plan}");
    let found = pair.as_admin(&pair.second, "GET", &path, Value::Null).await;
    assert_eq!(found, (200, file));
    // Auch hinter einem Link mit Passwort. Seine Adresse enthält einen Platzhalter.
    assert_eq!(open_link(&pair.second, link, "falsch-falsch").await, 403);
    assert_eq!(open_link(&pair.second, link, PASSWORD).await, 303);

    // Sperren gilt sofort.
    let block = json!({ "account": ALEX.to_string(), "blocked": true });
    let path = "/api/accounts/blocked";
    let (status, body) = pair.as_admin(&pair.second, "PUT", path, block).await;
    assert_eq!(status, 204, "{body}");
    one.stopped().await;
    two.stopped().await;

    pair.restart_first().await;
    pair.is_handed_back().await;
    pair.same().await;
    let state = pair.first.store.snapshot().await.unwrap();
    // Alex war erst danach gesperrt.
    assert_eq!(title(&state, case(1)), "beim Einspringen");
    assert_eq!(title(&state, case(2)), "neu");
    for server in [&pair.first, &pair.second] {
        assert!(is_signed_in(server, &new_cookie).await);
        assert!(is_signed_in(server, &robins_cookie).await);
        assert!(!is_signed_in(server, &ended_cookie).await);
    }
    let accounts = pair.first.store.accounts().await.unwrap();
    let is_blocked = |overview: &&ep_store::AccountOverview| overview.is_blocked;
    let blocked: Vec<_> = accounts.iter().filter(is_blocked).collect();
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0].account.id(), ALEX);
}

/// Das Gerät kennt nur die Adressen aus der Serverliste.
#[tokio::test]
async fn device_changes_the_server_only_after_a_real_outage() {
    let mut pair = Pair::new().await;
    let mut device = Device::new(&pair.first, ALEX).await;
    pair.same().await;
    device.times.to_other = Duration::from_secs(4);
    device.times.back = Duration::from_secs(5);
    device.connect(&pair.to_first.address()).await;
    device.online().await;
    let both = [pair.to_first.address(), pair.to_second.address()];
    let is_at = |status: &Status, address: &str| {
        matches!(status.link, Link::Online) && status.address == address && status.servers == both
    };
    let at_first = |status: &Status| is_at(status, &both[0]);
    device.status("bei Server 1", at_first).await;

    // Kurze Aussetzer ändern nichts.
    let mut status = device.sync.as_ref().unwrap().status();
    let watching = tokio::spawn(async move {
        let mut used = BTreeSet::new();
        while status.changed().await.is_ok() {
            used.insert(status.borrow_and_update().address.clone());
        }
        used
    });
    for _ in 0..4 {
        pair.to_first.set(Mode::Down);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        pair.to_first.set(Mode::Open);
        device.status("wieder bei Server 1", at_first).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    device.write(case(1), "title", "vorher").await;
    converge(&pair.first, &[&device]).await;

    // Server 1 läuft, ist aber für alle still: Niemand trennt die Verbindung.
    pair.to_first.set(Mode::SwallowDown);
    let at_second = |status: &Status| is_at(status, &both[1]);
    device.status("bei Server 2", at_second).await;
    pair.to_first.set(Mode::Open);
    device.status("zurück bei Server 1", at_first).await;

    pair.first.stop().await;
    let entry = device.write(case(1), "title", "bei Server 2").await;
    let on_second = |status: &Status| {
        is_at(status, &both[1]) && status.is_provisional && status.on_second.contains(&entry.key())
    };
    device.status("Server 2 hat es", on_second).await;
    assert_eq!(device.waiting().await, std::slice::from_ref(&entry));

    pair.restart_first().await;
    let is_final =
        |status: &Status| at_first(status) && !status.is_provisional && status.on_second.is_empty();
    device.status("wieder endgültig", is_final).await;
    let state = converge(&pair.first, &[&device]).await;
    assert_eq!(title(&state, case(1)), "bei Server 2");
    device.disconnect();
    let used = watching.await.unwrap();
    assert_eq!(used, both.clone().into());
}

/// Kennt Server 2 die Anmeldung nicht, versucht es das Gerät weiter und kehrt
/// zurück.
#[tokio::test]
async fn rejection_by_the_second_server_is_not_the_end() {
    let mut pair = Pair::new().await;
    let mut device = Device::new(&pair.first, ALEX).await;
    pair.same().await;
    device.times.to_other = Duration::from_secs(1);
    device.times.back = Duration::from_secs(2);
    device.connect(&pair.to_first.address()).await;
    device.online().await;
    pair.first.stop().await;
    pair.stands_in().await;
    let block = json!({ "account": ALEX.to_string(), "blocked": true });
    let path = "/api/accounts/blocked";
    let (status, body) = pair.as_admin(&pair.second, "PUT", path, block).await;
    assert_eq!(status, 204, "{body}");
    device.write(case(1), "title", "bleibt hier").await;
    let is_rejected = |status: &Status| {
        matches!(&status.link, Link::Offline(problem)
                 if matches!(**problem, Problem::NotSignedIn))
    };
    device.status("Server 2 lehnt ab", is_rejected).await;
    // Bei Server 1 ist die Ablehnung endgültig. Verbindet sich das Gerät, kurz bevor er
    // von der Sperre weiß, kommt sie erst in der stehenden Verbindung.
    pair.restart_first().await;
    let problem = device.stopped().await;
    assert!(
        matches!(
            *problem,
            Problem::NotSignedIn | Problem::Fault(Fault::NotSignedIn)
        ),
        "{problem:?}"
    );
    assert_eq!(device.waiting().await.len(), 1);
}

/// Wen Server 2 beim Einspringen gesperrt hat, den lässt auch Server 1 nach seinem
/// Neustart von der ersten Antwort an nicht mehr herein.
#[tokio::test]
async fn block_by_the_second_server_counts_from_the_first_answer_on() {
    let mut pair = Pair::new().await;
    let alex = pair.first.cookie(ALEX).await;
    pair.same().await;
    pair.first.stop().await;
    pair.stands_in().await;
    let block = json!({ "account": ALEX.to_string(), "blocked": true });
    let path = "/api/accounts/blocked";
    let (status, body) = pair.as_admin(&pair.second, "PUT", path, block).await;
    assert_eq!(status, 204, "{body}");

    pair.restart_first().await;
    // Diese Anfrage wartet, bis Server 1 seine Rolle kennt.
    assert!(!is_signed_in(&pair.first, &alex).await);
}

/// Eine Anfrage, wie sie ein Browser für die Website von `origin` schickt. Liefert
/// die ganze Antwort.
async fn from_website(
    server: &Server,
    origin: &str,
    site: &str,
    [method, path]: [&str; 2],
    cookie: &str,
    body: &Value,
) -> String {
    let body = body.to_string();
    let length = body.len();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: planer.example.com\r\nConnection: close\r\n\
         Origin: {origin}\r\nSec-Fetch-Site: {site}\r\nAccess-Control-Request-Method: POST\r\n\
         Cookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n\
         {body}"
    );
    let mut stream = TcpStream::connect(server.socket_address()).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

fn header<'a>(answer: &'a str, name: &str) -> Vec<&'a str> {
    let head = answer.split("\r\n\r\n").next().unwrap();
    let pairs = head.lines().filter_map(|line| line.split_once(": "));
    pairs
        .filter(|(found, _)| *found == name)
        .map(|(_, value)| value)
        .collect()
}

/// Die Website von Server 1 nimmt ihre Anmeldung zu Server 2 mit und umgekehrt.
#[tokio::test]
async fn website_takes_its_session_to_the_other_server() {
    let mut pair = Pair::new().await;
    let alex = pair.first.cookie(ALEX).await;
    pair.same().await;
    let offer = ["POST", "/api/session/handover"];
    let accept = ["POST", "/api/session/handover/accept"];
    let session = ["GET", "/api/session"];
    let allowed = "access-control-allow-origin";
    let nothing = Value::Null;
    for (here, there, origin) in [
        (&pair.first, &pair.second, pair.to_first.address()),
        (&pair.second, &pair.first, pair.to_second.address()),
    ] {
        let there = async |request, cookie: &str, body: &Value| {
            from_website(there, &origin, "same-site", request, cookie, body).await
        };
        let answer = there(["OPTIONS", accept[1]], "", &nothing).await;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        assert_eq!(header(&answer, "access-control-allow-headers").len(), 1);
        assert_eq!(header(&answer, allowed), [origin.as_str()]);

        // Auch dass sie dort noch nicht angemeldet ist, darf die Seite lesen.
        let answer = there(session, "", &nothing).await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
        assert_eq!(header(&answer, allowed), [origin.as_str()]);

        assert_eq!(send(here, offer[0], offer[1], "", Value::Null).await.0, 401);
        let (status, body) = send(here, offer[0], offer[1], &alex, Value::Null).await;
        assert_eq!(status, 200, "{body}");
        let answer = there(accept, "", &body).await;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        let cookies = header(&answer, "set-cookie");
        // Nur für die Adresse dieses Servers, nicht für die ganze Domain.
        assert!(!cookies[0].to_lowercase().contains("domain"), "{answer}");
        assert_eq!(cookies[0].split(';').next(), Some(alex.as_str()));
        let answer = there(accept, "", &body).await;
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");

        let answer = there(session, &alex, &nothing).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }

    // Andere Websites dürfen weiterhin nichts, auch nicht unter derselben Domain.
    let foreign = "https://wiki.example.com";
    for server in [&pair.first, &pair.second] {
        for request in [["OPTIONS", offer[1]], offer, session] {
            let answer = from_website(server, foreign, "same-site", request, &alex, &nothing);
            let answer = answer.await;
            assert!(header(&answer, allowed).is_empty(), "{answer}");
            assert_eq!(answer.starts_with("HTTP/1.1 200"), request == session);
        }
    }

    // Die Seite von Server 1 arbeitet weiter, wenn er aus ist.
    let origin = pair.to_first.address();
    pair.first.stop().await;
    pair.stands_in().await;
    let ask = async |request| {
        let second = &pair.second;
        from_website(second, &origin, "same-site", request, &alex, &nothing).await
    };
    let answer = ask(session).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(header(&answer, allowed), [origin.as_str()]);
    // Den Code kennte Server 1 danach nicht mehr.
    let answer = ask(offer).await;
    assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
    assert_eq!(header(&answer, allowed), [origin.as_str()]);
}

/// Die Leitung zwischen den Servern ist weg, beide laufen. Manche Geräte erreichen
/// nur einen davon.
#[tokio::test]
async fn both_sides_have_the_same_state_after_the_separation() {
    let pair = Pair::new().await;
    let both = pair.device().await;
    let mut left = pair.device().await;
    let mut right = pair.device().await;
    left.connect(&pair.first.address()).await;
    // Bei derselben Person gäbe es keinen Konflikt.
    right.person = KIM;
    right.connect(&pair.second.address()).await;
    left.write(case(1), "title", "vorher").await;
    converge(&pair.first, &[&both, &left, &right]).await;

    pair.cut();
    pair.stands_in().await;
    left.write(case(1), "title", "links").await;
    right.write(case(1), "title", "rechts").await;
    for number in 2..150 {
        left.write(case(number * 2), "title", "nur links").await;
        right
            .write(case(number * 2 + 1), "title", "nur rechts")
            .await;
    }
    // Wer beide erreicht, bleibt bei Server 1 und bekommt es sofort endgültig.
    both.write(case(2), "title", "bei Server 1").await;
    converge(&pair.first, &[&both, &left]).await;
    let interim = pair.second.store.open_interim().await.unwrap().unwrap();
    eventually("Server 2 hat alles von rechts", async || {
        (interim.last_number().await.unwrap() == 150).then_some(())
    })
    .await;
    interim.close().await;
    assert_eq!(right.waiting().await.len(), 149);

    pair.reconnect();
    let state = converge(&pair.first, &[&both, &left, &right]).await;
    pair.is_handed_back().await;
    pair.same().await;
    assert_eq!(state.history.iter().count(), 1 + 149 + 149 + 1);
    // Zwei Personen haben dasselbe Feld geändert. Es gelten die normalen Konfliktregeln.
    let may_resolve = |change: &ep_core::ChangeContent| state.may_resolve.contains(&change.id);
    let view = ConflictView::new(&state.history, &state.decisions, &may_resolve);
    let field = &view.object(case(1)).unwrap().fields[&ep_core::Field::new("title")];
    assert!(field.conflict.is_some());
}

/// Server 2 nahm etwas an, das Server 1 danach ablehnt.
#[tokio::test]
async fn refused_provisional_changes_disappear_on_other_devices() {
    let pair = Pair::new().await;
    let mut author = pair.device().await;
    let mut other = pair.device().await;
    other.person = KIM;
    for device in [&mut author, &mut other] {
        device.connect(&pair.second.address()).await;
    }
    author.write(case(1), "title", "vorher").await;
    converge(&pair.first, &[&author, &other]).await;
    pair.same().await;

    pair.cut();
    pair.stands_in().await;
    author.write(case(1), "title", "vorläufig").await;
    sees(&other, 1, "vorläufig").await;
    // Davon weiß Server 2 noch nichts.
    pair.first.allow(&[Permission::ReadProjects]).await;
    pair.reconnect();

    let state = converge(&pair.first, &[&author, &other]).await;
    assert_eq!(title(&state, case(1)), "vorher");
    assert_eq!(author.store.refused().await.unwrap().len(), 1);
    pair.is_handed_back().await;
    pair.same().await;
    let second = pair.second.store.snapshot().await.unwrap();
    assert_eq!(second, state);
    // Wird Server 2 später Server 1, weiß er auch davon.
    let copied = pair.second.store.last_refusal().await.unwrap();
    assert_eq!(copied, 1);
}

/// Server 2 fällt mitten im Einspringen auch noch aus.
#[tokio::test]
async fn standing_in_survives_a_restart_of_the_second_server() {
    let mut pair = Pair::new().await;
    let device = pair.device().await;
    pair.first.stop().await;
    pair.stands_in().await;
    device.write(case(1), "title", "vor dem Neustart").await;
    let mut other = Device::with_cookies(KIM, vec![(KIM, pair.admin.clone())]).await;
    other.connect(&pair.second.address()).await;
    sees(&other, 1, "vor dem Neustart").await;
    drop(other);

    pair.second.stop().await;
    pair.restart_second().await;
    pair.stands_in().await;
    assert!(has_interim(&pair.second));
    // Das Gerät ist jetzt weg. Trotzdem fehlt nachher nichts.
    drop(device);
    pair.restart_first().await;
    pair.is_handed_back().await;
    pair.same().await;
    let state = pair.first.store.snapshot().await.unwrap();
    assert_eq!(title(&state, case(1)), "vor dem Neustart");
}

/// Trägt für Kim den Schlüssel des Geräts `number` ein und liefert alle Geräte, die in
/// der Liste stehen.
async fn listed_devices(pair: &Pair, server: &Server, number: u8) -> Vec<Id> {
    let key = device_key(&server.store).await.unwrap().public();
    let device = SecretKey::from_bytes(&[number; 32]);
    let request = KeyRequest::new(&device, SealingKey([number; 32]), key, KIM, None);
    let path = "/api/message-keys";
    let (status, body) = pair.as_admin(server, "POST", path, json!(request)).await;
    assert_eq!(status, 200, "{body}");
    let signed: SignedKeyList = serde_json::from_value(body).unwrap();
    let list = signed.open_from(&[key]).unwrap();
    let mut devices: Vec<_> = list.devices.iter().map(|one| one.key.id()).collect();
    devices.sort_unstable();
    devices
}

/// Server 2 verteilt die Schlüssel für Direktnachrichten weiter, nimmt aber keine neuen an.
/// Die gingen bei der Rückkehr von Server 1 verloren.
#[tokio::test]
async fn second_server_hands_out_message_keys_but_takes_no_new_ones() {
    let mut pair = Pair::new().await;
    let id = |number| SecretKey::from_bytes(&[number; 32]).public().id();
    assert_eq!(listed_devices(&pair, &pair.first, 1).await, [id(1)]);
    pair.same().await;
    pair.first.stop().await;
    pair.stands_in().await;
    assert_eq!(listed_devices(&pair, &pair.second, 2).await, [id(1)]);

    pair.restart_first().await;
    pair.is_handed_back().await;
    let mut both = [id(1), id(2)];
    both.sort_unstable();
    assert_eq!(listed_devices(&pair, &pair.first, 2).await, both);
}

/// Kims Schlüssel für die Dateien, die der PC bereithält.
async fn file_keys(pair: &Pair, server: &Server) -> Vec<ContentKey> {
    let key = device_key(&server.store).await.unwrap().public();
    let proof = DeviceProof::new(&SecretKey::from_bytes(&[1; 32]), key, KIM);
    let request = json!({ "proof": proof });
    let path = "/api/lan-files/access";
    let (status, body) = pair.as_admin(server, "POST", path, request).await;
    assert_eq!(status, 200, "{body}");
    let mut lists: Vec<ProjectFileList> = serde_json::from_value(body).unwrap();
    assert_eq!(lists.len(), 1);
    lists.remove(0).list.unwrap().keys
}

/// Sonst passten die Dateien auf dem PC nicht mehr zu den Schlüsseln der Geräte.
#[tokio::test]
async fn second_server_hands_out_the_same_keys_for_files() {
    let mut pair = Pair::new().await;
    let project = Id::from_u128(10);
    let content = FileContent {
        hash: *put_file(pair.first.files(), b"Plan").as_bytes(),
        size: 4,
    };
    pair.first.has_uploaded(ALEX, content).await;
    let device = pair.device().await;
    device.write(Project::object(project), "name", "Gala").await;
    let name = FileName::new("Plan.pdf").unwrap();
    for action in FileNode::create_file(&name, None, content) {
        let file = FileNode::object(project, Id::from_u128(101));
        device.change(file, action).await;
    }
    converge(&pair.first, &[&device]).await;
    let pc = SecretKey::from_bytes(&[1; 32]);
    let key = device_key(&pair.first.store).await.unwrap().public();
    let pass = json!(PassRequest::new(&pc, key, KIM));
    let (status, _) = pair
        .as_admin(&pair.first, "POST", "/api/device-pass", pass)
        .await;
    assert_eq!(status, 200);
    let choice = json!({
        "device": pc.public().id().to_string(),
        "projects": [project.to_string()],
    });
    let (status, _) = pair
        .as_admin(&pair.first, "PUT", "/api/temp-server", choice)
        .await;
    assert_eq!(status, 204);
    let keys = file_keys(&pair, &pair.first).await;
    assert_eq!((keys.len(), keys[0].content), (1, content));

    pair.same().await;
    pair.first.stop().await;
    pair.stands_in().await;
    assert_eq!(file_keys(&pair, &pair.second).await, keys);
}

/// Solange beide weg sind, bleibt alles auf dem Gerät.
#[tokio::test]
async fn nothing_is_lost_while_both_servers_are_off() {
    let mut pair = Pair::new().await;
    let mut device = pair.device().await;
    pair.second.stop().await;
    pair.first.stop().await;
    device.offline().await;
    device.write(case(1), "title", "ganz ohne Server").await;
    assert_eq!(device.waiting().await.len(), 1);
    pair.restart_second().await;
    pair.restart_first().await;
    device.connect_to(pair.addresses()).await;
    converge(&pair.first, &[&device]).await;
    pair.same().await;
}

#[tokio::test]
async fn planned_swap_changes_the_roles_without_a_gap() {
    let pair = Pair::new().await;
    let one = pair.device().await;
    let mut two = pair.device().await;
    two.connect(&pair.second.address()).await;
    two.online().await;
    one.write(case(1), "title", "vorher").await;
    converge(&pair.first, &[&one, &two]).await;

    // Während jemand schreibt.
    let writing = async {
        for number in 10..60 {
            one.write(case(number), "title", "beim Tausch").await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::join!(writing, pair.swap(&pair.first));
    eventually("Server 2 ist jetzt Server 1", async || {
        let has_led = role(&pair.second).await == Role::First;
        (has_led && role(&pair.first).await == Role::Second).then_some(())
    })
    .await;
    two.write(case(2), "title", "nachher").await;
    let state = converge(&pair.second, &[&one, &two]).await;
    assert_eq!(state.history.iter().count(), 52);
    pair.same().await;
    let last = pair.first.store.last_confirmation().await.unwrap().unwrap();
    assert_eq!(last.place.term.promotions, 0);
    assert_eq!(last.place.term.revision, 2);

    // Und zurück.
    pair.swap(&pair.second).await;
    one.write(case(3), "title", "wieder wie am Anfang").await;
    converge(&pair.first, &[&one, &two]).await;
    pair.same().await;
    assert_eq!(role(&pair.first).await, Role::First);
}

#[tokio::test]
async fn roles_change_only_when_it_is_safe() {
    let pair = Pair::new().await;
    let alex = pair.first.cookie(ALEX).await;
    pair.same().await;
    let (swap, promote) = ("/api/main-servers/swap", "/api/main-servers/promote");
    for path in [swap, promote] {
        for server in [&pair.first, &pair.second] {
            let answer = send(server, "POST", path, &alex, Value::Null).await;
            assert_eq!(answer.0, 403, "{path}: {}", answer.1);
            let answer = send(server, "POST", path, "", Value::Null).await;
            assert_eq!(answer.0, 401, "{path}: {}", answer.1);
        }
    }
    let (status, body) = pair.promote().await;
    assert_eq!(status, 409, "{body}");
    assert!(body.to_string().contains("erreichbar"), "{body}");
    let (status, body) = pair
        .as_admin(&pair.first, "POST", promote, Value::Null)
        .await;
    assert_eq!(status, 409, "{body}");

    // Solange Server 2 etwas fehlt, gibt es keinen Tausch.
    pair.to_second.set(Mode::Down);
    let lists = pair.first.store.server_lists().await.unwrap();
    let (status, body) = pair.as_admin(&pair.first, "POST", swap, Value::Null).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(pair.first.store.server_lists().await.unwrap(), lists);
    // Danach geht es sofort normal weiter.
    let device = pair.device_without_waiting().await;
    device.write(case(1), "title", "geht").await;
    converge(&pair.first, &[&device]).await;

    let alone = Server::start(&[Permission::EditProjects]).await;
    let kim = alone.cookie(KIM).await;
    for path in [swap, promote] {
        let (status, body) = send(&alone, "POST", path, &kim, Value::Null).await;
        assert_eq!(status, 409, "{body}");
    }
}

/// Server 1 ist verloren und kommt später doch wieder.
#[tokio::test]
async fn old_first_server_confirms_nothing_after_the_promotion() {
    let mut pair = Pair::new().await;
    let mut one = pair.device().await;
    let lost = pair.device().await;
    one.write(case(1), "title", "vorher").await;
    converge(&pair.first, &[&one, &lost]).await;
    pair.same().await;
    // Das hat Server 1 noch endgültig bestätigt, aber nicht mehr übertragen.
    pair.cut();
    one.disconnect();
    lost.write(case(2), "title", "nur auf Server 1").await;
    converge(&pair.first, &[&lost]).await;
    drop(lost);
    let addresses = pair.addresses();
    pair.first.stop().await;
    one.connect_to(addresses).await;

    pair.stands_in().await;
    one.write(case(3), "title", "vorläufig").await;
    let mut other = Device::with_cookies(KIM, vec![(KIM, pair.admin.clone())]).await;
    other.connect(&pair.second.address()).await;
    sees(&other, 3, "vorläufig").await;
    let (status, body) = pair.promote().await;
    assert_eq!(status, 204, "{body}");
    // Was vorläufig war, bestätigt der neue Server 1 endgültig.
    let state = converge(&pair.second, &[&one, &other]).await;
    assert_eq!(title(&state, case(3)), "vorläufig");
    assert_eq!(state.history.iter().count(), 2);
    assert!(!has_interim(&pair.second));
    assert_eq!(role(&pair.second).await, Role::First);

    // Der alte Server 1 weiß noch nichts davon. Wer es weiß, glaubt ihm nicht.
    pair.restart_first().await;
    let mut informed = other;
    informed.connect(&pair.first.address()).await;
    informed
        .write(case(4), "title", "nicht bei dem alten")
        .await;
    informed.offline().await;
    assert_eq!(informed.waiting().await.len(), 1);

    // Sobald er es erfährt, bestätigt er nichts mehr und bringt zurück, was fehlte.
    let before = pair.first.store.last_confirmation().await.unwrap().unwrap();
    assert_eq!(before.place.term.promotions, 0);
    pair.reconnect();
    pair.same().await;
    let mut late = Device::with_cookies(KIM, vec![(KIM, pair.admin.clone())]).await;
    late.connect(&pair.first.address()).await;
    late.write(case(5), "title", "über den alten").await;
    let state = converge(&pair.second, &[&one, &late, &informed]).await;
    assert_eq!(state.history.iter().count(), 5);
    assert_eq!(title(&state, case(2)), "nur auf Server 1");
    pair.same().await;
    assert_eq!(role(&pair.first).await, Role::Second);
    let last = pair.first.store.last_confirmation().await.unwrap().unwrap();
    assert_eq!(last.place.term.promotions, 1);

    // Und jetzt springt er selbst für den neuen Server 1 ein.
    pair.second.stop().await;
    eventually("der alte Server 1 springt ein", async || {
        let info = pair.info(&pair.first).await;
        (info["is_standing_in"] == true).then_some(())
    })
    .await;
}

impl Pair {
    async fn device_without_waiting(&self) -> Device {
        let mut device = Device::new(&self.first, ALEX).await;
        device.connect(&self.first.address()).await;
        device
    }
}

/// Server 2 hat die Datei schon, denn sie wurde vor dem Ausfall hochgeladen.
#[tokio::test]
async fn gdtf_file_entered_during_the_failure_reaches_the_first_server() {
    let mut pair = Pair::new().await;
    let permissions = [Permission::ReadGdtf, Permission::WriteGdtf];
    pair.first.allow(&permissions).await;
    let device = pair.device().await;
    let bytes = gdtf("Spot 1");
    let content = FileContent {
        hash: *put_file(pair.first.files(), &bytes).as_bytes(),
        size: bytes.len() as u64,
    };
    pair.first.has_uploaded(ALEX, content).await;
    pair.same().await;
    eventually("Server 2 hat auch die Datei", async || {
        let hash = ContentHash::from_bytes(content.hash);
        pair.second.files().find(hash).unwrap().map(drop)
    })
    .await;

    pair.first.stop().await;
    pair.stands_in().await;
    let history = device.store.load().await.unwrap();
    let details = ep_gdtf::read(&bytes).unwrap();
    let object = GdtfFile::object(content);
    for action in GdtfFile::add(&history, content, &details) {
        device.change(object, action).await;
    }
    pair.restart_first().await;
    pair.is_handed_back().await;
    eventually("Server 1 hat den Eintrag", async || {
        pair.first.store.gdtf_file(object.object).await.unwrap()
    })
    .await;
    pair.same().await;
    assert!(device.store.refused().await.unwrap().is_empty());
}

#[tokio::test]
async fn removed_second_server_accepts_nothing_any_more() {
    let mut pair = Pair::new().await;
    let device = pair.device().await;
    let alex = pair.first.cookie(ALEX).await;
    let path = "/api/main-servers/second";
    for (cookie, expected) in [("", 401), (alex.as_str(), 403)] {
        let answer = send(&pair.first, "DELETE", path, cookie, Value::Null).await;
        assert_eq!(answer.0, expected, "{}", answer.1);
    }
    assert!(pair.info(&pair.first).await["second"].is_object());

    let (status, body) = pair.remove_second().await;
    assert_eq!((status, &body["was_told"]), (200, &json!(true)));
    pair.second_is_retired().await;
    let info = pair.info(&pair.first).await;
    assert_eq!(info["second"], Value::Null);
    assert_eq!(pair.remove_second().await.0, 409);

    // Auch ohne Server 1 springt er nicht ein und lässt sich nicht befördern.
    device.write(case(1), "title", "ohne Server 2").await;
    converge(&pair.first, &[&device]).await;
    pair.first.stop().await;
    pair.second.stop().await;
    pair.restart_second().await;
    let (status, body) = pair.promote().await;
    assert_eq!(status, 410, "{body}");
    let text = body.to_string();
    assert!(text.contains(&pair.to_first.address()), "{text}");
    tokio::time::sleep(SwitchTimes::default().to_other + Duration::from_secs(2)).await;
    assert_eq!(pair.promote().await.0, 410);
    assert!(!has_interim(&pair.second));

    // Danach lässt sich ein neuer, leerer Server verbinden.
    pair.restart_first().await;
    pair.second = Server::start_empty().await;
    pair.to_second.forward_to(&pair.second);
    let body = json!({
        "address": pair.to_second.address(),
        "code": pair.second.code(),
        "own_address": pair.to_first.address(),
    });
    let (status, body) = pair.as_admin(&pair.first, "POST", path, body).await;
    assert_eq!(status, 201, "{body}");
    pair.same().await;
}

/// Server 2 springt gerade ein, während ihn ein Admin auf Server 1 trennt.
#[tokio::test]
async fn second_server_learns_later_that_it_was_removed() {
    let pair = Pair::new().await;
    let mut device = pair.device().await;
    pair.cut();
    device.disconnect();
    device.connect_to(vec![pair.second.address()]).await;
    pair.stands_in().await;
    device.write(case(1), "title", "vorläufig").await;
    eventually("Server 2 hat es", async || {
        has_interim(&pair.second).then_some(())
    })
    .await;

    let (status, body) = pair.remove_second().await;
    assert_eq!((status, &body["was_told"]), (200, &json!(false)));
    // Er hört davon, ohne neu zu starten.
    pair.reconnect();
    pair.second_is_retired().await;

    // Was er nur vorläufig hatte, kommt vom Gerät.
    device.disconnect();
    device.connect_to(vec![pair.first.address()]).await;
    let state = converge(&pair.first, &[&device]).await;
    assert_eq!(title(&state, case(1)), "vorläufig");
}

#[tokio::test]
async fn second_server_learns_after_a_restart_that_it_was_removed() {
    let mut pair = Pair::new().await;
    pair.second.stop().await;
    let (status, body) = pair.remove_second().await;
    assert_eq!((status, &body["was_told"]), (200, &json!(false)));
    pair.restart_second().await;
    pair.second_is_retired().await;
}
