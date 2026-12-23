//! Prüft den zweiten Hauptserver mit zwei echten Containern.
//!
//! Braucht Docker und das Bild `event-planner-server`, darum nicht Teil von
//! „cargo test“. Aufruf: `scripts/test-two-servers.sh`.

#![cfg(unix)]

mod common;

use std::{
    fs,
    net::{SocketAddr, TcpListener},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use common::{Device, Mode, PATIENCE, Proxy, case, eventually, http, noise, put_file, title};
use ep_core::Id;
use ep_store::{FileLimits, FileStore, Store};
use serde_json::{Value, json};
use tempfile::TempDir;

const IMAGE: &str = "event-planner-server";
/// Hält nur das gemeinsame Netz der beiden Server offen.
const NETWORK_IMAGE: &str = "gcr.io/distroless/python3-debian13:nonroot";
const LIMITS: FileLimits = FileLimits {
    max_file: u64::MAX,
    max_total: u64::MAX,
};
const PASSWORD: &str = "nur-fuer-diesen-test";
const LARGE: usize = 150_000_000;

fn docker(arguments: &[&str]) -> String {
    let output = Command::new("docker").args(arguments).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "docker {arguments:?}: {errors}");
    // Das Protokoll eines Containers kommt auf beiden Wegen.
    String::from_utf8_lossy(&output.stdout).into_owned() + &errors
}

/// Räumt beim Verschwinden auf, auch wenn der Test scheitert.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = Command::new("docker").args(["logs", &self.0]).output();
            if let Ok(log) = log {
                let text = String::from_utf8_lossy(&log.stdout);
                eprintln!("== {}\n{text}", self.0);
            }
        }
        let _ = Command::new("docker")
            .args(["rm", "--force", "--volumes", &self.0])
            .output();
    }
}

struct Server {
    container: Container,
    data: PathBuf,
    /// So erreicht ihn dieser Test.
    outside: SocketAddr,
    /// So erreichen sich die beiden Server. Beide liegen im selben Netz, darum
    /// geht es ohne Verschlüsselung.
    inside: String,
}

impl Server {
    /// Im gemeinsamen Netz von `network`.
    fn create(network: &Container, name: &str, data: PathBuf, port: u16) -> Self {
        let mode = format!("container:{}", network.0);
        let container = Self::container(format!("{}-{name}", network.0), &mode, &data, port);
        let published = docker(&["port", &network.0, &format!("{port}/tcp")]);
        Self {
            container,
            data,
            outside: published.lines().next().unwrap().parse().unwrap(),
            inside: format!("http://127.0.0.1:{port}"),
        }
    }

    /// Im Netz dieses Rechners. Nur so geht der Weg zwischen den Servern durch eine
    /// Leitung, die der Test trennen kann.
    fn create_on_host(name: &str, data: PathBuf) -> Self {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let outside = free.local_addr().unwrap();
        drop(free);
        let name = format!("event-planner-test-{}-{name}", std::process::id());
        Self {
            container: Self::container(name, "host", &data, outside.port()),
            data,
            outside,
            inside: format!("http://{outside}"),
        }
    }

    fn container(name: String, network: &str, data: &Path, port: u16) -> Container {
        // Mit dem eigenen Nutzer, damit der Test die Daten lesen kann.
        let owner = fs::metadata(data).unwrap();
        let container = Container(name);
        // Im Netz dieses Rechners soll niemand von außen darauf zugreifen.
        let host = if network == "host" {
            "127.0.0.1"
        } else {
            "0.0.0.0"
        };
        let listen = format!("EP_LISTEN={host}:{port}");
        docker(&[
            "create",
            "--name",
            &container.0,
            "--network",
            network,
            "--user",
            &format!("{}:{}", owner.uid(), owner.gid()),
            "--volume",
            &format!("{}:/data", data.display()),
            "--env",
            &listen,
            "--read-only",
            IMAGE,
        ]);
        container
    }

    async fn start(&self) {
        docker(&["start", &self.container.0]);
        eventually("der Server ist bereit", async || {
            ep_server::query_health(self.outside).await.ok()
        })
        .await;
    }

