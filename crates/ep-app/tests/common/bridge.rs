//! Nur ein Gerät erreicht den Hauptserver, alle anderen arbeiten über dieses.
//!
//! Der Umweg geht nur verschlüsselt. Welchen Zertifikaten ein Programm vertraut, liest
//! es aus seiner Umgebung. Darum läuft jeder Ablauf hier in einem eigenen Prozess.

use std::{
    cell::RefCell, collections::BTreeSet, fs, io, net::TcpListener as StdListener, path::Path,
    process::Command,
};

use ep_app::media_piece;
use ep_core::{FileContent, FileName, FileNode, LARGEST_BRIDGED_FILE, ObjectRef};
use ep_json::{BridgeState, BrowserWay, CarriedShare, CarriedShares, OfflineState};
use ep_sync::{
    client::splice,
    temp_share::{Link as ShareLink, Online, Share, ShareOverview, Status},
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use reqwest::{
    Client, Response, StatusCode,
    header::{HeaderValue, RANGE},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::aws_lc_rs,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

use super::*;

/// Hier liegt für den eigenen Prozess, was er zum Verschlüsseln braucht.
const FOLDER: &str = "EP_TEST_CERTIFICATES";

/// Führt den Ablauf `name` in einem Prozess aus, der einem frischen Zertifikat traut.
fn run(name: &str) {
    let folder = TempDir::new().unwrap();
    let mut authority = CertificateParams::new([]).unwrap();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority = CertifiedIssuer::self_signed(authority, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new([Ipv4Addr::LOCALHOST.to_string()])
        .unwrap()
        .signed_by(&key, &authority)
        .unwrap();
    let trusted = folder.path().join("ca.pem");
    fs::write(&trusted, authority.pem()).unwrap();
    fs::write(folder.path().join("key"), key.serialize_der()).unwrap();
    fs::write(folder.path().join("certificate"), certificate.der()).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("bridge::{name}"),
            "--ignored",
            "--nocapture",
        ])
        .env(FOLDER, folder.path())
        .env("SSL_CERT_FILE", &trusted)
        .env_remove("SSL_CERT_DIR")
        .status()
        .unwrap();
    assert!(status.success());
}

/// Verschlüsselt vor dem Hauptserver, so wie sonst ein Proxy.
fn encrypted(server: &str) -> String {
    let folder = std::env::var_os(FOLDER).expect("läuft nur über `run`");
    let folder = Path::new(&folder);
    let key = PrivatePkcs8KeyDer::from(fs::read(folder.join("key")).unwrap());
    let certificate = fs::read(folder.join("certificate")).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.into()], PrivateKeyDer::Pkcs8(key))
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let listener = TcpListener::from_std(listener).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = server.trim_start_matches("http://").to_owned();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (acceptor, server) = (acceptor.clone(), server.clone());
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(stream).await
                    && let Ok(other) = TcpStream::connect(server).await
                {
                    splice(stream, other).await;
                }
            });
        }
    });
    // Nicht `localhost`: Unter Windows dauert damit jedes Verbinden zwei Sekunden, weil es
    // zuerst IPv6 versucht. Unter Last reichte das bis an `OPEN_TIMEOUT`.
    format!("https://127.0.0.1:{port}")
}

fn through(name: &str) -> BridgeState {
    BridgeState::Through(name.to_owned())
}

impl App {
    fn uplink(&self) -> &Uplink {
        &self.cable.1
    }

    async fn server_address(&self) -> String {
        let Place::SignedIn { server, .. } = self.backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        server
    }

    async fn bridge(&self) -> BridgeState {
        let Place::SignedIn { temp_server, .. } = self.backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        temp_server.bridge
    }

    async fn until_bridge(&self, wanted: BridgeState) {
        self.until(&format!("{wanted:?}"), async |_| {
            self.bridge().await == wanted
        })
        .await;
    }

    /// Lässt `guest` weiterleiten. Das entscheiden beide Seiten.
    async fn accept_bridge(&self, guest: &Self) {
        guest.until_bridge(BridgeState::Offered).await;
        // Ohne Erlaubnis fragt das Gerät am PC gar nicht erst an.
        assert_eq!(self.device_of(guest).await, None);
        guest.backend.allow_bridge(true).await.unwrap();
        self.until_requested(guest).await;
        guest.until_bridge(BridgeState::Waiting).await;
        self.accept(guest).await;
        guest.until_bridge(BridgeState::Active).await;
    }

    async fn entry_count(&self) -> usize {
        let answer = self.backend.load(self.account).await.unwrap();
        let ids: BTreeSet<_> = answer.entries.iter().collect();
        assert_eq!(ids.len(), answer.entries.len());
        ids.len()
    }
}

fn contains(all: &[u8], part: &str) -> bool {
    all.windows(part.len())
        .any(|bytes| bytes == part.as_bytes())
}

