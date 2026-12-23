//! Teilt Dateien aus der App über einen echten Hauptserver, ohne Fenster.

mod common;

use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};

use common::TestServer;
use ep_app::{AppError, Backend, WebFiles};
use ep_json::ServerRequest;
use ep_sync::temp_share::{
    DownloadResult, Link, Over, Share, ShareOverview, Status, TransferState,
};
use reqwest::Response;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};

const PASSWORD: &str = "nur für Tests erfunden";
const HOUR: Duration = Duration::from_secs(60 * 60);
const MIB: usize = 1024 * 1024;
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(60);

/// Das Netz zwischen App und Server. Es lässt sich trennen.
struct Network {
    address: SocketAddr,
    server: SocketAddr,
    running: JoinHandle<()>,
}

impl Network {
    async fn start(server: &str) -> Self {
        let server = server.trim_start_matches("http://").parse().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let running = tokio::spawn(forward(listener, server));
        Self {
            address,
            server,
            running,
        }
    }

    /// Reißt alle Verbindungen ab und lässt keine neuen zu.
    async fn cut(&mut self) {
        self.running.abort();
        let _ = (&mut self.running).await;
    }

    async fn restore(&mut self) {
        let listener = TcpListener::bind(self.address).await.unwrap();
        self.running = tokio::spawn(forward(listener, self.server));
    }
}

async fn forward(listener: TcpListener, server: SocketAddr) {
    // Endet diese Aufgabe, reißen auch die Verbindungen ab.
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let (mut near, _) = listener.accept().await.unwrap();
        connections.spawn(async move {
            if let Ok(mut far) = TcpStream::connect(server).await {
                let _ = copy_bidirectional(&mut near, &mut far).await;
            }
        });
    }
}

/// Eine App, in der der Admin Kim angemeldet ist.
struct App {
    backend: Backend,
    folder: TempDir,
}

impl App {
    async fn start(address: &str, code: &str) -> Self {
        let folder = TempDir::new().unwrap();
        let backend = Backend::open(&folder.path().join("daten"), WebFiles::default())
            .await
            .unwrap();
        backend.connect(Some(address)).await.unwrap();
        let app = Self { backend, folder };
        let body = json!({ "code": code, "name": "Kim", "password": PASSWORD });
        app.send("POST", "api/setup", body).await;
        let body = json!({ "name": "Kim", "password": PASSWORD });
        app.send("POST", "api/session", body).await;
        app
    }

    async fn send(&self, method: &str, path: &str, body: Json) {
        let request = ServerRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body: Some(body.to_string()),
        };
        let answer = self.backend.request(request).await.unwrap();
        assert!(matches!(answer.status, 200..=204), "{answer:?}");
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.folder.path().join(name);
        fs::write(&path, content).unwrap();
        path
    }

    /// Teilt und wartet auf die Zustimmung des Servers.
    async fn share(&self, path: PathBuf, password: Option<&str>, duration: Duration) -> Link {
        let chosen = self.backend.choose_files(vec![path]).await.unwrap();
        let password = password.map(str::to_owned);
        let sharing = self.backend.share(&chosen.id, password, duration);
        let link = sharing.await.unwrap();
        self.until(link, "Zustimmung", |share| {
            matches!(share.status, Status::Shared { .. })
        })
        .await;
        link
    }

    /// Wartet wie die Oberfläche auf Neues, bis `check` stimmt.
    async fn until(&self, link: Link, what: &str, check: impl Fn(&Share) -> bool) {
        self.until_overview(what, |now| now.shares.get(link).is_some_and(&check))
            .await;
    }

    async fn until_overview(&self, what: &str, check: impl Fn(&ShareOverview) -> bool) {
        let waiting = async {
            let mut seen = 0;
            loop {
                let overview = self.backend.shares(seen).await.unwrap();
                if check(&overview) {
                    return;
                }
                seen = overview.version;
            }
        };
        let result = timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "Zu lange gewartet: {what}");
    }

    async fn until_result(&self, link: Link, wanted: DownloadResult) {
        let what = format!("{wanted:?}");
        self.until(link, &what, |share| {
            share.downloads.first().map(|download| download.state)
                == Some(TransferState::Done(wanted))
        })
        .await;
    }
}