    /// Wie ein Stromausfall: ohne jede Vorwarnung.
    fn kill(&self) {
        docker(&["kill", &self.container.0]);
    }

    fn code(&self) -> String {
        let log = docker(&["logs", &self.container.0]);
        let line = log.lines().rfind(|line| line.contains("Einmalcode"));
        let (_, code) = line.unwrap().rsplit_once(": ").unwrap();
        code.to_owned()
    }

    async fn call(&self, method: &str, path: &str, cookie: &str, body: Value) -> common::Answer {
        http(self.outside, method, path, cookie, &body).await
    }

    /// Richtet ihn mit dem Admin Kim ein und meldet Kim an.
    async fn set_up(&self) -> (Id, String) {
        let setup = json!({ "code": self.code(), "name": "Kim", "password": PASSWORD });
        let answer = self.call("POST", "/api/setup", "", setup).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        let person = answer.body["id"].as_str().unwrap().parse().unwrap();
        let login = json!({ "name": "Kim", "password": PASSWORD });
        let answer = self.call("POST", "/api/session", "", login).await;
        let cookie = answer.head.lines().find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.split(';').next().unwrap().to_owned())
        });
        (person, cookie.unwrap())
    }

    /// Verbindet diesen Server mit `second`, jeweils unter der genannten Adresse.
    async fn pair(&self, cookie: &str, own: &str, second: &Self, address: &str) {
        let connect = json!({
            "address": address,
            "code": second.code(),
            "own_address": own,
        });
        let path = "/api/main-servers/second";
        let answer = self.call("POST", path, cookie, connect).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
    }

    async fn is_complete(&self, cookie: &str) -> bool {
        let path = "/api/main-servers";
        let answer = self.call("GET", path, cookie, Value::Null).await;
        answer.body["second"]["is_complete"] == true
    }

    /// Springt dieser Server gerade ein?
    async fn stands_in(&self, cookie: &str) -> bool {
        let path = "/api/main-servers";
        let answer = self.call("GET", path, cookie, Value::Null).await;
        answer.body["is_standing_in"] == true
    }

    /// So viel der großen Datei ist angekommen.
    fn received(&self) -> u64 {
        let Ok(uploads) = fs::read_dir(self.data.join("files/uploads")) else {
            return 0;
        };
        uploads
            .filter_map(|file| Some(file.ok()?.metadata().ok()?.len()))
            .sum()
    }

    async fn received_at_least(&self, bytes: u64) {
        eventually("die Datei ist unterwegs", async || {
            (self.received() >= bytes).then_some(())
        })
        .await;
        assert!(self.received() < LARGE as u64, "zu spät für den Abbruch");
    }
}

fn folder(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir(&path).unwrap();
    path
}