#[test]
fn everything_arrives_over_the_only_device_with_internet() {
    run("only_alex_has_internet");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn only_alex_has_internet() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    pc.until_bridge(BridgeState::Unused).await;
    pc.uplink().connect(false);
    zoe.uplink().connect(false);
    pc.until_status(TempServerState::Hosting).await;
    pc.accept(zoe).await;

    // Ohne Brücke bleibt liegen, was der PC nicht bereitstellt.
    zoe.name_project(FAIR, "Messe von Zoe").await;
    pc.name_project(GALA, "Gala vom PC").await;
    zoe.until_names(&["Gala vom PC", "Messe von Zoe"]).await;
    assert_eq!(alex.names().await, ["Gala"]);
    let before = [pc, zoe].map(|app| app.uplink().opened());

    pc.accept_bridge(alex).await;
    for app in [pc, zoe] {
        app.until_bridge(through("Alex")).await;
        app.until_nothing_waits().await;
    }
    // Alex bekommt beides vom Hauptserver.
    for app in [pc, alex, zoe] {
        app.until_names(&["Gala vom PC", "Messe von Zoe"]).await;
    }
    assert_eq!(before, [pc, zoe].map(|app| app.uplink().opened()));

    // Die Brücke arbeitet weiter über den PC, und er bleibt der temporäre Server.
    alex.name_project(GALA, "Gala von Alex").await;
    pc.until_names(&["Gala von Alex", "Messe von Zoe"]).await;
    tokio::time::sleep(2 * TIMES.back).await;
    assert_eq!(pc.status().await, TempServerState::Hosting);
    assert_eq!(alex.status().await, TempServerState::Connected);
    // Alles außer dem Abgleich wartet auf eine eigene Verbindung.
    let Place::SignedIn { link, .. } = zoe.backend.overview(0).await.place else {
        panic!("nicht angemeldet");
    };
    assert_eq!(link, Link::Offline);

    // Was bei Alex vorbeikam, verrät nichts.
    let sent = alex.uplink().sent();
    assert!(sent.len() > 1024);
    for secret in ["Messe von Zoe", "Gala vom PC", "ep_session", "api/sync"] {
        assert!(!contains(&sent, secret), "{secret}");
    }

    // Alex erlaubt es nicht mehr, und sofort läuft nichts mehr darüber.
    alex.backend.allow_bridge(false).await.unwrap();
    alex.until_bridge(BridgeState::Declined).await;
    for app in [pc, zoe] {
        app.until_bridge(BridgeState::Unused).await;
    }
    zoe.name_project(FAIR, "Messe später").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(zoe.state().await.waiting.len(), 1);

    // Mit eigenem Internet braucht der PC niemanden mehr.
    for app in [pc, zoe] {
        app.uplink().connect(true);
        app.until_nothing_waits().await;
    }
    for app in [pc, alex, zoe] {
        app.until_names(&["Gala von Alex", "Messe später"]).await;
        app.until_status(TempServerState::Unused).await;
        app.until_bridge(BridgeState::Unused).await;
    }
    assert_eq!(pc.entry_count().await, 5);
}

#[test]
fn any_device_with_internet_helps_when_the_pc_is_missing() {
    run("pc_is_missing_and_only_alex_has_internet");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn pc_is_missing_and_only_alex_has_internet() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team {
        pc,
        alex,
        zoe,
        server: _server,
        data: _data,
    } = team;
    // Der PC ist ausgeschaltet.
    drop(pc);
    // Beim Starten kann ein Gerät kurz ohne Hauptserver sein und um Hilfe bitten.
    alex.until_bridge(BridgeState::Unused).await;
    zoe.uplink().connect(false);
    zoe.name_project(FAIR, "Messe von Zoe").await;

    // Ohne Zustimmung geht nichts über Alex.
    alex.until_bridge(BridgeState::Offered).await;
    alex.backend.allow_bridge(false).await.unwrap();
    alex.until_bridge(BridgeState::Declined).await;
    tokio::time::sleep(4 * TIMES.to_temporary).await;
    assert_eq!(zoe.bridge().await, BridgeState::Unused);
    assert_eq!(zoe.state().await.waiting.len(), 1);

    alex.backend.allow_bridge(true).await.unwrap();
    alex.until_bridge(BridgeState::Active).await;
    zoe.until_bridge(through("Alex")).await;
    zoe.until_nothing_waits().await;
    for app in [&alex, &zoe] {
        app.until_names(&["Gala", "Messe von Zoe"]).await;
    }
    // Was bei Alex vorbeikam, verrät nichts.
    let sent = alex.uplink().sent();
    assert!(sent.len() > 1024);
    for secret in ["Messe von Zoe", "ep_session", "api/sync"] {
        assert!(!contains(&sent, secret), "{secret}");
    }

    // Alex verliert das Internet. Was Zoe danach schreibt, bleibt auf dem Gerät.
    alex.uplink().connect(false);
    zoe.until_bridge(BridgeState::Unused).await;
    zoe.name_project(FAIR, "Messe später").await;
    tokio::time::sleep(2 * TIMES.to_temporary).await;
    assert_eq!(zoe.state().await.waiting.len(), 1);
    alex.uplink().connect(true);
    zoe.until_bridge(through("Alex")).await;
    zoe.until_nothing_waits().await;
    alex.until_names(&["Gala", "Messe später"]).await;

    // Mit eigenem Internet braucht Zoe niemanden mehr.
    zoe.uplink().connect(true);
    zoe.until_bridge(BridgeState::Unused).await;
    zoe.name_project(FAIR, "Messe von allein").await;
    zoe.until_nothing_waits().await;
    alex.until_names(&["Gala", "Messe von allein"]).await;
    assert_eq!(alex.entry_count().await, 4);
}

