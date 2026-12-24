//! Tempshares über den temporären Server: Der PC und ein weiteres Gerät teilen Dateien,
//! während der Hauptserver für beide oder nur für den PC weg ist. Nur das Suchen im
//! Netz ist nachgestellt.

mod common;

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use common::TestServer;
use ep_app::{Backend, LocalNetwork, OwnNetwork, WebFile, WebFiles};
use ep_core::{Action, Field, Id, JoinState, Project, SwitchTimes, Value};
use ep_discovery::SearchError;
use ep_json::{
    Account, DeviceDecision, Place, ReceiveAnswer, ReceiveRequest, ReceivedState, ServerAnswer,
    ServerRequest, Snapshot, TempServerState, WriteRequest,
};
use ep_store::Store;
use ep_sync::temp_share::{
    AtTempServer, DownloadResult, Link, Over, Refusal, Share, ShareOverview, Status,
    TempServerAccess, TransferState,
};
use reqwest::{
    Client, Response, StatusCode,
    header::{COOKIE, SET_COOKIE},
    redirect::Policy,
};
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

const PASSWORD: &str = "nur für Tests erfunden";
const PROJECT: Id = Id::from_u128(10);
const HOUR: Duration = Duration::from_secs(60 * 60);
const MIB: usize = 1024 * 1024;
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(60);
const TIMES: SwitchTimes = SwitchTimes {
    to_other: Duration::from_millis(200),
    back: Duration::from_millis(1_500),
    to_temporary: Duration::from_millis(500),
};

/// Eine Leitung zu `target`, die sich trennen lässt.
struct Wire {
    address: SocketAddr,
    target: SocketAddr,
    running: JoinHandle<()>,
}

impl Wire {
    async fn to(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let running = tokio::spawn(forward(listener, target));
        Self {
            address,
            target,
            running,
        }
    }

    async fn cut(&mut self) {
        self.running.abort();
        let _ = (&mut self.running).await;
    }

    async fn restore(&mut self) {
        let listener = TcpListener::bind(self.address).await.unwrap();
        self.running = tokio::spawn(forward(listener, self.target));
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.running.abort();
    }
}

async fn forward(listener: TcpListener, target: SocketAddr) {
    // Endet diese Aufgabe, reißen auch die Verbindungen ab.
    let mut connections = JoinSet::new();
    loop {
        let (mut near, _) = listener.accept().await.unwrap();
        connections.spawn(async move {
            if let Ok(mut far) = TcpStream::connect(target).await {
                let _ = copy_bidirectional(&mut near, &mut far).await;
            }
        });
    }
}

/// Das lokale Netz. Den PC findet man dort nur über `way`, falls eine gelegt ist.
#[derive(Clone, Default)]
struct Cable(Arc<Mutex<Plan>>);

#[derive(Default)]
struct Plan {
    /// Der PC, und Geräte, die eine App mit Internet suchen.
    announced: Vec<(Id, u16)>,
    way: Option<SocketAddr>,
    is_strict: bool,
}

struct Announcement(Cable, (Id, u16));

impl Drop for Announcement {
    fn drop(&mut self) {
        let mut plan = self.0.0.lock().unwrap();
        let own = plan.announced.iter().position(|known| *known == self.1);
        plan.announced.remove(own.unwrap());
    }
}

impl Cable {
    fn port_of_pc(&self) -> u16 {
        let plan = self.0.lock().unwrap();
        // Wer nur sucht, nimmt keine Verbindungen an und nennt dafür Port 9.
        let mut ports = plan.announced.iter().map(|(_, port)| *port);
        ports.find(|port| *port != 9).unwrap()
    }
}

impl LocalNetwork for Cable {
    fn announce(&self, device: Id, port: u16) -> Result<Box<dyn Send>, SearchError> {
        self.0.lock().unwrap().announced.push((device, port));
        Ok(Box::new(Announcement(self.clone(), (device, port))))
    }