/// Ein Inhalt, bei dem vertauschte Teile auffallen.
fn content(length: usize) -> Vec<u8> {
    let numbers = (0..length.div_ceil(8) as u64).flat_map(u64::to_be_bytes);
    numbers.take(length).collect()
}

/// Lädt als Empfänger direkt beim Server.
async fn load(server: &str, link: Link) -> Response {
    let address = format!("{server}{}/0", link.path());
    reqwest::get(address).await.unwrap()
}

/// Liest weiter, bis `wanted` Bytes da sind oder der Download abbricht.
async fn read(response: &mut Response, content: &mut Vec<u8>, wanted: usize) -> bool {
    let reading = async {
        while content.len() < wanted {
            match response.chunk().await {
                Ok(Some(part)) => content.extend_from_slice(&part),
                Ok(None) | Err(_) => return false,
            }
        }
        true
    };
    timeout(PATIENCE, reading)
        .await
        .expect("der Download steht")
}

#[tokio::test]
async fn download_survives_a_short_loss_of_the_network() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let mut network = Network::start(&server.address).await;
    let app = App::start(&format!("http://{}", network.address), &server.code).await;
    // Viel mehr, als unterwegs in Puffern Platz hat.
    let original = content(48 * MIB + 5);
    let link = app.share(app.file("Film.mov", &original), None, HOUR).await;

    let mut response = load(&server.address, link).await;
    let mut received = Vec::new();
    assert!(read(&mut response, &mut received, MIB).await);
    assert!(app.backend.is_loading().await);
    network.cut().await;
    app.until_overview("Abbruch", |now| now.is_broken && !now.is_connected)
        .await;
    app.until(link, "Unterbrechung", |share| {
        share.downloads[0].state == TransferState::Interrupted
    })
    .await;
    assert!(app.backend.is_sharing().await);
    // Ein Update startete die App neu, und das Laden bräche endgültig ab.
    let refused = app.backend.check_may_restart().await;
    assert!(matches!(refused, Err(AppError::RestartWhileSharing)));
    sleep(Duration::from_secs(2)).await;
    network.restore().await;

    assert!(read(&mut response, &mut received, original.len()).await);
    assert!(received == original, "der Inhalt stimmt nicht");
    app.until_result(link, DownloadResult::Finished).await;
    assert!(!app.backend.is_loading().await);
}

#[tokio::test]
async fn a_file_changed_during_the_download_stops_it_on_both_sides() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let original = content(48 * MIB);
    let path = app.file("Plan.pdf", &original);
    let link = app.share(path.clone(), None, HOUR).await;

    let mut response = load(&server.address, link).await;
    let mut received = Vec::new();
    assert!(read(&mut response, &mut received, MIB).await);
    // Gleich groß, nur später gespeichert.
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(UNIX_EPOCH + HOUR).unwrap();
    drop(file);

    assert!(!read(&mut response, &mut received, original.len()).await);
    assert!(received.len() < original.len() && original.starts_with(&received));
    app.until_result(link, DownloadResult::FileChanged).await;
    let is_named = |share: &Share| share.unreadable.contains(&0);
    app.until(link, "Hinweis auf die Datei", is_named).await;
    // Auch von vorn gibt es nur, was die Person ausgewählt hat.
    assert!(!load(&server.address, link).await.status().is_success());
}