#[test]
fn neighbours_help_even_if_no_pc_was_ever_chosen() {
    run("nobody_is_the_pc_and_alex_has_internet");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn nobody_is_the_pc_and_alex_has_internet() {
    let team = Team::behind(TIMES, encrypted).await;
    team.pc.send("DELETE", "api/temp-server", Json::Null).await;
    // Beim nächsten Verbinden kommt der neue Ausweis.
    let (alex, zoe) = (team.alex.restart().await, team.zoe.restart().await);
    for app in [&alex, &zoe] {
        app.until_online().await;
        app.until_pass(|pass| pass.get("temp_server").is_none())
            .await;
    }
    zoe.uplink().connect(false);
    zoe.name_project(FAIR, "Messe von Zoe").await;
    alex.until_bridge(BridgeState::Offered).await;
    alex.backend.allow_bridge(true).await.unwrap();
    zoe.until_bridge(through("Alex")).await;
    zoe.until_nothing_waits().await;
    alex.until_names(&["Gala", "Messe von Zoe"]).await;
}

#[test]
fn pc_that_comes_back_takes_over_from_a_neighbour() {
    run("pc_returns_while_alex_helps");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn pc_returns_while_alex_helps() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    // Im Netz ist vom PC erst nichts zu sehen, weil er selbst alles erreicht und
    // niemanden weiterreichen möchte.
    pc.until("bereit", async |_| pc.browser_way().await.is_some())
        .await;
    pc.backend.allow_bridge(false).await.unwrap();
    pc.until_bridge(BridgeState::Closed).await;
    zoe.uplink().connect(false);
    alex.until_bridge(BridgeState::Offered).await;
    alex.backend.allow_bridge(true).await.unwrap();
    zoe.until_bridge(through("Alex")).await;

    pc.backend.allow_bridge(true).await.unwrap();
    zoe.until_bridge(BridgeState::ThroughPc("Kim".to_owned()))
        .await;
    zoe.name_project(FAIR, "Messe von Zoe").await;
    zoe.until_nothing_waits().await;
    pc.until_names(&["Gala", "Messe von Zoe"]).await;
    assert_eq!(zoe.bridge().await, BridgeState::ThroughPc("Kim".to_owned()));
}

#[test]
fn next_bridge_finishes_what_the_first_one_started() {
    run("alex_fails_and_zoe_takes_over");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn alex_fails_and_zoe_takes_over() {
    const NEW: usize = 40;
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    pc.uplink().connect(false);
    pc.until_status(TempServerState::Hosting).await;
    // Der PC nimmt das Gerät, das sich zuerst bei ihm meldet. Zoe kommt deshalb erst
    // dazu, wenn er Alex schon gewählt hat.
    pc.accept_bridge(alex).await;
    pc.until_bridge(through("Alex")).await;
    pc.accept_bridge(zoe).await;
    assert_eq!(pc.bridge().await, through("Alex"));

    // Zusammen mehr, als in eine einzelne Nachricht passt.
    let long = "Bühne ".repeat(8_000);
    let id = |number| Id::from_u128(100 + number as u128);
    alex.uplink().fail_after(700_000);
    pc.name_projects((0..NEW).map(|number| (id(number), format!("{number} {long}"))))
        .await;
    pc.until_bridge(through("Zoe")).await;
    assert!(!alex.uplink().is_connected());
    pc.until_nothing_waits().await;
    let is_complete = async |app: &App| {
        app.until("alles da", async |_| app.names().await.len() == NEW + 1)
            .await;
        assert_eq!(app.entry_count().await, NEW + 1);
    };
    is_complete(zoe).await;
    // Alex hat jetzt selbst kein Internet und arbeitet genauso über Zoe.
    alex.until_bridge(through("Zoe")).await;
    is_complete(alex).await;
    is_complete(pc).await;
    alex.name_project(FAIR, "Messe von Alex").await;
    alex.until_nothing_waits().await;
    zoe.until("Messe", async |_| {
        zoe.names().await.contains(&"Messe von Alex".to_owned())
    })
    .await;
}

#[test]
fn changed_bytes_never_reach_the_main_server() {
    run("alex_changes_what_passes");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn alex_changes_what_passes() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    pc.uplink().connect(false);
    pc.until_status(TempServerState::Hosting).await;
    // Die eigene Verbindung von Alex steht schon und bleibt heil.
    alex.uplink().spoil_new_lines(true);
    let before = alex.uplink().opened();
    let long = "Gala mit langem Namen ".repeat(1_000);
    pc.name_project(GALA, &long).await;
    pc.accept_bridge(alex).await;
    let has_tried = async {
        while alex.uplink().opened() < before + 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(PATIENCE, has_tried).await.unwrap();
    assert_eq!(pc.state().await.waiting.len(), 1);
    assert_eq!(zoe.names().await, ["Gala"]);

    alex.uplink().spoil_new_lines(false);
    pc.until_nothing_waits().await;
    zoe.until_names(&[&long]).await;
    assert_eq!(zoe.entry_count().await, 2);
}

#[test]
fn pc_with_internet_carries_everything_for_the_others() {
    run("only_the_pc_has_internet");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn only_the_pc_has_internet() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    pc.until_status(TempServerState::Unused).await;
    let through_pc = BridgeState::ThroughPc("Kim".to_owned());
    for app in [alex, zoe] {
        app.uplink().connect(false);
    }
    for app in [alex, zoe] {
        app.until_bridge(through_pc.clone()).await;
        // Auch die Oberfläche arbeitet wie mit eigenem Internet.
        app.until_online().await;
    }
    pc.until_bridge(BridgeState::Serving(2)).await;
    // Am PC muss niemand etwas entscheiden, und er ist kein temporärer Server.
    assert_eq!(pc.backend.temp_server().await.unwrap().devices, []);
    assert_eq!(pc.status().await, TempServerState::Unused);

    alex.name_project(FAIR, "Messe von Alex").await;
    zoe.name_project(GALA, "Gala von Zoe").await;
    for app in [pc, alex, zoe] {
        app.until_names(&["Gala von Zoe", "Messe von Alex"]).await;
        app.until_nothing_waits().await;
    }

    // Andere Anfragen und kurz geteilte Dateien nehmen denselben Weg.
    let before = pc.uplink().sent().len();
    zoe.send("GET", "api/people", Json::Null).await;
    assert!(pc.uplink().sent().len() > before + 100);
    let before = pc.uplink().opened();
    let folder = TempDir::new().unwrap();
    let file = folder.path().join("plan.txt");
    fs::write(&file, "nur ein Beispiel").unwrap();
    let chosen = zoe.backend.choose_files(vec![file]).await.unwrap();
    let hour = Duration::from_secs(60 * 60);
    zoe.backend.share(&chosen.id, None, hour).await.unwrap();
    let is_shared = async {
        let mut seen = 0;
        loop {
            let now = zoe.backend.shares(seen).await.unwrap();
            if now.is_connected {
                return;
            }
            seen = now.version;
        }
    };
    tokio::time::timeout(PATIENCE, is_shared).await.unwrap();
    assert!(pc.uplink().opened() > before);
    let sent = pc.uplink().sent();
    for secret in ["Messe von Alex", "Gala von Zoe", "ep_session", "api/people"] {
        assert!(!contains(&sent, secret), "{secret}");
    }

    // Wer selbst wieder Internet hat, braucht den PC nicht mehr.
    alex.uplink().connect(true);
    pc.until_bridge(BridgeState::Serving(1)).await;
    alex.until_bridge(BridgeState::Unused).await;

    // Die Person am PC kann es beenden und wieder erlauben.
    pc.backend.allow_bridge(false).await.unwrap();
    pc.until_bridge(BridgeState::Closed).await;
    zoe.until_bridge(BridgeState::Unused).await;
    zoe.name_project(FAIR, "Messe später").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(zoe.state().await.waiting.len(), 1);
    pc.backend.allow_bridge(true).await.unwrap();
    zoe.until_bridge(through_pc).await;
    zoe.until_nothing_waits().await;
    alex.until_names(&["Gala von Zoe", "Messe später"]).await;
}

/// Was ein Browser am PC über `address` bekommt, von `start` bis zur ersten Antwort.
async fn ask_pc(address: &str, start: &str) -> (TcpStream, String) {
    try_ask_pc(address, start).await.unwrap()
}

async fn try_ask_pc(address: &str, start: &str) -> io::Result<(TcpStream, String)> {
    let mut stream = TcpStream::connect(address).await?;
    let request = format!("{start} HTTP/1.1\r\nHost: {address}\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = vec![0; 4096];
    let count = stream.read(&mut answer).await?;
    answer.truncate(count);
    Ok((stream, String::from_utf8(answer).unwrap()))
}

async fn until_cut(line: &mut TcpStream) {
    let mut rest = [0; 16];
    let ended = tokio::time::timeout(PATIENCE, line.read(&mut rest)).await;
    assert!(matches!(ended.unwrap(), Ok(0) | Err(_)));
}

impl App {
    async fn browser_way(&self) -> Option<BrowserWay> {
        self.backend.temp_server().await.unwrap().browser_way
    }

    /// Die Adresse aus der Oberfläche, ohne den Pfad der Proxy-Datei.
    async fn browser_address(&self) -> String {
        // Nicht danach noch einmal fragen: Springt der PC kurz ein, ist der Weg wieder zu.
        let found = RefCell::new(None);
        let has_address = async |_: &Overview| {
            let way = self.browser_way().await;
            let address = way.and_then(|way| way.addresses.into_iter().next());
            let is_found = address.is_some();
            found.replace(address);
            is_found
        };
        self.until("Adresse für Browser", has_address).await;
        let address = found.into_inner().unwrap();
        let address = address.strip_prefix("http://").unwrap();
        address.strip_suffix("/proxy.pac").unwrap().to_owned()
    }
}

#[test]
fn browser_reaches_only_the_main_server_through_the_pc() {
    run("browser_goes_through_the_pc");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn browser_goes_through_the_pc() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, .. } = team;
    pc.until("PC bereit", async |_| pc.browser_way().await.is_some())
        .await;
    // Browser haben keinen Ausweis. Darum ist erst einmal alles zu.
    assert_eq!(pc.browser_way().await, Some(BrowserWay::default()));
    assert_eq!(alex.browser_way().await, None);

    pc.backend.allow_browser_way(true).await.unwrap();
    let address = pc.browser_address().await;
    let server = pc.server_address().await;
    let target = server.strip_prefix("https://").unwrap();

    let (_, file) = ask_pc(&address, "GET /proxy.pac").await;
    assert!(file.contains("application/x-ns-proxy-autoconfig"), "{file}");
    assert!(file.contains(r#"var servers = ["127.0.0.1"];"#), "{file}");
    assert!(file.contains(&format!("PROXY {address}; DIRECT")), "{file}");

    let before = pc.uplink().opened();
    for other in [
        "CONNECT 127.0.0.1:1".to_owned(),
        "CONNECT example.com:443".to_owned(),
        format!("GET http://{target}/"),
        "GET /".to_owned(),
    ] {
        let (_, answer) = ask_pc(&address, &other).await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{other}: {answer}");
    }
    assert_eq!(pc.uplink().opened(), before);

    let proxy = reqwest::Proxy::https(format!("http://{address}")).unwrap();
    let browser = reqwest::Client::builder().proxy(proxy).build().unwrap();
    let body = json!({ "name": "Alex", "password": PASSWORD }).to_string();
    let answer = browser
        .post(format!("{server}/api/session"))
        .header("content-type", "application/json")
        .header("origin", &server)
        .body(body)
        .send()
        .await
        .unwrap();
    assert!(answer.status().is_success(), "{answer:?}");
    assert!(pc.uplink().opened() > before);
    assert!(!contains(&pc.uplink().sent(), PASSWORD));

    // Viele Leitungen eines Geräts sind am PC ein Gerät, und keines nimmt alle Plätze.
    let connect = format!("CONNECT {target}");
    let mut lines = Vec::new();
    loop {
        let (line, answer) = ask_pc(&address, &connect).await;
        if !answer.starts_with("HTTP/1.1 200") {
            assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
            break;
        }
        lines.push(line);
        assert!(lines.len() <= 32);
    }
    assert!(lines.len() >= 30);
    pc.until_bridge(BridgeState::Serving(1)).await;

    // Beenden trennt sofort alle, das Einschalten bleibt aber gemerkt.
    pc.backend.allow_bridge(false).await.unwrap();
    for line in &mut lines {
        until_cut(line).await;
    }
    assert_eq!(pc.browser_way().await, None);
    pc.backend.allow_bridge(true).await.unwrap();
    let pc = pc.restart().await;
    let address = pc.browser_address().await;
    let (mut line, answer) = ask_pc(&address, &connect).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");

    pc.backend.allow_browser_way(false).await.unwrap();
    until_cut(&mut line).await;
    let is_shut = async |_: &Overview| pc.browser_way().await == Some(BrowserWay::default());
    pc.until("ausgeschaltet", is_shut).await;
    // Den festen Anschluss nimmt sich vielleicht gleich ein anderer Test. Der kennt
    // diesen Hauptserver nicht.
    let answer = try_ask_pc(&address, &connect).await;
    assert!(
        !answer.is_ok_and(|(_, answer)| answer.starts_with("HTTP/1.1 200")),
        "Der Weg für Browser ist noch offen"
    );
}

/// Wartet, bis die Proxy-Datei den Anmeldedienst nennt und der Weg offen bleibt. Startet
/// der Hauptserver neu, kennt der PC den Dienst vielleicht schon, bevor er wieder
/// verbunden ist. Dauert das zu lange, springt er kurz ein und macht den Weg zu.
async fn until_file_names(pc: &App, service: &str) -> String {
    let (host, _) = service.rsplit_once(':').unwrap();
    let servers = format!(r#"var servers = ["127.0.0.1","{host}"];"#);
    let waiting = async {
        loop {
            let address = pc.browser_address().await;
            let file = try_ask_pc(&address, "GET /proxy.pac").await;
            if file.is_ok_and(|(_, file)| file.contains(&servers)) {
                pc.until_online().await;
                let line = try_ask_pc(&address, &format!("CONNECT {service}")).await;
                if line.is_ok_and(|(_, answer)| answer.starts_with("HTTP/1.1 200")) {
                    return address;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let result = tokio::time::timeout(PATIENCE, waiting).await;
    result.expect("Der PC lässt den Anmeldedienst nicht zu")
}

#[test]
fn browser_signs_in_at_the_login_service_through_the_pc() {
    run("browser_signs_in_through_the_pc");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn browser_signs_in_through_the_pc() {
    let mut team = Team::behind(TIMES, encrypted).await;
    team.pc.until_online().await;
    team.pc.backend.allow_browser_way(true).await.unwrap();
    let address = team.pc.browser_address().await;
    let server = team.pc.server_address().await;
    let one = start_provider_behind(encrypted).await;
    let two = start_provider_behind(encrypted).await;
    let connect = |service: &str| format!("CONNECT {}", service.trim_start_matches("https://"));
    for service in [&one, &two] {
        let (_, answer) = ask_pc(&address, &connect(service)).await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    }

    // Der Anmeldedienst wechselt, und die App läuft dabei weiter.
    for (number, current, other) in [(1, &one, &two), (2, &two, &one)] {
        let own = team.lose_server().await;
        let (folder, issuer) = (team.data.path(), current.clone());
        let restarted =
            TestServer::start_with_provider_behind(folder, &own, issuer, server.clone()).await;
        team.server = Some(restarted);
        let pc = &team.pc;
        let address = until_file_names(pc, current.trim_start_matches("https://")).await;
        for refused in [other.as_str(), "https://example.com:443"] {
            let (_, answer) = ask_pc(&address, &connect(refused)).await;
            assert!(answer.starts_with("HTTP/1.1 403"), "{refused}: {answer}");
        }

        let before = pc.uplink().opened();
        let start = format!("{server}/api/oidc/login");
        let (visited, _) = browse_through(&format!("http://{address}"), &start).await;
        assert!(visited[1].starts_with(&format!("{current}/auth?")));
        assert_eq!(visited.last(), Some(&format!("{server}/")));
        assert!(pc.uplink().opened() >= before + 2);
        // Mit der ersten Anmeldung bei einem Dienst entsteht dort ein neues Konto.
        let people = pc.send("GET", "api/people", Json::Null).await.body.unwrap();
        assert_eq!(people.matches("robin").count(), number, "{people}");
    }
}

#[test]
fn pc_changes_between_passing_on_and_standing_in() {
    run("pc_loses_internet_and_gets_it_back");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn pc_loses_internet_and_gets_it_back() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    pc.until_status(TempServerState::Unused).await;
    let through_pc = BridgeState::ThroughPc("Kim".to_owned());
    zoe.uplink().connect(false);
    zoe.until_bridge(through_pc.clone()).await;

    // Jetzt springt er ein. Dafür braucht es die Annahme.
    pc.uplink().connect(false);
    pc.until_status(TempServerState::Hosting).await;
    pc.accept(zoe).await;
    zoe.name_project(GALA, "Gala ohne Internet").await;
    pc.until_names(&["Gala ohne Internet"]).await;
    assert_eq!(alex.names().await, ["Gala"]);
    // Alex hat Internet, und jetzt wird das Gerät wirklich gebraucht.
    alex.until_bridge(BridgeState::Offered).await;

    pc.uplink().connect(true);
    pc.until_status(TempServerState::Unused).await;
    zoe.until_bridge(through_pc).await;
    zoe.until_nothing_waits().await;
    alex.until_names(&["Gala ohne Internet"]).await;
    alex.until_bridge(BridgeState::Unused).await;
    for app in [pc, alex, zoe] {
        assert_eq!(app.entry_count().await, 2);
    }
}

const HOUR: Duration = Duration::from_secs(60 * 60);
const MIB: usize = 1024 * 1024;

impl App {
    async fn share(&self, name: &str, content: &[u8]) -> ShareLink {
        let path = self.folder.path().join(name);
        fs::write(&path, content).unwrap();
        let chosen = self.backend.choose_files(vec![path]).await.unwrap();
        let sharing = self.backend.share(&chosen.id, None, HOUR);
        sharing.await.unwrap()
    }

    async fn until_shares(&self, what: &str, check: impl Fn(&ShareOverview) -> bool) {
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
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        result.unwrap_or_else(|_| panic!("Zu lange gewartet: {what}"));
    }

    async fn until_share(&self, link: ShareLink, what: &str, check: impl Fn(&Share) -> bool) {
        let check = |now: &ShareOverview| now.shares.get(link).is_some_and(&check);
        self.until_shares(what, check).await;
    }

    /// Bittet darum, den Tempshare über die Brücke von Alex online anzubieten.
    async fn ask_alex(&self, link: ShareLink) {
        let through_alex = |now: &ShareOverview| now.online_through.as_deref() == Some("Alex");
        self.until_shares("Brücke", through_alex).await;
        self.backend.offer_online(link).await.unwrap();
    }

    async fn until_online_state(&self, link: ShareLink, wanted: Online) {
        self.until_share(link, "Antwort", |share| share.online == Some(wanted))
            .await;
    }

    /// Hat der Hauptserver zugestimmt?
    async fn until_at_main_server(&self, link: ShareLink) {
        self.until_share(link, "Zustimmung", |share| {
            matches!(share.status, Status::Shared { .. })
        })
        .await;
    }

    async fn carried(&self) -> CarriedShares {
        let Place::SignedIn { temp_server, .. } = self.backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        temp_server.carried
    }

    /// Wartet auf eine Anfrage, über die hier noch niemand entschieden hat.
    async fn asked_to_carry(&self) -> CarriedShare {
        let is_open = |share: &CarriedShare| share.allowed.is_none();
        self.until("Anfrage", async |_| {
            self.carried().await.shares.iter().any(is_open)
        })
        .await;
        let mut shares = self.carried().await.shares.into_iter();
        shares.find(is_open).unwrap()
    }

    async fn decide(&self, share: &CarriedShare, allowed: bool) {
        let (device, id) = (share.device.parse().unwrap(), share.id.parse().unwrap());
        let deciding = self.backend.allow_share(device, id, allowed);
        deciding.await.unwrap();
    }
}

/// Lädt von außerhalb, also nur über den Hauptserver.
async fn load_outside(server: &str, link: ShareLink) -> Response {
    let address = format!("{server}{}/0", link.path());
    let client = Client::builder().no_proxy().build().unwrap();
    client.get(address).send().await.unwrap()
}

/// Ein Inhalt, bei dem vertauschte Teile auffallen und jedes Stück lesbar ist.
fn readable(length: usize) -> Vec<u8> {
    let lines = (0..).flat_map(|number: u64| format!("Geheime Zeile {number}\n").into_bytes());
    lines.take(length).collect()
}

#[test]
fn shares_reach_the_internet_over_the_only_device_that_has_it() {
    run("zoe_shares_over_alex");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn zoe_shares_over_alex() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team {
        server,
        data: _data,
        pc,
        alex,
        zoe,
    } = team;
    let body = json!({
        "account": zoe.account.unwrap().to_string(),
        "permission": "share_temporarily",
        "enabled": true,
    });
    // Zoe bekommt das Recht erst, während alles schon über den PC läuft. Springt er danach
    // ein, muss Zoe ihm den neuen Ausweis zeigen, denn mehr weiß er nicht.
    zoe.uplink().connect(false);
    zoe.until_bridge(BridgeState::ThroughPc("Kim".to_owned()))
        .await;
    pc.send("PUT", "api/accounts/permission", body).await;
    zoe.until_pass(|pass| {
        pass["permissions"]
            .to_string()
            .contains("share_temporarily")
    })
    .await;
    let (pc, alex, zoe) = (&pc, &alex, &zoe);
    let main_server = server.unwrap();
    let server = main_server.address.clone();
    for app in [pc, zoe] {
        app.uplink().connect(false);
    }
    pc.until_status(TempServerState::Hosting).await;
    pc.accept(zoe).await;
    pc.accept_bridge(alex).await;
    for app in [pc, zoe] {
        app.until_nothing_waits().await;
    }

    let film = readable(3 * MIB + 7);
    let link = zoe.share("Geheimer Film.mov", &film).await;
    // Ungefragt erfährt Alex nichts davon, und der Hauptserver auch nicht.
    zoe.until_shares("Brücke", |now| now.online_through.is_some())
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(alex.carried().await, CarriedShares::default());
    assert_eq!(
        load_outside(&server, link).await.status(),
        StatusCode::NOT_FOUND
    );

    zoe.ask_alex(link).await;
    let asked = alex.asked_to_carry().await;
    assert_eq!((asked.name.as_str(), asked.files), ("Zoe", 1));
    assert_eq!(asked.size, film.len() as u64);
    // Bis zum Ja geht keine Verbindung dafür auf.
    let opened = alex.uplink().opened();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(alex.uplink().opened(), opened);
    alex.decide(&asked, false).await;
    zoe.until_online_state(link, Online::Declined).await;
    assert_eq!(
        load_outside(&server, link).await.status(),
        StatusCode::NOT_FOUND
    );

    // Zoe fragt noch einmal, und Alex sagt ja.
    zoe.ask_alex(link).await;
    let asked = alex.asked_to_carry().await;
    alex.decide(&asked, true).await;
    zoe.until_at_main_server(link).await;
    let loaded = load_outside(&server, link).await;
    assert_eq!(loaded.status(), StatusCode::OK);
    assert!(loaded.bytes().await.unwrap() == film);

    // Alex sieht, wie viel es war, aber nicht, was.
    alex.until("Datenmenge", async |_| {
        alex.carried().await.bytes > film.len() as u64
    })
    .await;
    let sent = alex.uplink().sent();
    assert!(sent.len() > film.len());
    let secret_path = link.path();
    let secrets = [
        "Geheime Zeile",
        "Geheimer Film",
        "ep_session",
        "temp-shares",
        &secret_path,
    ];
    for secret in secrets {
        assert!(!contains(&sent, secret), "{secret}");
    }

    // Auch der PC selbst kann das, und Alex entscheidet wieder neu.
    let own = pc.share("Plan.pdf", b"Plan vom PC").await;
    pc.ask_alex(own).await;
    let asked_by_pc = alex.asked_to_carry().await;
    assert_eq!(asked_by_pc.name, "Kim");
    alex.decide(&asked_by_pc, true).await;
    pc.until_at_main_server(own).await;
    let loaded = load_outside(&server, own).await;
    assert_eq!(loaded.bytes().await.unwrap(), "Plan vom PC");

    // Ein zweiter Tempshare von Zoe braucht ein eigenes Ja.
    let second = zoe.share("Noch einer.txt", b"noch einer").await;
    zoe.ask_alex(second).await;
    let asked_again = alex.asked_to_carry().await;
    assert_eq!(
        load_outside(&server, second).await.status(),
        StatusCode::NOT_FOUND
    );
    alex.decide(&asked_again, true).await;
    zoe.until_at_main_server(second).await;

    // Alex nimmt nur das erste zurück. Das andere geht weiter.
    alex.decide(&asked, false).await;
    zoe.until_online_state(link, Online::Declined).await;
    let is_back = async {
        loop {
            let loaded = load_outside(&server, second).await;
            if loaded.status() == StatusCode::OK
                && loaded.bytes().await.is_ok_and(|text| text == "noch einer")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(PATIENCE, is_back).await.unwrap();
    let before = alex.carried().await.bytes;
    let tries_first = async {
        let answer = load_outside(&server, link).await;
        !answer.status().is_success() || answer.bytes().await.is_err()
    };
    let result = tokio::time::timeout(Duration::from_secs(3), tries_first).await;
    assert!(result.unwrap_or(true));
    assert!(alex.carried().await.bytes < before + film.len() as u64 / 2);

    // Mit eigenem Internet braucht Zoe die Brücke nicht mehr.
    zoe.uplink().connect(true);
    zoe.until_shares("direkt", |now| now.is_connected && !now.is_detour)
        .await;
    let loaded = load_outside(&server, link).await;
    assert!(loaded.bytes().await.unwrap() == film);
}

/// So viel Verzug fällt beim Arbeiten nicht auf. Einmal kann auch nur der Rechner
/// beschäftigt sein. Hielte eine Datei die Änderungen auf, beträfe es die meisten.
fn assert_mostly_quick(mut delays: Vec<Duration>) {
    delays.sort_unstable();
    assert!(
        delays[delays.len() / 2] < Duration::from_secs(5),
        "{delays:?}"
    );
}

#[test]
fn changes_arrive_quickly_while_a_large_file_is_on_its_way() {
    run("zoe_works_on_during_a_download");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn zoe_works_on_during_a_download() {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    let server = team.server.as_ref().unwrap().address.clone();
    for app in [pc, zoe] {
        app.uplink().connect(false);
    }
    pc.until_status(TempServerState::Hosting).await;
    pc.accept(zoe).await;
    pc.accept_bridge(alex).await;
    zoe.until_bridge(through("Alex")).await;
    // Kim gehört der PC. Als Admin darf Kim teilen.
    let film = readable(16 * MIB);
    let link = pc.share("Film.mov", &film).await;
    pc.ask_alex(link).await;
    let asked = alex.asked_to_carry().await;
    alex.decide(&asked, true).await;
    pc.until_at_main_server(link).await;

    alex.uplink().limit(1024 * 1024);
    let loading = tokio::spawn(async move {
        let loaded = load_outside(&server, link).await;
        loaded.bytes().await.unwrap()
    });
    pc.until_share(link, "Download", |share| {
        share.downloads.iter().any(|one| one.position > 0)
    })
    .await;
    let mut delays = Vec::new();
    for round in 0..5 {
        let name = format!("Messe {round}");
        let start = std::time::Instant::now();
        zoe.name_project(FAIR, &name).await;
        zoe.until_nothing_waits().await;
        alex.until_names(&["Gala", &name]).await;
        delays.push(start.elapsed());
    }
    assert_mostly_quick(delays);
    assert!(!loading.is_finished());
    assert!(loading.await.unwrap() == film);
}

impl App {
    async fn file_limit(&self) -> Option<u64> {
        self.backend.temp_server().await.unwrap().file_limit
    }

    async fn until_file_limit(&self, wanted: Option<u64>) {
        self.until(&format!("Grenze {wanted:?}"), async |_| {
            self.file_limit().await == wanted
        })
        .await;
    }

    /// Bringt eine Datei so wie die Oberfläche zum Hauptserver.
    pub(super) async fn upload(&self, bytes: &[u8]) -> Result<FileContent, AppError> {
        let (hash, size) = (blake3::hash(bytes), bytes.len());
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: "api/files/upload".to_owned(),
            body: Some(json!({ "hash": hash.to_string(), "size": size }).to_string()),
        };
        assert_eq!(self.backend.request(request).await?.status, 200);
        for (number, part) in bytes.chunks(MIB).enumerate() {
            let (offset, checksum) = (number * MIB, blake3::hash(part));
            let path = format!(
                "api/files/upload?hash={hash}&size={size}&offset={offset}&checksum={checksum}"
            );
            let answer = self.backend.send_bytes(&path, part.to_vec()).await?;
            assert_eq!(answer.status, 200, "{answer:?}");
        }
        Ok(FileContent {
            hash: *hash.as_bytes(),
            size: size as u64,
        })
    }

    /// Trägt eine Datei ein, die schon beim Hauptserver ist.
    pub(super) async fn enter_file(&self, id: u128, name: &str, content: FileContent) -> ObjectRef {
        let file = FileNode::object(GALA, Id::from_u128(id));
        let create = FileNode::create_file(&FileName::new(name).unwrap(), None, content);
        let actions: Vec<_> = create.into_iter().map(|action| (file, action)).collect();
        loop {
            let request = WriteRequest::new(&self.state().await, &actions);
            let answer = self.backend.write(self.account, request).await.unwrap();
            if answer.done {
                break;
            }
        }
        self.until_nothing_waits().await;
        file
    }
}

/// Zoe darf auch mit Dateien arbeiten. Nur Alex hat Internet und leitet weiter.
async fn team_with_files() -> Team {
    let team = Team::behind(TIMES, encrypted).await;
    let Team { pc, alex, zoe, .. } = &team;
    for permission in ["read_files", "write_files", "download_files"] {
        let body = json!({
            "account": zoe.account.unwrap().to_string(),
            "permission": permission,
            "enabled": true,
        });
        pc.send("PUT", "api/accounts/permission", body).await;
    }
    for app in [pc, zoe] {
        assert_eq!(app.file_limit().await, None);
        app.uplink().connect(false);
    }
    pc.until_status(TempServerState::Hosting).await;
    pc.accept(zoe).await;
    pc.accept_bridge(alex).await;
    for app in [pc, zoe] {
        app.until_file_limit(Some(LARGEST_BRIDGED_FILE)).await;
    }
    team
}

#[test]
fn small_files_go_over_the_bridge_and_large_ones_wait() {
    run("zoe_sends_files_over_alex");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn zoe_sends_files_over_alex() {
    let team = team_with_files().await;
    let Team { pc, alex, zoe, .. } = &team;
    let own_lines = [pc, zoe].map(|app| app.uplink().opened());

    let plan = readable(2 * MIB + 7);
    let content = zoe.upload(&plan).await.unwrap();
    let small = zoe.enter_file(20, "Geheimer Plan.pdf", content).await;
    // Vom Hauptserver zurück kommt sie genauso, zum Gerät und zum PC selbst.
    for app in [pc, zoe] {
        app.until_nothing_waits().await;
        assert!(app.backend.file_content(small, None).await.unwrap() == plan);
    }
    let folder = TempDir::new().unwrap();
    let saving = zoe
        .backend
        .save_file(small, None, folder.path(), "Plan.pdf");
    let saved = folder.path().join(saving.await.unwrap());
    assert!(fs::read(saved).unwrap() == plan);
    assert_eq!(own_lines, [pc, zoe].map(|app| app.uplink().opened()));

    // Alex erfährt, wie viel es war, aber nicht, was.
    let is_counted = async |_: &Overview| alex.carried().await.bytes > 4 * plan.len() as u64;
    alex.until("Datenmenge", is_counted).await;
    let sent = alex.uplink().sent();
    assert!(sent.len() > plan.len());
    for secret in ["Geheime Zeile", "Geheimer Plan", "ep_session", "api/files"] {
        assert!(!contains(&sent, secret), "{secret}");
    }
    // Alles andere nimmt den Weg nicht. Die eigene Verbindung ohne Umweg gelingt im Test
    // trotzdem, denn getrennt ist nur der Anschluss des Abgleichs.
    // Der Abgleich kann gerade selbst etwas schicken. Ginge die Anfrage den Umweg, bliebe
    // die Menge aber bei keinem Versuch gleich.
    let mut stays_away = false;
    for _ in 0..10 {
        let before = alex.carried().await.bytes;
        zoe.send("GET", "api/people", Json::Null).await;
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        stays_away = alex.carried().await.bytes == before;
        if stays_away {
            break;
        }
    }
    assert!(stays_away);

    // Eine große geht in keine Richtung darüber.
    let film = readable(usize::try_from(LARGEST_BRIDGED_FILE).unwrap() + 1);
    let before = alex.uplink().sent().len();
    for app in [pc, zoe] {
        let refused = app.upload(&film).await;
        assert!(matches!(refused, Err(AppError::WaitsForInternet)));
    }
    assert!(alex.uplink().sent().len() < before + MIB);

    // Mit eigenem Internet kommt sie an.
    pc.uplink().connect(true);
    pc.until_online().await;
    assert_eq!(pc.file_limit().await, None);
    let before = alex.uplink().sent().len();
    let content = pc.upload(&film).await.unwrap();
    let large = pc.enter_file(21, "Film.mov", content).await;
    assert!(pc.backend.file_content(large, None).await.unwrap() == film);
    assert!(alex.uplink().sent().len() < before + MIB);
}

/// Fragt wie der Player nach dem Anfang einer Datei.
async fn play(app: &App, file: ObjectRef) -> (StatusCode, Vec<u8>) {
    let ObjectRef { project, object } = file;
    let address = format!("api/files/content?project={project}&entry={object}&show=true");
    let range = [(RANGE, HeaderValue::from_static("bytes=0-99"))];
    let headers = range.into_iter().collect();
    let answer = media_piece(Some(&app.backend), &address, &headers).await;
    (answer.status(), answer.into_body())
}

#[test]
fn large_file_is_not_downloaded_over_the_bridge() {
    run("zoe_wants_a_film");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn zoe_wants_a_film() {
    let team = team_with_files().await;
    let Team { pc, alex, zoe, .. } = &team;
    // Der Film ist schon beim Hauptserver.
    zoe.uplink().connect(true);
    zoe.until_online().await;
    assert_eq!(zoe.file_limit().await, None);
    // Abspielen lässt der Hauptserver nur, was so beginnt wie ein Video.
    let video = |size| [b"\x1a\x45\xdf\xa3", readable(size).as_slice()].concat();
    let film = video(usize::try_from(LARGEST_BRIDGED_FILE).unwrap() + 1);
    let content = zoe.upload(&film).await.unwrap();
    let file = zoe.enter_file(20, "Film.webm", content).await;
    let trailer = video(MIB);
    let content = zoe.upload(&trailer).await.unwrap();
    let trailer_file = zoe.enter_file(21, "Trailer.webm", content).await;
    let beginning = (StatusCode::PARTIAL_CONTENT, film[..100].to_vec());
    assert_eq!(play(zoe, file).await, beginning);
    zoe.uplink().connect(false);
    zoe.until_file_limit(Some(LARGEST_BRIDGED_FILE)).await;

    // Von selbst lädt die App hier nichts, auch keine kleine Datei.
    pc.backend.keep_offline(trailer_file, true).await.unwrap();
    for app in [pc, zoe] {
        let refused = app.backend.file_content(file, None).await;
        assert!(matches!(refused, Err(AppError::WaitsForInternet)));
        // Auch nicht Stück für Stück beim Abspielen.
        let refused = (StatusCode::BAD_GATEWAY, Vec::new());
        assert_eq!(play(app, file).await, refused);
    }
    let beginning = (StatusCode::PARTIAL_CONTENT, trailer[..100].to_vec());
    assert_eq!(play(zoe, trailer_file).await, beginning);
    // Ohne die Erlaubnis geht auch keine kleine mehr.
    let small = b"klein".as_slice();
    zoe.upload(small).await.unwrap();
    alex.backend.allow_bridge(false).await.unwrap();
    for app in [pc, zoe] {
        app.until_file_limit(None).await;
    }
    let opened = alex.uplink().opened();
    zoe.upload(small).await.unwrap();
    assert_eq!(alex.uplink().opened(), opened);
    // Der PC ist hier selbst der temporäre Server und schaut immer wieder kurz in seinem
    // eigenen Bestand nach. So lange heißt es „lädt“, auch wenn nichts ankommt.
    let has_tried = async {
        let mut seen = 0;
        loop {
            let kept = pc.backend.offline_files(seen).await.unwrap();
            let mut files = kept.files.iter();
            if !files.any(|file| matches!(file.state, OfflineState::Loading(_))) {
                return kept.files;
            }
            seen = kept.version;
        }
    };
    let kept = tokio::time::timeout(PATIENCE, has_tried).await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].has_copy, &kept[0].state),
        (false, &OfflineState::Waiting)
    );
    zoe.uplink().connect(true);
    zoe.until_online().await;
    assert!(zoe.backend.file_content(file, None).await.unwrap() == film);
}

#[test]
fn changes_arrive_quickly_while_small_files_are_on_their_way() {
    run("zoe_works_on_while_files_pass");
}

#[tokio::test]
#[ignore = "läuft in einem eigenen Prozess"]
async fn zoe_works_on_while_files_pass() {
    let team = team_with_files().await;
    let Team { pc, alex, zoe, .. } = &team;
    let photo = readable(usize::try_from(LARGEST_BRIDGED_FILE).unwrap());
    alex.uplink().limit(1024 * 1024);
    let work = async |direction: &str| {
        let mut delays = Vec::new();
        for round in 0..3 {
            let name = format!("Messe {direction} {round}");
            let start = std::time::Instant::now();
            zoe.name_project(FAIR, &name).await;
            zoe.until_nothing_waits().await;
            alex.until_names(&["Gala", &name]).await;
            delays.push(start.elapsed());
        }
        assert_mostly_quick(delays);
    };
    let bytes = async || alex.carried().await.bytes;

    // Beide Richtungen sind für den Anschluss von Alex gleich langsam.
    let mut uploading = std::pin::pin!(pc.upload(&photo));
    tokio::select! {
        _ = &mut uploading => panic!("schneller als der Anschluss"),
        () = async {
            alex.until("Datei unterwegs", async |_| bytes().await > MIB as u64).await;
            work("hin").await;
        } => {}
    }
    let content = uploading.await.unwrap();
    let file = pc.enter_file(20, "Foto.jpg", content).await;
    let before = bytes().await;
    let mut loading = std::pin::pin!(pc.backend.file_content(file, None));
    tokio::select! {
        _ = &mut loading => panic!("schneller als der Anschluss"),
        () = async {
            let has_begun = async |_: &Overview| bytes().await > before + MIB as u64;
            alex.until("Datei unterwegs", has_begun).await;
            work("her").await;
        } => {}
    }
    assert!(loading.await.unwrap() == photo);
}