    fn find(&self, device: Id) -> Result<Vec<SocketAddr>, SearchError> {
        let plan = self.0.lock().unwrap();
        let found = plan.announced.iter().find(|(id, _)| *id == device);
        let direct = |port| (!plan.is_strict).then(|| (Ipv4Addr::LOCALHOST, port).into());
        let address = found.and_then(|(_, port)| plan.way.or_else(|| direct(*port)));
        Ok(address.into_iter().collect())
    }

    fn own_networks(&self) -> Vec<OwnNetwork> {
        vec![OwnNetwork {
            name: "Test".to_owned(),
            address: Ipv4Addr::LOCALHOST,
        }]
    }
}

struct App {
    backend: Backend,
    account: Id,
    folder: TempDir,
    /// Der Weg zum Hauptserver.
    wire: Wire,
}

async fn open(folder: &TempDir, cable: &Cable) -> Backend {
    let website = WebFiles::new(|_| {
        Some(WebFile {
            content: b"<html><head></head>Projekte</html>".to_vec(),
            media_type: "text/html".to_owned(),
        })
    });
    let network = Arc::new(cable.clone());
    Backend::open_with(folder.path(), website, network, TIMES, 0)
        .await
        .unwrap()
}

async fn send(backend: &Backend, method: &str, path: &str, body: Json) -> ServerAnswer {
    let request = ServerRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        body: Some(body.to_string()),
    };
    let answer = backend.request(request).await.unwrap();
    assert!(matches!(answer.status, 200..=204), "{answer:?}");
    answer
}

impl App {
    /// `code` richtet den Server vorher ein.
    async fn new(server: &str, cable: &Cable, name: &str, code: Option<&str>) -> Self {
        let server = server.trim_start_matches("http://").parse().unwrap();
        let wire = Wire::to(server).await;
        let folder = TempDir::new().unwrap();
        let backend = open(&folder, cable).await;
        let address = format!("http://{}", wire.address);
        backend.connect(Some(&address)).await.unwrap();
        if let Some(code) = code {
            let body = json!({ "code": code, "name": name, "password": PASSWORD });
            send(&backend, "POST", "api/setup", body).await;
        }
        let body = json!({ "name": name, "password": PASSWORD });
        send(&backend, "POST", "api/session", body).await;
        let Place::SignedIn { id, .. } = backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        Self {
            backend,
            account: id.parse().unwrap(),
            folder,
            wire,
        }
    }

    async fn create_project(&self, project: Id) {
        let action = Action::Set {
            field: Field::new("name"),
            value: Value::Text("Gala".to_owned()),
        };
        let account = Account {
            id: Some(self.account),
            ..Account::default()
        };
        let empty = Snapshot::new(account, [], []);
        let request = WriteRequest::new(&empty, &[(Project::object(project), action)]);
        let answer = self.backend.write(Some(self.account), request).await;
        assert!(answer.unwrap().done);
    }

    /// Beim nächsten Verbinden kommt ein neuer Ausweis sofort.
    async fn restart(self, cable: &Cable) -> Self {
        drop(self.backend);
        Self {
            backend: open(&self.folder, cable).await,
            ..self
        }
    }