#[tokio::test]
async fn the_link_stays_valid_after_a_restart_of_the_server() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let link = app.share(app.file("a.txt", b"Hallo"), None, HOUR).await;
    let address = server.stop().await;
    app.until_overview("Abbruch", |now| now.is_broken).await;
    let _server = TestServer::start(folder.path(), Some(&address)).await;
    app.until_overview("Rückkehr", |now| now.is_connected).await;
    app.until(link, "Zustimmung", |share| {
        matches!(share.status, Status::Shared { .. })
    })
    .await;
    // Die Anmeldung ist erst beim Server, wenn er sie beantwortet hat.
    let loading = async {
        loop {
            let response = load(&address, link).await;
            if response.status().is_success() {
                return response.bytes().await.unwrap();
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    assert_eq!(timeout(PATIENCE, loading).await.unwrap(), "Hallo");
}

#[tokio::test]
async fn an_expired_share_can_be_extended_and_an_ended_one_is_gone() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let short = Duration::from_millis(1);
    let link = app.share(app.file("a.txt", b"Hallo"), None, short).await;
    sleep(Duration::from_millis(50)).await;
    assert!(!app.backend.is_sharing().await);
    app.backend.check_may_restart().await.unwrap();
    assert_eq!(load(&server.address, link).await.status(), 404);

    app.backend.extend_share(link, HOUR).await.unwrap();
    let extending = async {
        while !app.backend.is_sharing().await {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, extending).await.unwrap();
    let response = load(&server.address, link).await;
    assert_eq!(response.bytes().await.unwrap(), "Hallo");

    app.backend.end_share(link).await.unwrap();
    let ending = async {
        while load(&server.address, link).await.status() != 404 {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, ending).await.unwrap();
    assert!(app.backend.shares(0).await.unwrap().shares.is_empty());
}

#[tokio::test]
async fn the_local_address_reaches_the_page_at_once() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    app.share(app.file("a.txt", b"Hallo"), None, HOUR).await;
    assert_eq!(
        app.backend
            .shares(0)
            .await
            .unwrap()
            .local_address
            .as_deref(),
        None
    );
    let address = "https://lan.example.com";
    app.send("PUT", "api/local-address", json!({ "address": address }))
        .await;
    app.until_overview("Adresse", |now| {
        now.local_address.as_deref() == Some(address)
    })
    .await;
    app.send("DELETE", "api/local-address", json!({})).await;
    app.until_overview("keine Adresse", |now| now.local_address.is_none())
        .await;
}

#[tokio::test]
async fn sharing_belongs_to_the_account() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let path = app.file("a.txt", b"Hallo");
    let link = app.share(path.clone(), Some("geheim"), HOUR).await;
    // Ohne Passwort kommt niemand an die Datei.
    let status = load(&server.address, link).await.status();
    assert!(!status.is_success(), "{status}");

    app.backend.ask_to_close(true).await;
    assert!(app.backend.shares(0).await.unwrap().asks_to_close);
    assert!(app.backend.ask_to_close(false).await);

    let seen = app.backend.shares(0).await.unwrap().version;
    let backend = app.backend.clone();
    let waiting = tokio::spawn(async move { backend.shares(seen).await.map(drop) });
    app.send("DELETE", "api/session", json!({})).await;
    // Die Oberfläche wartet danach nicht für immer.
    let result = timeout(PATIENCE, waiting).await.unwrap().unwrap();
    assert!(matches!(result, Ok(()) | Err(AppError::NotSignedIn)));
    assert!(!app.backend.is_sharing().await);
    let refused = app.backend.choose_files(vec![path]).await;
    assert!(matches!(refused, Err(AppError::NotSignedIn)));
}

#[tokio::test]
async fn an_ended_login_ends_the_sharing_with_a_reason() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let mut network = Network::start(&server.address).await;
    let app = App::start(&format!("http://{}", network.address), &server.code).await;
    let link = app.share(app.file("a.txt", b"Hallo"), None, HOUR).await;
    network.cut().await;
    // Ein neues Passwort auf einem anderen Gerät meldet diese App ab.
    let other = Backend::open(&app.folder.path().join("anderes"), WebFiles::default())
        .await
        .unwrap();
    other.connect(Some(&server.address)).await.unwrap();
    let other = App {
        backend: other,
        folder: TempDir::new().unwrap(),
    };
    let body = json!({ "name": "Kim", "password": PASSWORD });
    other.send("POST", "api/session", body).await;
    let body = json!({ "current_password": PASSWORD, "new_password": "auch nur erfunden" });
    other.send("PUT", "api/password", body).await;
    network.restore().await;
    app.until(link, "Abmeldung", |share| {
        share.status == Status::Over(Over::SignedOut)
    })
    .await;
    assert!(!app.backend.is_sharing().await);
}
