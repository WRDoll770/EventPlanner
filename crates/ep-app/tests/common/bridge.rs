//! Nur ein Gerät erreicht den Hauptserver, alle anderen arbeiten über dieses.
//!
//! Der Umweg geht nur verschlüsselt. Welchen Zertifikaten ein Programm vertraut, liest
//! es aus seiner Umgebung. Darum läuft jeder Ablauf hier in einem eigenen Prozess.

use std::{
    collections::BTreeSet, fs, net::TcpListener as StdListener, path::Path, process::Command,
};

use ep_json::BridgeState;
use ep_sync::client::splice;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use tokio::net::{TcpListener, TcpStream};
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
    let certificate = CertificateParams::new(["localhost".to_owned()])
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
    format!("https://localhost:{port}")
}

fn through(name: &str) -> BridgeState {
    BridgeState::Through(name.to_owned())
}

impl App {
    fn uplink(&self) -> &Uplink {
        &self.cable.1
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
    assert_eq!(pc.bridge().await, BridgeState::Unused);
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
    // Zusammen mehr, als in eine einzelne Nachricht passt.
    let long = "Bühne ".repeat(8_000);
    let id = |number| Id::from_u128(100 + number as u128);
    for number in 0..NEW {
        pc.name_project(id(number), &format!("{number} {long}"))
            .await;
    }
    alex.uplink().fail_after(700_000);
    pc.accept_bridge(alex).await;
    pc.accept_bridge(zoe).await;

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