    async fn until_pass_names_a_pc(&self) {
        let file = format!("event-planner-{}.db", self.account);
        let store = Store::open(self.folder.path().join(file)).await.unwrap();
        let waiting = async {
            loop {
                if let Some((content, _)) = store.device_pass().await.unwrap()
                    && serde_json::from_str::<Json>(&content).unwrap()["temp_server"].is_object()
                {
                    return;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(PATIENCE, waiting).await.expect("kein Ausweis");
        store.close().await;
    }

    async fn status(&self) -> TempServerState {
        self.backend.temp_server().await.unwrap().state
    }

    async fn until_status(&self, wanted: impl Fn(&TempServerState) -> bool) {
        let waiting = async {
            while !wanted(&self.status().await) {
                sleep(Duration::from_millis(20)).await;
            }
        };
        let result = timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "Zu lange bei {:?}", self.status().await);
    }

    async fn until_hosting(&self) {
        self.until_status(|state| *state == TempServerState::Hosting)
            .await;
    }

    /// Lässt am PC das Gerät von `guest` herein, sobald seine Anfrage da ist.
    async fn accept(&self, guest: &Self) -> Id {
        let asking = async {
            loop {
                let devices = self.backend.temp_server().await.unwrap().devices;
                let mut devices = devices.into_iter();
                if let Some(known) = devices.find(|known| {
                    known.account == guest.account && known.state == JoinState::Requested
                }) {
                    return known.device;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        let device = timeout(PATIENCE, asking).await.expect("keine Anfrage");
        let accept = DeviceDecision::Accept;
        self.backend.decide_device(device, accept).await.unwrap();
        guest
            .until_status(|state| *state == TempServerState::Connected)
            .await;
        device
    }

    async fn offer(&self, name: &str, content: &[u8], password: Option<&str>) -> Link {
        let path = self.folder.path().join(name);
        fs::write(&path, content).unwrap();
        let chosen = self.backend.choose_files(vec![path]).await.unwrap();
        let password = password.map(str::to_owned);
        let sharing = self.backend.share(&chosen.id, password, HOUR);
        sharing.await.unwrap()
    }

    /// Teilt und wartet, bis einer der Server zugestimmt hat.
    async fn share(&self, name: &str, content: &[u8]) -> Link {
        let link = self.offer(name, content, None).await;
        self.until(link, "Zustimmung", |share| {
            matches!(share.state(), Status::Shared { .. })
        })
        .await;
        link
    }

    async fn until(&self, link: Link, what: &str, check: impl Fn(&Share) -> bool) {
        self.until_overview(what, |now| now.shares.get(link).is_some_and(&check))
            .await;
    }

    async fn until_overview(
        &self,
        what: &str,
        check: impl Fn(&ShareOverview) -> bool,
    ) -> ShareOverview {
        let waiting = async {
            let mut seen = 0;
            loop {
                let overview = self.backend.shares(seen).await.unwrap();
                if check(&overview) {
                    return overview;
                }
                seen = overview.version;
            }
        };
        let result = timeout(PATIENCE, waiting).await;
        result.unwrap_or_else(|_| panic!("Zu lange gewartet: {what}"))
    }

    /// Wo Empfänger im lokalen Netz laden, wie es der Code zeigt.
    async fn local_address(&self) -> String {
        let overview = self
            .until_overview("Adresse", |now| address(now).is_some())
            .await;
        address(&overview).unwrap()
    }

    async fn main_server(&self) -> String {
        format!("http://{}", self.wire.address)
    }
}

fn address(overview: &ShareOverview) -> Option<String> {
    match overview.temp_server.as_ref()? {
        TempServerAccess::Here => Some(overview.direct.as_ref()?.addresses[0].server.clone()),
        TempServerAccess::Connected { address } => address.clone(),
    }
}

/// Der PC gehört Kim, das andere Gerät Alex.
struct Team {
    server: Option<TestServer>,
    data: TempDir,
    cable: Cable,
    pc: App,
    alex: App,
}

impl Team {
    async fn new(alex_may_share: bool) -> Self {
        let data = TempDir::new().unwrap();
        let cable = Cable::default();
        let server = TestServer::start(data.path(), None).await;
        let pc = App::new(&server.address, &cable, "Kim", Some(&server.code)).await;
        let body = json!({ "name": "Alex", "password": PASSWORD });
        send(&pc.backend, "POST", "api/accounts", body).await;
        let alex = App::new(&server.address, &cable, "Alex", None).await;
        let body = json!({
            "account": alex.account.to_string(),
            "permission": "share_temporarily",
            "enabled": alex_may_share,
        });
        send(&pc.backend, "PUT", "api/accounts/permission", body).await;

        // Der PC meldet sich beim Hauptserver kurz nach dem ersten Verbinden.
        let choosing = async {
            loop {
                let answer = send(&pc.backend, "GET", "api/temp-server", Json::Null).await;
                let overview: Json = serde_json::from_str(&answer.body.unwrap()).unwrap();
                let devices = overview["devices"].as_array().unwrap();
                if let Some(own) = devices.iter().find(|device| device["name"] == "Kim") {
                    return own["id"].clone();
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        let device = timeout(PATIENCE, choosing).await.unwrap();
        pc.create_project(PROJECT).await;
        let body = json!({ "device": device, "projects": [PROJECT.to_string()] });
        let request = ServerRequest {
            method: "PUT".to_owned(),
            path: "api/temp-server".to_owned(),
            body: Some(body.to_string()),
        };
        // Der Server nimmt es erst an, wenn er das Projekt kennt.
        let saving = async {
            while pc.backend.request(request.clone()).await.unwrap().status == 404 {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(PATIENCE, saving).await.unwrap();
        let pc = pc.restart(&cable).await;
        let alex = alex.restart(&cable).await;
        pc.until_pass_names_a_pc().await;
        alex.until_pass_names_a_pc().await;
        Self {
            server: Some(server),
            data,
            cable,
            pc,
            alex,
        }
    }

    /// Schaltet den Hauptserver aus und verbindet Alex mit dem PC.
    async fn go_offline(&mut self) -> String {
        let address = self.server.take().unwrap().stop().await;
        self.pc.until_hosting().await;
        self.pc.accept(&self.alex).await;
        address
    }
}

/// Ein Handy ohne Konto.
fn phone() -> Client {
    let phone = Client::builder().no_proxy().redirect(Policy::none());
    phone.build().unwrap()
}

async fn get(server: &str, path: &str) -> Response {
    let address = format!("{server}{path}");
    phone().get(address).send().await.unwrap()
}

async fn load(server: &str, link: Link) -> Response {
    get(server, &format!("{}/0", link.path())).await
}

/// Wartet, bis unter dem Link nichts mehr zu holen ist.
async fn until_gone(server: &str, link: Link) {
    let waiting = async {
        let address = format!("{server}{}/0", link.path());
        // Ist sonst nichts geteilt, ist auch der Anschluss zu.
        while let Ok(answer) = phone().get(&address).send().await {
            if answer.status() == StatusCode::NOT_FOUND {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, waiting).await.expect("noch erreichbar");
}

/// Ein Empfänger, der nach dem ersten Stück nicht weiterliest.
struct Loading {
    response: Response,
    loaded: Vec<u8>,
}

impl Loading {
    async fn begin(server: &str, link: Link) -> Self {
        let mut response = load(server, link).await;
        assert_eq!(response.status(), StatusCode::OK);
        let loaded = response.chunk().await.unwrap().unwrap().to_vec();
        Self { response, loaded }
    }

    /// Liest den Rest. `None`, wenn der Download abbricht.
    async fn finish(mut self) -> Option<Vec<u8>> {
        let reading = async {
            while let Some(chunk) = self.response.chunk().await.ok()? {
                self.loaded.extend_from_slice(&chunk);
            }
            Some(self.loaded)
        };
        timeout(PATIENCE, reading).await.expect("hängt")
    }
}

/// Wartet, bis dort niemand mehr Verbindungen annimmt.
async fn until_closed(server: &str) {
    let address = server.trim_start_matches("http://");
    let waiting = async {
        while TcpStream::connect(address).await.is_ok() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, waiting).await.expect("noch offen");
}

/// Ein Inhalt, bei dem vertauschte Teile auffallen.
fn content(length: usize) -> Vec<u8> {
    let numbers = (0..length.div_ceil(8) as u64).flat_map(u64::to_be_bytes);
    numbers.take(length).collect()
}

#[tokio::test]
async fn a_phone_without_an_account_loads_through_the_pc_and_reaches_nothing_else() {
    let mut team = Team::new(true).await;
    team.go_offline().await;
    let film = content(24 * MIB + 5);
    let from_alex = team.alex.share("Film.mov", &film).await;
    let address = team.alex.local_address().await;
    let from_pc = team.pc.share("Plan.txt", b"Von Kim").await;
    assert_eq!(team.pc.local_address().await, address);

    let page = get(&address, &from_alex.path()).await;
    assert_eq!(page.status(), StatusCode::OK);
    let page = page.text().await.unwrap();
    assert!(page.contains("Film.mov") && page.contains("Alex"), "{page}");
    let loaded = load(&address, from_alex).await;
    assert_eq!(loaded.status(), StatusCode::OK);
    assert!(loaded.bytes().await.unwrap() == film, "falscher Inhalt");
    team.alex
        .until(from_alex, "fertig", |share| {
            let first = share.downloads.first().map(|download| download.state);
            first == Some(TransferState::Done(DownloadResult::Finished))
        })
        .await;
    let loaded = load(&address, from_pc).await;
    assert_eq!(loaded.bytes().await.unwrap(), "Von Kim");
    // Der PC zeigt nur Eigenes und nicht, was andere teilen.
    let shown = team.pc.backend.shares(0).await.unwrap().shares;
    assert!(shown.get(from_alex).is_none() && shown.get(from_pc).is_some());

    // Mit dem Link gibt es weder die Website des PCs noch Daten oder andere Dateien.
    for path in [
        "/",
        "/index.html",
        "/api/local",
        "/api/temp-shares",
        "/s",
        "/s/",
        &format!("/s/{}", "0".repeat(32)),
        &format!("{}/1", from_alex.path()),
        &format!("{}/../../api/local", from_alex.path()),
        &format!("{}/api/local", from_alex.path()),
    ] {
        let answer = get(&address, path).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!answer.text().await.unwrap().contains("Projekte"), "{path}");
    }

    let secret = team.alex.offer("Geheim.txt", b"psst", Some("geheim")).await;
    team.alex
        .until(secret, "Zustimmung", |share| share.temp_server.is_some())
        .await;
    assert_eq!(load(&address, secret).await.status(), StatusCode::FORBIDDEN);
    let enter = async |password: &str| {
        let request = phone().post(format!("{address}{}", secret.path()));
        let request = request.header("content-type", "application/x-www-form-urlencoded");
        let request = request.body(format!("password={password}"));
        request.send().await.unwrap()
    };
    assert_eq!(enter("falsch").await.status(), StatusCode::FORBIDDEN);
    let right = enter("geheim").await;
    let cookie = right.headers()[SET_COOKIE].to_str().unwrap().to_owned();
    let cookie = cookie.split(';').next().unwrap();
    let path = format!("{address}{}/0", secret.path());
    let request = phone().get(path).header(COOKIE, cookie);
    let loaded = request.send().await.unwrap();
    assert_eq!(loaded.bytes().await.unwrap(), "psst");

    // Verlängern und Beenden gehen ohne Hauptserver.
    for (app, link) in [(&team.alex, from_alex), (&team.pc, from_pc)] {
        let until = |share: &Share| match share.state() {
            Status::Shared { until } => until,
            other => panic!("{other:?}"),
        };
        let overview = app.backend.shares(0).await.unwrap();
        let before = until(overview.shares.get(link).unwrap());
        app.backend.extend_share(link, HOUR).await.unwrap();
        app.until(link, "verlängert", |share| {
            until(share).as_unix_millis() > before.as_unix_millis() + 3_000_000
        })
        .await;
        app.backend.end_share(link).await.unwrap();
        until_gone(&address, link).await;
    }
    assert_eq!(load(&address, secret).await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn another_app_receives_and_checks_what_a_guest_shares() {
    let mut team = Team::new(true).await;
    team.go_offline().await;
    let film = content(5 * MIB + 7);
    let link = team.alex.share("Film.mov", &film).await;
    let address = team.alex.local_address().await;

    let folder = TempDir::new().unwrap();
    let data = folder.path().join("daten");
    let downloads = folder.path().join("Downloads");
    let app = Backend::open(&data, WebFiles::default()).await.unwrap();
    let request = ReceiveRequest {
        link: format!("{address}{}", link.path()),
        password: None,
        keep_ms: None,
        may_be_unencrypted: false,
    };
    let answer = app.receive(request, &downloads).await.unwrap();
    assert_eq!(answer, ReceiveAnswer::Started);
    let finishing = async {
        let mut seen = 0;
        loop {
            let now = app.received(seen, &downloads).await;
            if now.files[0].state == ReceivedState::Done {
                return;
            }
            seen = now.version;
        }
    };
    timeout(PATIENCE, finishing).await.expect("nicht fertig");
    let loaded = fs::read(downloads.join("Film.mov")).unwrap();
    assert!(loaded == film, "falscher Inhalt");
}

#[tokio::test]
async fn both_codes_work_and_each_survives_the_loss_of_the_other() {
    let mut team = Team::new(true).await;
    team.pc.wire.cut().await;
    team.alex.wire.cut().await;
    team.pc.until_hosting().await;
    team.pc.accept(&team.alex).await;
    let link = team.alex.share("Plan.txt", b"Hallo").await;
    let local = team.alex.local_address().await;
    assert_eq!(load(&local, link).await.bytes().await.unwrap(), "Hallo");

    // Nur Alex bekommt Internet. Der Hauptserver erfährt von demselben Tempshare.
    team.alex.wire.restore().await;
    let has_both = |share: &Share| {
        matches!(share.status, Status::Shared { .. })
            && matches!(share.temp_server, Some(AtTempServer::Shared { .. }))
    };
    team.alex.until(link, "beide Wege", has_both).await;
    let internet = team.alex.main_server().await;
    for address in [&local, &internet] {
        assert_eq!(load(address, link).await.bytes().await.unwrap(), "Hallo");
    }

    team.alex.wire.cut().await;
    team.alex
        .until_overview("getrennt", |now| !now.is_connected)
        .await;
    assert_eq!(load(&local, link).await.bytes().await.unwrap(), "Hallo");

    team.alex.wire.restore().await;
    team.alex
        .until_overview("verbunden", |now| now.is_connected)
        .await;
    drop(team.pc.backend);
    team.alex
        .until_overview("ohne PC", |now| now.temp_server.is_none())
        .await;
    assert_eq!(load(&internet, link).await.bytes().await.unwrap(), "Hallo");
}

#[tokio::test]
async fn after_the_outage_the_main_server_takes_over_every_share() {
    let mut team = Team::new(true).await;
    let address = team.go_offline().await;
    let from_alex = team.alex.share("Alex.txt", b"Von Alex").await;
    let from_pc = team.pc.share("Kim.txt", b"Von Kim").await;
    team.server = Some(TestServer::start(team.data.path(), Some(&address)).await);
    for (app, link, content) in [
        (&team.alex, from_alex, "Von Alex"),
        (&team.pc, from_pc, "Von Kim"),
    ] {
        app.until_status(|state| *state == TempServerState::Unused)
            .await;
        app.until_overview("nur noch der Hauptserver", |now| {
            let share = now.shares.get(link).unwrap();
            now.temp_server.is_none() && matches!(share.status, Status::Shared { .. })
        })
        .await;
        let loaded = load(&address, link).await;
        assert_eq!(loaded.bytes().await.unwrap(), content);
    }
}

#[tokio::test]
async fn a_running_download_survives_the_return_of_the_main_server() {
    let mut team = Team::new(true).await;
    let main_server = team.go_offline().await;
    // Groß genug, dass der Download bei der Rückkehr noch läuft.
    let film = content(64 * MIB);
    let link = team.alex.share("Film.mov", &film).await;
    let address = team.alex.local_address().await;
    let running = Loading::begin(&address, link).await;

    team.server = Some(TestServer::start(team.data.path(), Some(&main_server)).await);
    for app in [&team.pc, &team.alex] {
        app.until_status(|state| *state == TempServerState::Unused)
            .await;
    }
    team.alex
        .until_overview("nur noch der Hauptserver", |now| {
            let share = now.shares.get(link).unwrap();
            now.temp_server.is_none() && matches!(share.status, Status::Shared { .. })
        })
        .await;
    // Wer erst jetzt kommt, lädt über den Hauptserver.
    until_gone(&address, link).await;
    let page = get(&address, &link.path()).await;
    assert_eq!(page.status(), StatusCode::NOT_FOUND);
    let new = load(&main_server, link).await;
    assert_eq!(new.status(), StatusCode::OK);
    drop(new);
    assert!(team.pc.backend.is_loading().await);
    assert!(team.alex.backend.is_loading().await);

    assert!(running.finish().await.unwrap() == film, "falscher Inhalt");
    team.alex
        .until(link, "fertig", |share| {
            let mut downloads = share.downloads.iter();
            downloads
                .any(|download| download.state == TransferState::Done(DownloadResult::Finished))
        })
        .await;
    until_closed(&address).await;
    assert!(!team.pc.backend.is_loading().await);
}

#[tokio::test]
async fn a_download_survives_when_only_the_pc_reaches_the_main_server_and_loses_it_again() {
    let mut team = Team::new(true).await;
    team.pc.wire.cut().await;
    team.alex.wire.cut().await;
    team.pc.until_hosting().await;
    team.pc.accept(&team.alex).await;
    let film = content(64 * MIB);
    let link = team.alex.share("Film.mov", &film).await;
    let address = team.alex.local_address().await;
    let running = Loading::begin(&address, link).await;

    team.pc.wire.restore().await;
    team.pc
        .until_status(|state| *state == TempServerState::Unused)
        .await;
    team.alex
        .until_overview("ohne temporären Server", |now| now.temp_server.is_none())
        .await;
    until_gone(&address, link).await;

    // Springt der PC wieder ein, geht auch der alte Code wieder.
    team.pc.wire.cut().await;
    team.pc.until_hosting().await;
    assert_eq!(team.alex.local_address().await, address);
    let again = async {
        while load(&address, link).await.status() != StatusCode::OK {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, again).await.expect("geht nicht wieder");
    assert!(running.finish().await.unwrap() == film, "falscher Inhalt");
}

#[tokio::test]
async fn kicking_everyone_also_ends_what_is_left_after_the_outage() {
    let mut team = Team::new(true).await;
    let main_server = team.go_offline().await;
    let link = team.alex.share("Film.mov", &content(64 * MIB)).await;
    let address = team.alex.local_address().await;
    let running = Loading::begin(&address, link).await;
    team.server = Some(TestServer::start(team.data.path(), Some(&main_server)).await);
    team.pc
        .until_status(|state| *state == TempServerState::Unused)
        .await;
    until_gone(&address, link).await;
    assert!(team.pc.backend.is_loading().await);

    team.pc.backend.kick_all_devices().await.unwrap();
    until_closed(&address).await;
    assert!(running.finish().await.is_none(), "nicht abgebrochen");
    assert!(!team.pc.backend.is_loading().await);
}

#[tokio::test]
async fn kicking_everyone_ends_all_shares_for_good() {
    let mut team = Team::new(true).await;
    team.go_offline().await;
    // Groß genug, dass der Download beim Rauswerfen noch läuft.
    let film = content(64 * MIB);
    let from_alex = team.alex.share("Film.mov", &film).await;
    let from_pc = team.pc.share("Plan.txt", b"Von Kim").await;
    let address = team.alex.local_address().await;
    let mut running = load(&address, from_alex).await;
    assert!(running.chunk().await.unwrap().is_some());
    assert!(team.pc.backend.is_loading().await);

    team.pc.backend.kick_all_devices().await.unwrap();
    let broken = async { while let Ok(Some(_)) = running.chunk().await {} };
    timeout(PATIENCE, broken).await.unwrap();
    for (app, link) in [(&team.alex, from_alex), (&team.pc, from_pc)] {
        until_gone(&address, link).await;
        app.until(link, "beendet", |share| {
            share.state() == Status::Over(Over::EndedByTempServer)
        })
        .await;
    }
    assert!(!team.pc.backend.is_loading().await);

    // Auch wer wieder hereinkommt, fängt von vorn an.
    team.alex
        .until_status(|state| matches!(state, TempServerState::Refused(_)))
        .await;
    team.alex.backend.ask_temp_server().await.unwrap();
    team.pc.accept(&team.alex).await;
    let new = team.alex.share("Neu.txt", b"Neu").await;
    let address = team.alex.local_address().await;
    assert_eq!(load(&address, new).await.bytes().await.unwrap(), "Neu");
    for link in [from_alex, from_pc] {
        assert_eq!(load(&address, link).await.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn turning_away_one_device_leaves_the_others() {
    let mut team = Team::new(true).await;
    let _server = team.server.take().unwrap().stop().await;
    team.pc.until_hosting().await;
    let device = team.pc.accept(&team.alex).await;
    let from_alex = team.alex.share("Alex.txt", b"Von Alex").await;
    let from_pc = team.pc.share("Kim.txt", b"Von Kim").await;
    let address = team.pc.local_address().await;
    let block = DeviceDecision::Block;
    team.pc.backend.decide_device(device, block).await.unwrap();
    until_gone(&address, from_alex).await;
    let loaded = load(&address, from_pc).await;
    assert_eq!(loaded.bytes().await.unwrap(), "Von Kim");
}

#[tokio::test]
async fn the_pass_decides_who_may_share() {
    let mut team = Team::new(false).await;
    team.go_offline().await;
    let link = team.alex.offer("Plan.txt", b"Hallo", None).await;
    team.alex
        .until(link, "Ablehnung", |share| {
            share.state() == Status::Over(Over::Refused(Refusal::NotAllowed))
        })
        .await;
    // Kim hat als Admin das Recht. Erst damit geht der Zugang auf.
    let own = team.pc.share("Kim.txt", b"Von Kim").await;
    let address = team.pc.local_address().await;
    assert_eq!(load(&address, link).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(load(&address, own).await.status(), StatusCode::OK);
}

#[tokio::test]
#[cfg_attr(
    target_os = "macos",
    ignore = "Dort gibt es auf dem eigenen Rechner nur die Adresse 127.0.0.1"
)]
async fn after_a_change_of_address_the_new_code_leads_to_the_file() {
    let mut team = Team::new(true).await;
    team.cable.0.lock().unwrap().is_strict = true;
    let _server = team.server.take().unwrap().stop().await;
    team.pc.until_hosting().await;
    let port = team.cable.port_of_pc();
    let mut old = Wire::to((Ipv4Addr::LOCALHOST, port).into()).await;
    team.cable.0.lock().unwrap().way = Some(old.address);
    team.pc.accept(&team.alex).await;
    let film = content(64 * MIB);
    let link = team.alex.share("Film.mov", &film).await;
    let before = team.alex.local_address().await;
    assert!(before.starts_with("http://127.0.0.1:"), "{before}");
    let mut running = load(&before, link).await;
    let mut received = running.chunk().await.unwrap().unwrap().to_vec();

    old.cut().await;
    let new = Wire::to((Ipv4Addr::new(127, 0, 0, 3), port).into()).await;
    team.cable.0.lock().unwrap().way = Some(new.address);
    let is_new = |now: &ShareOverview| {
        address(now).is_some_and(|address| address.starts_with("http://127.0.0.3:"))
    };
    let overview = team.alex.until_overview("neue Adresse", is_new).await;
    let loaded = load(&address(&overview).unwrap(), link).await;
    assert!(loaded.bytes().await.unwrap() == film, "falscher Inhalt");
    // Wer schon lädt und den PC noch erreicht, bekommt auch den Rest.
    let rest = async {
        while let Some(part) = running.chunk().await.unwrap() {
            received.extend_from_slice(&part);
        }
    };
    timeout(PATIENCE, rest).await.unwrap();
    assert!(received == film, "falscher Inhalt");
}
