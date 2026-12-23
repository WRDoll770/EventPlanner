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
use reqwest::{
    Client, Method, Response, StatusCode,
    header::{CONTENT_DISPOSITION, CONTENT_RANGE, COOKIE, ETAG, IF_RANGE, RANGE, SET_COOKIE},
    redirect::Policy,
};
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

impl App {
    /// Der Zugang, den die App im lokalen Netz selbst öffnet, von diesem Rechner aus.
    async fn direct(&self) -> String {
        self.until_overview("direkter Zugang", |now| now.direct.is_some())
            .await;
        let direct = self.backend.shares(0).await.unwrap().direct.unwrap();
        // Nur in einem Rechner ohne Netz gibt es hier keine Adresse.
        let (_, port) = direct.addresses[0].server.rsplit_once(':').unwrap();
        format!("http://127.0.0.1:{port}")
    }
}

async fn is_closed(address: &str) -> bool {
    let address = address.trim_start_matches("http://");
    TcpStream::connect(address).await.is_err()
}

/// „Zu“ heißt: Der Rechner nimmt keine Verbindung mehr an.
async fn until_closed(address: &str) {
    let closing = async {
        while !is_closed(address).await {
            sleep(Duration::from_millis(20)).await;
        }
    };
    let result = timeout(PATIENCE, closing).await;
    assert!(result.is_ok(), "der Zugang ist noch offen");
}

