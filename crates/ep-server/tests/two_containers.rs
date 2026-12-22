//! Prüft den zweiten Hauptserver mit zwei echten Containern.
//!
//! Braucht Docker und das Bild `event-planner-server`, darum nicht Teil von
//! „cargo test“. Aufruf: `scripts/test-two-servers.sh`.

#![cfg(unix)]

mod common;

use std::{
    fs,
    net::SocketAddr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use common::{Device, PATIENCE, case, eventually, http, noise, put_file};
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
    /// So erreichen sich die beiden Server. Sie teilen sich ein Netz, darum geht
    /// es ohne Verschlüsselung.
    inside: String,
}

impl Server {
    fn create(network: &Container, name: &str, data: PathBuf, port: u16) -> Self {
        // Mit dem eigenen Nutzer, damit der Test die Daten lesen kann.
        let owner = fs::metadata(&data).unwrap();
        let container = Container(format!("{}-{name}", network.0));
        docker(&[
            "create",
            "--name",
            &container.0,
            "--network",
            &format!("container:{}", network.0),
            "--user",
            &format!("{}:{}", owner.uid(), owner.gid()),
            "--volume",
            &format!("{}:/data", data.display()),
            "--env",
            &format!("EP_LISTEN=0.0.0.0:{port}"),
            "--read-only",
            IMAGE,
        ]);
        let published = docker(&["port", &network.0, &format!("{port}/tcp")]);
        Self {
            container,
            data,
            outside: published.lines().next().unwrap().parse().unwrap(),
            inside: format!("http://127.0.0.1:{port}"),
        }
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
    let setup = json!({ "code": first.code(), "name": "Kim", "password": PASSWORD });
    let answer = first.call("POST", "/api/setup", "", setup).await;
    assert_eq!(answer.status, 201, "{}", answer.body);
    let person = answer.body["id"].as_str().unwrap().parse().unwrap();
    let login = json!({ "name": "Kim", "password": PASSWORD });
    let answer = first.call("POST", "/api/session", "", login.clone()).await;
    let cookie = answer.head.lines().find_map(|line| {
        let (name, value) = line.split_once(": ")?;
        name.eq_ignore_ascii_case("set-cookie")
            .then(|| value.split(';').next().unwrap().to_owned())
    });
    let cookie = cookie.unwrap();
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
    let connect = json!({
        "address": second.inside,
        "code": second.code(),
        "own_address": first.inside,
    });
    let path = "/api/main-servers/second";
    let answer = first.call("POST", path, &cookie, connect).await;
    assert_eq!(answer.status, 201, "{}", answer.body);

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
                let answer = first
                    .call("GET", "/api/main-servers", &cookie, Value::Null)
                    .await;
                if answer.body["second"]["is_complete"] == true {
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
    let answer = second.call("POST", "/api/setup", "", setup).await;
    assert_eq!(answer.status, 503, "{}", answer.body);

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

async fn open(data: &Path) -> Store {
    Store::open(data.join("event-planner.db")).await.unwrap()
}