#[tokio::test]
#[ignore = "braucht Docker, siehe scripts/test-two-servers.sh"]
async fn copy_is_complete_after_both_servers_crashed_midway() {
    let directory = TempDir::new().unwrap();
    let network = Container(format!("event-planner-test-{}", std::process::id()));
    docker(&[
        "run",
        "--detach",
        "--name",
        &network.0,
        "--publish",
        "127.0.0.1::8081",
        "--publish",
        "127.0.0.1::8082",
        NETWORK_IMAGE,
        "-c",
        "import time; time.sleep(3600)",
    ]);
    let first = Server::create(&network, "1", folder(directory.path(), "one"), 8081);
    let second = Server::create(&network, "2", folder(directory.path(), "two"), 8082);
    // Hochladen geht über die Schnittstelle noch nicht (#24).
    let files = FileStore::open(first.data.join("files"), LIMITS).unwrap();
    put_file(&files, &noise(LARGE, 1));
    put_file(&files, b"Rider");
    drop(files);
    first.start().await;
    second.start().await;

    println!("== Server 1 einrichten");
    let (person, cookie) = first.set_up().await;
    let mut device = Device::with_cookies(person, vec![(person, cookie.clone())]).await;
    for number in 1..=200 {
        device
            .write(case(number), "title", &format!("Case {number}"))
            .await;
    }
    device.connect(&format!("http://{}", first.outside)).await;
    let all_confirmed = async || {
        eventually("Server 1 hat alles bestätigt", async || {
            device.waiting().await.is_empty().then_some(())
        })
        .await;
    };
    all_confirmed().await;

    println!("== Verbinden");
    let (own, address) = (&first.inside, &second.inside);
    first.pair(&cookie, own, &second, address).await;

    println!("== Keycloak einstellen");
    let settings = json!({
        "issuer": "https://login.example.com/realms/team",
        "client_id": "event-planner",
        "access_role": "planner",
        "client_secret": PASSWORD,
        "redirect_urls": ["https://s1.example.com/api/oidc/callback"],
    });
    let path = "/api/oidc/settings";
    let answer = first.call("PUT", path, &cookie, settings).await;
    assert_eq!(answer.status, 200, "{}", answer.body);

    println!("== Beide stürzen mitten in der Übertragung ab");
    second.received_at_least(20_000_000).await;
    second.kill();
    let before = second.received();
    second.start().await;
    second.received_at_least(before + 20_000_000).await;
    first.kill();
    let before = second.received();
    first.start().await;
    assert!(
        second.received() >= before,
        "die Übertragung beginnt von vorn"
    );
    device.wake();

    let complete = async || {
        tokio::time::timeout(PATIENCE * 3, async {
            loop {
                if first.is_complete(&cookie).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("die Kopie ist vollständig");
    };
    complete().await;

    println!("== Server 2 ist aus");
    docker(&["stop", &second.container.0]);
    device.write(case(1), "title", "ohne Server 2").await;
    let account = json!({ "name": "Alex", "password": PASSWORD });
    let answer = first.call("POST", "/api/accounts", &cookie, account).await;
    assert_eq!(answer.status, 201, "{}", answer.body);
    all_confirmed().await;
    second.start().await;
    complete().await;

    println!("== Keine eigene Einrichtung");
    let setup = json!({ "code": second.code(), "name": "Eve", "password": PASSWORD });
    // Server 2 leitet weiter, und Server 1 ist schon eingerichtet.
    let answer = second.call("POST", "/api/setup", "", setup).await;
    assert_eq!(answer.status, 409, "{}", answer.body);

    println!("== Beide vergleichen");
    docker(&["stop", &first.container.0, &second.container.0]);
    let one = open(&first.data).await;
    let two = open(&second.data).await;
    let admin = two.initial_setup().await.unwrap().local_admin();
    assert_eq!(admin, Some(person));
    assert!(one.server_copy().await.unwrap().tables == two.server_copy().await.unwrap().tables);
    let saved = two.oidc_settings().await.unwrap().draft.unwrap().0;
    assert!(saved.encrypted_client_secret.is_some());
    let key = |server: &Server| fs::read(server.data.join("oidc-secret.key")).unwrap();
    assert!(key(&first) == key(&second));
    let confirmations = one.confirmations_after(0, 1000).await.unwrap();
    assert_eq!(confirmations.len(), 201);
    assert_eq!(
        confirmations,
        two.confirmations_after(0, 1000).await.unwrap()
    );
    assert_eq!(one.snapshot().await.unwrap(), two.snapshot().await.unwrap());
    let list = |server: &Server| {
        // Beim Übernehmen hat Server 2 jede Datei gegen ihre Prüfsumme geprüft.
        let files = FileStore::open(server.data.join("files"), LIMITS).unwrap();
        let mut list = files.list().unwrap();
        list.sort_unstable();
        list
    };
    assert_eq!(list(&first).len(), 2);
    assert_eq!(list(&first), list(&second));
}

/// Jede Zeile der Tabelle „Was in welcher Lage passiert“ in `docs/ARCHITEKTUR.md`.
#[tokio::test]
#[ignore = "braucht Docker, siehe scripts/test-two-servers.sh"]
async fn nothing_is_lost_in_any_situation() {
    let directory = TempDir::new().unwrap();
    let first = Server::create_on_host("first", folder(directory.path(), "one"));
    let second = Server::create_on_host("second", folder(directory.path(), "two"));
    first.start().await;
    second.start().await;
    let to_first = Proxy::start_to(first.outside).await;
    let to_second = Proxy::start_to(second.outside).await;
    let (person, cookie) = first.set_up().await;
    let (own, address) = (to_first.address(), to_second.address());
    first.pair(&cookie, &own, &second, &address).await;
    let complete = async || {
        eventually("die Kopie ist vollständig", async || {
            first.is_complete(&cookie).await.then_some(())
        })
        .await;
    };
    let standing_in = async |expected: bool| {
        eventually("Server 2 springt ein oder gibt zurück", async || {
            (second.stands_in(&cookie).await == expected).then_some(())
        })
        .await;
    };
    complete().await;
    let device = async |servers: &[&Server]| {
        let mut device = Device::with_cookies(person, vec![(person, cookie.clone())]).await;
        let addresses = servers.iter().map(|server| server.inside.clone()).collect();
        device.connect_to(addresses).await;
        device.online().await;
        device
    };
    let both = device(&[&first, &second]).await;
    let only_second = device(&[&second]).await;
    // Wartet, bis alle alles haben und Server 1 es endgültig bestätigt hat.
    let converge = async |count: usize| {
        eventually("alle haben denselben Stand", async || {
            let state = both.store.snapshot().await.unwrap();
            let is_done = state.history.iter().count() == count
                && state == only_second.store.snapshot().await.unwrap()
                && both.waiting().await.is_empty()
                && only_second.waiting().await.is_empty();
            is_done.then_some(())
        })
        .await;
    };

    println!("== Gerät erreicht nur Server 2, die Server sehen sich");
    only_second.write(case(1), "title", "weitergeleitet").await;
    converge(1).await;
    assert!(!second.stands_in(&cookie).await);

    println!("== Beide laufen, sehen sich aber nicht");
    to_first.set(Mode::Down);
    to_second.set(Mode::Down);
    standing_in(true).await;
    // Wer beide erreicht, bleibt bei Server 1.
    both.write(case(2), "title", "bei Server 1").await;
    eventually("Server 1 bestätigt endgültig", async || {
        both.waiting().await.is_empty().then_some(())
    })
    .await;
    only_second.write(case(3), "title", "bei Server 2").await;
    // Ein zweites Gerät sieht es dort, aber bestätigt ist es nur vorläufig.
    let witness = device(&[&second]).await;
    eventually("Server 2 gibt es weiter", async || {
        let state = witness.store.snapshot().await.unwrap();
        (state.history.iter().count() == 2).then_some(())
    })
    .await;
    drop(witness);
    assert_eq!(only_second.waiting().await.len(), 1);
    to_first.set(Mode::Open);
    to_second.set(Mode::Open);
    converge(3).await;
    standing_in(false).await;
    complete().await;

    println!("== Server 1 ist aus");
    first.kill();
    standing_in(true).await;
    both.write(case(1), "title", "ohne Server 1").await;
    eventually("Server 2 gibt es weiter", async || {
        let state = only_second.store.snapshot().await.unwrap();
        (title(&state, case(1)) == "ohne Server 1").then_some(())
    })
    .await;
    assert_eq!(both.waiting().await.len(), 1);
    first.start().await;
    converge(4).await;
    standing_in(false).await;
    complete().await;

    println!("== Beide sind weg");
    first.kill();
    second.kill();
    both.offline().await;
    // Der temporäre Server kommt mit #30. Bis dahin bleibt es auf dem Gerät.
    both.write(case(4), "title", "ganz ohne Server").await;
    only_second.write(case(5), "title", "auch ohne").await;
    second.start().await;
    first.start().await;
    converge(6).await;
    standing_in(false).await;
    complete().await;

    println!("== Beide vergleichen");
    docker(&["stop", &first.container.0, &second.container.0]);
    let one = open(&first.data).await;
    let two = open(&second.data).await;
    let confirmations = one.confirmations_after(0, 1000).await.unwrap();
    assert_eq!(confirmations.len(), 6);
    assert_eq!(
        confirmations,
        two.confirmations_after(0, 1000).await.unwrap()
    );
    assert!(one.server_copy().await.unwrap().tables == two.server_copy().await.unwrap().tables);
}

async fn open(data: &Path) -> Store {
    Store::open(data.join("event-planner.db")).await.unwrap()
}