async fn occupy_fixed_port() -> TcpListener {
    let occupying = async {
        loop {
            if let Ok(listener) = TcpListener::bind("0.0.0.0:8481").await {
                return listener;
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    let result = timeout(PATIENCE, occupying).await;
    result.expect("der Anschluss wird frei")
}

#[tokio::test]
async fn directly_only_the_page_and_the_file_are_reachable() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    app.file("privat.txt", b"geheim");
    let original = content(3 * MIB + 5);
    let link = app
        .share(app.file("Film ä.mov", &original), None, HOUR)
        .await;
    let direct = app.direct().await;
    let page = format!("{direct}{}", link.path());

    let text = reqwest::get(&page).await.unwrap().text().await.unwrap();
    assert!(text.contains("Kim teilt mit dir") && text.contains("Film ä.mov"));
    let whole = load(&direct, link).await;
    assert_eq!(whole.status(), StatusCode::OK);
    let disposition = whole.headers()[CONTENT_DISPOSITION].to_str().unwrap();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    let tag = whole.headers()[ETAG].clone();
    assert!(whole.bytes().await.unwrap() == original);
    app.until_result(link, DownloadResult::Finished).await;

    let client = Client::new();
    let rest = client
        .get(format!("{page}/0"))
        .header(RANGE, format!("bytes={MIB}-"))
        .header(IF_RANGE, tag)
        .send()
        .await
        .unwrap();
    assert_eq!(rest.status(), StatusCode::PARTIAL_CONTENT);
    let expected = format!("bytes {MIB}-{}/{}", original.len() - 1, original.len());
    assert_eq!(rest.headers()[CONTENT_RANGE], expected);
    assert!(rest.bytes().await.unwrap() == original[MIB..]);

    // Weder die Website noch der temporäre Server noch andere Dateien.
    let foreign = "/s/0123456789abcdef0123456789abcdef";
    let own = link.path();
    for path in [
        "/",
        "/index.html",
        "/style.css",
        "/s",
        "/s/",
        "/api/health",
        "/api/session",
        "/api/temp-shares",
        ep_json::LAN_API,
        foreign,
        &format!("{foreign}/0"),
        &format!("{own}/1"),
        &format!("{own}/-1"),
        &format!("{own}/privat.txt"),
        &format!("{own}/..%2Fprivat.txt"),
        &format!("{own}/0/0"),
    ] {
        let answer = client.get(format!("{direct}{path}")).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
        let text = answer.text().await.unwrap();
        assert!(!text.contains("Film") && !text.contains("Kim"), "{path}");
    }
    for method in [Method::PUT, Method::DELETE, Method::PATCH] {
        let answer = client.request(method, format!("{page}/0")).send().await;
        assert_eq!(answer.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}

#[tokio::test]
async fn directly_a_preview_is_shown_and_is_no_download() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let link = app.share(app.file("Patch.csv", b"Front;1"), None, HOUR);
    let link = link.await;
    let page = format!("{}{}", app.direct().await, link.path());

    let text = reqwest::get(&page).await.unwrap().text().await.unwrap();
    let source = format!("{}/0?show=true", link.path());
    assert!(text.contains(&source), "{text}");
    let shown = reqwest::get(format!("{page}/0?show=true")).await.unwrap();
    assert_eq!(shown.status(), StatusCode::OK);
    let disposition = shown.headers()[CONTENT_DISPOSITION].to_str().unwrap();
    assert!(disposition.starts_with("inline;"), "{disposition}");
    assert_eq!(shown.text().await.unwrap(), "Front;1");
    let now = app.backend.shares(0).await.unwrap();
    assert!(now.shares.get(link).unwrap().downloads.is_empty());
}

#[tokio::test]
async fn ending_a_share_closes_the_direct_port() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    assert!(app.backend.shares(0).await.unwrap().direct.is_none());
    let original = content(48 * MIB);
    let link = app.share(app.file("Film.mov", &original), None, HOUR).await;
    let other = app.share(app.file("a.txt", b"Hallo"), None, HOUR).await;
    let direct = app.direct().await;
    let mut response = load(&direct, link).await;
    let mut received = Vec::new();
    assert!(read(&mut response, &mut received, MIB).await);
    assert!(app.backend.is_loading().await);

    app.backend.end_share(link).await.unwrap();
    assert!(!read(&mut response, &mut received, original.len()).await);
    assert!(received.len() < original.len());
    // Der andere läuft weiter.
    let still = load(&direct, other).await;
    assert_eq!(still.bytes().await.unwrap(), "Hallo");
    assert_eq!(load(&direct, link).await.status(), StatusCode::NOT_FOUND);

    app.backend.end_share(other).await.unwrap();
    until_closed(&direct).await;
    app.until_overview("Ende", |now| now.direct.is_none()).await;
}

#[tokio::test]
async fn expiry_closes_the_direct_port_and_extending_opens_it_again() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    // Mit einem beliebigen Anschluss, denn um den festen streiten sich die Tests.
    let _occupied = occupy_fixed_port().await;
    let original = content(48 * MIB);
    let short = Duration::from_secs(5);
    let link = app
        .share(app.file("Film.mov", &original), None, short)
        .await;
    let direct = app.direct().await;
    let mut response = load(&direct, link).await;
    let mut received = Vec::new();
    assert!(read(&mut response, &mut received, MIB).await);
    until_closed(&direct).await;
    // Ein laufender Download darf fertig werden.
    assert!(read(&mut response, &mut received, original.len()).await);
    assert!(received == original, "der Inhalt stimmt nicht");
    app.until_result(link, DownloadResult::Finished).await;

    app.backend.extend_share(link, HOUR).await.unwrap();
    // Derselbe Code gilt weiter.
    assert_eq!(app.direct().await, direct);
    assert_eq!(load(&direct, link).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn direct_downloads_need_no_server_and_end_with_the_login() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let link = app.share(app.file("a.txt", b"Hallo"), None, HOUR).await;
    let direct = app.direct().await;
    let address = server.stop().await;
    app.until_overview("Abbruch", |now| now.is_broken).await;
    let response = load(&direct, link).await;
    assert_eq!(response.bytes().await.unwrap(), "Hallo");

    let _server = TestServer::start(folder.path(), Some(&address)).await;
    app.until_overview("Rückkehr", |now| now.is_connected).await;
    app.send("DELETE", "api/session", json!({})).await;
    until_closed(&direct).await;
}

#[tokio::test]
async fn a_server_in_the_network_replaces_the_direct_access() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    app.share(app.file("a.txt", b"Hallo"), None, HOUR).await;
    let direct = app.direct().await;
    let body = json!({ "address": "https://lan.example.com" });
    app.send("PUT", "api/local-address", body).await;
    app.until_overview("Server im Netz", |now| now.direct.is_none())
        .await;
    until_closed(&direct).await;
    app.send("DELETE", "api/local-address", json!({})).await;
    app.direct().await;
}

#[tokio::test]
async fn directly_the_password_counts_too() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::start(&server.address, &server.code).await;
    let path = app.file("a.txt", b"Hallo");
    let link = app.share(path, Some("geheim"), HOUR).await;
    let direct = app.direct().await;
    let page = format!("{direct}{}", link.path());
    assert_eq!(load(&direct, link).await.status(), StatusCode::FORBIDDEN);
    let client = Client::builder().redirect(Policy::none()).build().unwrap();
    let enter = async |password: &str| {
        let form = [("password", password)];
        client.post(&page).form(&form).send().await.unwrap()
    };
    assert_eq!(enter("falsch").await.status(), StatusCode::FORBIDDEN);
    let right = enter("geheim").await;
    assert_eq!(right.status(), StatusCode::SEE_OTHER);
    let cookie = right.headers()[SET_COOKIE].to_str().unwrap();
    // Ohne HTTPS nähme der Browser es sonst nicht an.
    assert!(!cookie.contains("Secure"), "{cookie}");
    let cookie = cookie.split(';').next().unwrap();
    let get = async |server: &str| {
        let address = format!("{server}{}/0", link.path());
        let request = client.get(address).header(COOKIE, cookie);
        request.send().await.unwrap()
    };
    assert_eq!(get(&direct).await.bytes().await.unwrap(), "Hallo");
    // Wer im lokalen Netz mitliest, kommt damit nicht beim Server weiter.
    assert_eq!(get(&server.address).await.status(), StatusCode::FORBIDDEN);

    // Auch hier bremst die App das Durchprobieren.
    let mut last = StatusCode::OK;
    for _ in 0..20 {
        last = enter("falsch").await.status();
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}
