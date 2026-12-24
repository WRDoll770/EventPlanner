//! Empfängt Tempshares in der App, von einem echten Hauptserver und direkt von einer
//! anderen App.

mod common;

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use common::TestServer;
use ep_app::{Backend, LocalNetwork, Mdns, WebFiles};
use ep_json::{
    ReceiveAnswer, ReceiveRequest, Received, ReceivedAction, ReceivedFile, ReceivedState,
    ServerRequest,
};
use ep_sync::temp_share::{Link, Status};
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};

const PASSWORD: &str = "nur für Tests erfunden";
/// Lang genug, dass er nicht zufällig in verschlüsselten Bytes steht. Bei drei Zeichen
/// kam das vor.
const SENDER: &str = "Kim-Beispielname";
const HOUR: Duration = Duration::from_secs(60 * 60);
const MIB: usize = 1024 * 1024;
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(60);

/// Eine Leitung, die mitliest und jede Verbindung nach einer Menge Bytes kappt.
struct Wire {
    address: SocketAddr,
    overheard: Arc<Mutex<Vec<u8>>>,
    running: JoinHandle<()>,
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.running.abort();
    }
}

impl Wire {
    async fn start(listen: &str, target: &str, limit: usize) -> Self {
        let target: SocketAddr = target.trim_start_matches("http://").parse().unwrap();
        let listener = TcpListener::bind(listen).await.unwrap();
        let address = listener.local_addr().unwrap();
        let overheard = Arc::<Mutex<Vec<u8>>>::default();
        let heard = Arc::clone(&overheard);
        let running = tokio::spawn(async move {
            loop {
                let (near, _) = listener.accept().await.unwrap();
                let heard = Arc::clone(&heard);
                tokio::spawn(async move {
                    let far = TcpStream::connect(target).await.unwrap();
                    let (mut near_read, mut near_write) = near.into_split();
                    let (mut far_read, mut far_write) = far.into_split();
                    tokio::select! {
                        () = pass(&mut near_read, &mut far_write, usize::MAX, &heard) => {}
                        () = pass(&mut far_read, &mut near_write, limit, &heard) => {}
                    }
                });
            }
        });
        Self {
            address,
            overheard,
            running,
        }
    }

    fn heard(&self, text: &[u8]) -> bool {
        let overheard = self.overheard.lock().unwrap();
        overheard.windows(text.len()).any(|part| part == text)
    }
}

async fn pass(
    from: &mut (impl AsyncReadExt + Unpin),
    to: &mut (impl AsyncWriteExt + Unpin),
    mut left: usize,
    heard: &Mutex<Vec<u8>>,
) {
    let mut buffer = vec![0; 64 * 1024];
    while left > 0 {
        let room = left.min(buffer.len());
        let Ok(length @ 1..) = from.read(&mut buffer[..room]).await else {
            return;
        };
        heard.lock().unwrap().extend_from_slice(&buffer[..length]);
        if to.write_all(&buffer[..length]).await.is_err() {
            return;
        }
        left -= length;
    }
}

/// Eine App, in der der Admin Kim angemeldet ist und etwas teilt.
struct SendingApp {
    backend: Backend,
    folder: TempDir,
}

impl SendingApp {
    async fn start(server: &TestServer) -> Self {
        let folder = TempDir::new().unwrap();
        let backend = Backend::open(&folder.path().join("daten"), WebFiles::default())
            .await
            .unwrap();
        backend.connect(Some(&server.address)).await.unwrap();
        let app = Self { backend, folder };
        let body = json!({ "code": server.code, "name": SENDER, "password": PASSWORD });
        app.send("POST", "api/setup", body).await;
        let body = json!({ "name": SENDER, "password": PASSWORD });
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

    async fn share(&self, files: &[(&str, &[u8])], password: Option<&str>) -> Link {
        self.share_for(files, password, HOUR).await
    }

    async fn share_for(
        &self,
        files: &[(&str, &[u8])],
        password: Option<&str>,
        duration: Duration,
    ) -> Link {
        let paths = files.iter().map(|(name, content)| {
            let path = self.folder.path().join(name);
            fs::write(&path, content).unwrap();
            path
        });
        let chosen = self.backend.choose_files(paths.collect()).await.unwrap();
        let password = password.map(str::to_owned);
        let sharing = self.backend.share(&chosen.id, password, duration);
        let link = sharing.await.unwrap();
        self.until(|now| {
            let share = now.shares.get(link).unwrap();
            matches!(share.status, Status::Shared { .. }).then_some(())
        })
        .await;
        link
    }

    async fn until<T>(&self, find: impl Fn(&ep_sync::temp_share::ShareOverview) -> Option<T>) -> T {
        let waiting = async {
            let mut seen = 0;
            loop {
                let now = self.backend.shares(seen).await.unwrap();
                if let Some(found) = find(&now) {
                    return found;
                }
                seen = now.version;
            }
        };
        timeout(PATIENCE, waiting).await.expect("zu lange gewartet")
    }

    /// Der Anschluss, den die App im lokalen Netz selbst öffnet.
    async fn direct_port(&self) -> u16 {
        let server = self
            .until(|now| Some(now.direct.as_ref()?.addresses.first()?.server.clone()))
            .await;
        server.rsplit_once(':').unwrap().1.parse().unwrap()
    }
}

/// Eine App ohne Server und ohne Konto.
struct ReceivingApp {
    backend: Option<Backend>,
    folder: TempDir,
}

impl ReceivingApp {
    async fn start() -> Self {
        let mut app = Self {
            backend: None,
            folder: TempDir::new().unwrap(),
        };
        app.open().await;
        app
    }

    async fn open(&mut self) {
        let data = self.folder.path().join("daten");
        let backend = Backend::open(&data, WebFiles::default()).await.unwrap();
        self.backend = Some(backend);
    }

    fn close(&mut self) {
        self.backend = None;
    }

    fn backend(&self) -> &Backend {
        self.backend.as_ref().unwrap()
    }

    fn downloads(&self) -> PathBuf {
        self.folder.path().join("Downloads")
    }

    fn list(&self) -> PathBuf {
        self.folder.path().join("daten/empfangen.json")
    }

    /// Tut bei geschlossener App so, als wäre es für alle fertigen Dateien Zeit zum
    /// Löschen. Eine kurze echte Frist liefe auf einem langsamen Rechner zu früh ab.
    fn let_time_run_out(&self) {
        let mut saved: Json = serde_json::from_slice(&fs::read(self.list()).unwrap()).unwrap();
        for file in saved["files"].as_array_mut().unwrap() {
            let delete_at = &mut file["phase"]["Done"]["delete_at"];
            assert!(delete_at.is_u64());
            *delete_at = 1.into();
        }
        fs::write(self.list(), saved.to_string()).unwrap();
    }

    async fn ask(&self, link: &str, password: Option<&str>) -> Result<ReceiveAnswer, String> {
        self.receive(link, password, None).await
    }

    async fn receive(
        &self,
        link: &str,
        password: Option<&str>,
        keep: Option<Duration>,
    ) -> Result<ReceiveAnswer, String> {
        let request = ReceiveRequest {
            link: link.to_owned(),
            password: password.map(str::to_owned),
            keep_ms: keep.map(|keep| keep.as_millis() as u64),
            may_be_unencrypted: false,
        };
        let downloads = self.downloads();
        let receiving = self.backend().receive(request, &downloads);
        receiving.await.map_err(|error| error.to_string())
    }

    async fn now(&self) -> Received {
        self.backend().received(0, &self.downloads()).await
    }

    /// Wartet wie die Oberfläche auf Neues, bis `find` etwas liefert.
    async fn until<T>(&self, what: &str, find: impl Fn(&[ReceivedFile]) -> Option<T>) -> T {
        let waiting = async {
            let mut seen = 0;
            loop {
                let now = self.backend().received(seen, &self.downloads()).await;
                if let Some(found) = find(&now.files) {
                    return found;
                }
                seen = now.version;
            }
        };
        let result = timeout(PATIENCE, waiting).await;
        if let Ok(found) = result {
            return found;
        }
        panic!("Zu lange gewartet: {what}: {:?}", self.now().await);
    }

    async fn until_done(&self) -> ReceivedFile {
        self.until("Ende", |files| {
            let first = files.first()?;
            (first.state == ReceivedState::Done).then(|| first.clone())
        })
        .await
    }

    async fn act(&self, id: &str, action: ReceivedAction) {
        self.backend().act_on_received(id, action).await.unwrap();
    }

    /// Alles im Ordner für Downloads, sortiert.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.downloads()).unwrap();
        let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
        let mut names: Vec<_> = entries
            .map(|entry| name(entry).into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// Ein Inhalt, bei dem vertauschte Teile auffallen.
fn content(length: usize) -> Vec<u8> {
    let numbers = (0..length.div_ceil(8) as u64).flat_map(u64::to_be_bytes);
    numbers.take(length).collect()
}

async fn start() -> (TempDir, TestServer, SendingApp) {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = SendingApp::start(&server).await;
    (folder, server, app)
}

fn hash(path: &Path) -> blake3::Hash {
    blake3::hash(&fs::read(path).unwrap())
}

#[tokio::test]
async fn many_interruptions_still_give_the_original() {
    let (_folder, server, sender) = start().await;
    let original = content(48 * MIB + 5);
    let link = sender.share(&[("Film.mov", &original)], None).await;
    // Jede Verbindung reißt nach 11 MiB.
    let wire = Wire::start("127.0.0.1:0", &server.address, 11 * MIB).await;
    let app = ReceivingApp::start().await;
    let address = format!("http://{}{}", wire.address, link.path());
    assert_eq!(app.ask(&address, None).await, Ok(ReceiveAnswer::Started));

    let target = app.downloads().join("Film.mov");
    let mut interruptions = 0;
    let mut seen = 0;
    let loading = async {
        loop {
            // Vor dem Stand nachsehen. Stünde die Datei danach da, könnte sie gerade
            // fertig geworden sein.
            let has_name = target.exists();
            let now = app.backend().received(seen, &app.downloads()).await;
            seen = now.version;
            let file = &now.files[0];
            match &file.state {
                ReceivedState::Done => return,
                ReceivedState::Interrupted(_) => interruptions += 1,
                _ => {}
            }
            assert!(
                !has_name || file.state == ReceivedState::Checking,
                "{file:?}"
            );
        }
    };
    timeout(PATIENCE, loading).await.unwrap();
    assert!(interruptions >= 4, "{interruptions}");
    assert_eq!(hash(&target), blake3::hash(&original));
    assert_eq!(app.names(), ["Film.mov"]);
}

#[tokio::test]
async fn loading_goes_on_after_a_restart_and_repairs_damage() {
    let (_folder, server, sender) = start().await;
    let original = content(20 * MIB);
    let link = sender.share(&[("Film.mov", &original)], None).await;
    let wire = Wire::start("127.0.0.1:0", &server.address, 9 * MIB).await;
    let mut app = ReceivingApp::start().await;
    let address = format!("http://{}{}", wire.address, link.path());
    app.ask(&address, None).await.unwrap();
    app.until("Unterbrechung", |files| {
        matches!(files[0].state, ReceivedState::Interrupted(_)).then_some(())
    })
    .await;
    app.close();
    sleep(Duration::from_millis(300)).await;

    let names = app.names();
    let [part] = names.as_slice() else {
        panic!("{names:?}");
    };
    assert!(part.ends_with(".teil"), "{part}");
    let part = app.downloads().join(part);
    let mut loaded = fs::read(&part).unwrap();
    assert!(loaded.len() > MIB && original.starts_with(&loaded));
    // Zum Beispiel nach einem Stromausfall.
    loaded[MIB] ^= 1;
    fs::write(&part, loaded).unwrap();

    app.open().await;
    app.until_done().await;
    assert_eq!(app.names(), ["Film.mov"]);
    let target = app.downloads().join("Film.mov");
    assert_eq!(hash(&target), blake3::hash(&original));
}

#[tokio::test]
async fn nobody_on_the_network_can_read_along_between_two_apps() {
    let (_folder, _server, sender) = start().await;
    let secret = b"Diesen Satz darf unterwegs niemand lesen.";
    let link = sender.share(&[("Geheimplan.txt", secret)], None).await;
    let target = format!("127.0.0.1:{}", sender.direct_port().await);
    let wire = Wire::start("127.0.0.1:0", &target, usize::MAX).await;
    let address = format!("http://{}{}", wire.address, link.path());
    let app = ReceivingApp::start().await;
    app.ask(&address, None).await.unwrap();
    app.until_done().await;
    let received = fs::read(app.downloads().join("Geheimplan.txt")).unwrap();
    assert_eq!(received, secret);

    let link_secret = link.path().replace("/s/", "");
    let checksum = blake3::hash(secret).to_hex().to_string();
    let hidden = [
        &secret[..],
        b"Geheimplan",
        SENDER.as_bytes(),
        link_secret.as_bytes(),
        checksum.as_bytes(),
        b"HTTP/1.1",
    ];
    assert!(!wire.overheard.lock().unwrap().is_empty());
    for text in hidden {
        assert!(!wire.heard(text), "{}", String::from_utf8_lossy(text));
    }
    // Gegenprobe: Beim Browser fällt dieselbe Suche fündig aus.
    let loaded = reqwest::get(format!("{address}/0")).await.unwrap();
    assert_eq!(loaded.bytes().await.unwrap(), &secret[..]);
    assert!(wire.heard(secret) && wire.heard(link_secret.as_bytes()));
}

#[tokio::test]
async fn without_encryption_not_even_the_link_leaves_the_app() {
    let networks = Mdns.own_networks();
    let Some(own) = networks.iter().find(|own| !own.address.is_loopback()) else {
        // Ohne Netz gibt es nur diesen Rechner, und dort liest niemand mit.
        return;
    };
    let (_folder, server, sender) = start().await;
    let link = sender.share(&[("a.txt", b"Hallo")], None).await;
    let listen = format!("{}:0", own.address);
    let wire = Wire::start(&listen, &server.address, usize::MAX).await;
    let address = format!("http://{}{}", wire.address, link.path());
    let app = ReceivingApp::start().await;
    let answer = app.ask(&address, None).await;
    assert_eq!(answer, Ok(ReceiveAnswer::Unencrypted));
    assert!(app.now().await.files.is_empty());
    assert!(!wire.heard(link.path().replace("/s/", "").as_bytes()));

    // Erst nach der Zustimmung der Person.
    let request = ReceiveRequest {
        link: address,
        password: None,
        keep_ms: None,
        may_be_unencrypted: true,
    };
    let answer = app.backend().receive(request, &app.downloads()).await;
    assert_eq!(answer.unwrap(), ReceiveAnswer::Started);
    app.until_done().await;
    assert_eq!(app.names(), ["a.txt"]);
}

#[tokio::test]
async fn copies_disappear_even_if_the_app_was_closed_in_time() {
    let (_folder, server, sender) = start().await;
    let files: [(&str, &[u8]); 2] = [("a.txt", b"Hallo"), ("b.txt", b"Welt")];
    let link = sender.share(&files, None).await;
    let address = format!("{}{}", server.address, link.path());
    let mut app = ReceivingApp::start().await;
    app.receive(&address, None, Some(HOUR)).await.unwrap();
    app.until("beide", |files| {
        let is_done = |file: &ReceivedFile| file.state == ReceivedState::Done;
        (files.len() == 2 && files.iter().all(is_done)).then_some(())
    })
    .await;
    assert_eq!(app.names(), ["a.txt", "b.txt"]);
    app.close();
    // Eine davon bearbeitet die Person.
    fs::write(app.downloads().join("b.txt"), "Welt, mit Notizen").unwrap();
    app.let_time_run_out();
    assert_eq!(app.names(), ["a.txt", "b.txt"]);

    app.open().await;
    let changed = app
        .until("Nachfrage", |files| match files {
            [file] => (file.state == ReceivedState::Changed).then(|| file.clone()),
            _ => None,
        })
        .await;
    assert_eq!(changed.name, "b.txt");
    assert_eq!(app.names(), ["b.txt"]);
    // Nach einem Neustart fragt sie wieder und löscht nicht einfach.
    app.close();
    app.open().await;
    app.until("Nachfrage", |files| {
        (files.first()?.state == ReceivedState::Changed).then_some(())
    })
    .await;
    assert_eq!(app.names(), ["b.txt"]);
    app.act(&changed.id, ReceivedAction::DeleteChanged).await;
    assert!(app.names().is_empty());
    assert!(app.now().await.files.is_empty());
}

#[tokio::test]
async fn a_copy_can_be_kept_or_deleted_by_hand() {
    let (_folder, server, sender) = start().await;
    let link = sender.share(&[("a.txt", b"Hallo")], None).await;
    let address = format!("{}{}", server.address, link.path());
    let app = ReceivingApp::start().await;
    app.receive(&address, None, Some(HOUR)).await.unwrap();
    let file = app.until_done().await;
    assert!(file.delete_at.is_some());
    let path = app.downloads().join("a.txt");
    fs::write(&path, "anders").unwrap();
    app.act(&file.id, ReceivedAction::Delete).await;
    // Verändert, also fragt die App erst.
    assert_eq!(app.now().await.files[0].state, ReceivedState::Changed);
    assert_eq!(fs::read(&path).unwrap(), b"anders");
    app.act(&file.id, ReceivedAction::Keep).await;
    let kept = app.now().await.files.remove(0);
    assert_eq!((kept.state, kept.delete_at), (ReceivedState::Done, None));

    fs::write(&path, "Hallo").unwrap();
    app.act(&file.id, ReceivedAction::Delete).await;
    assert!(!path.exists() && app.now().await.files.is_empty());

    // Aus der Liste nehmen lässt die Datei liegen.
    app.ask(&address, None).await.unwrap();
    let file = app.until_done().await;
    app.act(&file.id, ReceivedAction::Forget).await;
    assert!(path.exists() && app.now().await.files.is_empty());
}

#[tokio::test]
async fn existing_files_stay_and_cancelling_leaves_nothing() {
    let (_folder, server, sender) = start().await;
    let original = content(20 * MIB);
    let link = sender.share(&[("Film.mov", &original)], None).await;
    let app = ReceivingApp::start().await;
    fs::create_dir(app.downloads()).unwrap();
    fs::write(app.downloads().join("Film.mov"), "schon da").unwrap();
    let address = format!("{}{}", server.address, link.path());
    app.ask(&address, None).await.unwrap();
    assert_eq!(app.until_done().await.name, "Film (2).mov");
    let kept = fs::read(app.downloads().join("Film.mov")).unwrap();
    assert_eq!(kept, b"schon da");

    let wire = Wire::start("127.0.0.1:0", &server.address, 5 * MIB).await;
    let slow = format!("http://{}{}", wire.address, link.path());
    app.ask(&slow, None).await.unwrap();
    let id = app
        .until("Unterbrechung", |files| {
            let is_interrupted = matches!(files[0].state, ReceivedState::Interrupted(_));
            is_interrupted.then(|| files[0].id.clone())
        })
        .await;
    app.act(&id, ReceivedAction::Cancel).await;
    assert_eq!(app.names(), ["Film (2).mov", "Film.mov"]);
    assert_eq!(app.now().await.files.len(), 1);
}

#[tokio::test]
async fn the_same_link_with_another_address_goes_on_where_it_stopped() {
    let (_folder, server, sender) = start().await;
    let original = content(20 * MIB);
    let link = sender.share(&[("Film.mov", &original)], None).await;
    let wire = Wire::start("127.0.0.1:0", &server.address, 9 * MIB).await;
    let app = ReceivingApp::start().await;
    let address = format!("http://{}{}", wire.address, link.path());
    app.ask(&address, None).await.unwrap();
    app.until("Unterbrechung", |files| {
        matches!(files[0].state, ReceivedState::Interrupted(_)).then_some(())
    })
    .await;
    drop(wire);
    // Jetzt direkt von der anderen App.
    let port = sender.direct_port().await;
    let direct = format!("http://127.0.0.1:{port}{}", link.path());
    app.ask(&direct, None).await.unwrap();
    app.until_done().await;
    assert_eq!(app.now().await.files.len(), 1);
    let target = app.downloads().join("Film.mov");
    assert_eq!(hash(&target), blake3::hash(&original));
}

#[tokio::test]
async fn the_password_is_asked_for_and_not_kept() {
    let (_folder, server, sender) = start().await;
    let link = sender.share(&[("a.txt", b"Hallo")], Some("geheim")).await;
    let port = sender.direct_port().await;
    for server in [server.address.clone(), format!("http://127.0.0.1:{port}")] {
        let app = ReceivingApp::start().await;
        let address = format!("{server}{}", link.path());
        let answer = app.ask(&address, None).await;
        assert_eq!(answer, Ok(ReceiveAnswer::NeedsPassword));
        let answer = app.ask(&address, Some("falsch")).await;
        assert_eq!(answer, Ok(ReceiveAnswer::WrongPassword));
        assert!(app.now().await.files.is_empty());
        let answer = app.ask(&address, Some("geheim")).await;
        assert_eq!(answer, Ok(ReceiveAnswer::Started));
        app.until_done().await;
        // Danach braucht die App weder Passwort noch Link.
        let list = fs::read_to_string(app.list()).unwrap();
        let secret = link.path().replace("/s/", "");
        assert!(
            !list.contains("geheim") && !list.contains(&secret),
            "{list}"
        );
    }
}

#[tokio::test]
async fn a_download_may_finish_and_be_checked_after_expiry() {
    let (_folder, server, sender) = start().await;
    let original = content(20 * MIB);
    let files: [(&str, &[u8]); 1] = [("Film.mov", &original)];
    let link = sender.share_for(&files, None, Duration::from_secs(4)).await;
    let page = format!("{}{}", server.address, link.path());
    sleep(Duration::from_secs(4)).await;
    assert_eq!(reqwest::get(&page).await.unwrap().status(), 404);
    let end = original.len();
    let checksum = format!("{page}/0/checksum?start=0&length={end}");
    let answer = reqwest::get(checksum).await.unwrap();
    assert_eq!(answer.status(), 200);
    let expected = blake3::hash(&original).to_hex();
    assert_eq!(answer.text().await.unwrap(), expected.as_str());

    let app = ReceivingApp::start().await;
    let error = app.ask(&page, None).await.unwrap_err();
    assert!(error.contains("gilt gerade nicht"), "{error}");
    let error = app.ask("Hallo", None).await.unwrap_err();
    assert!(error.contains("kein Link"), "{error}");
}

#[tokio::test]
async fn an_app_without_this_link_turns_others_away() {
    let (_folder, _server, sender) = start().await;
    sender.share(&[("a.txt", b"Hallo")], None).await;
    let port = sender.direct_port().await;
    let foreign = "/s/0123456789abcdef0123456789abcdef";
    let app = ReceivingApp::start().await;
    let address = format!("http://127.0.0.1:{port}{foreign}");
    let error = app.ask(&address, None).await.unwrap_err();
    assert!(error.contains("gilt gerade nicht"), "{error}");
}

/// Der Pfad käme sonst in die Liste, und danach ließe sich nichts mehr speichern.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn folders_the_list_cannot_store_are_refused() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let app = ReceivingApp::start().await;
    let before = app.now().await.folder;
    let folder = app.folder.path().join(OsStr::from_bytes(b"B\xfchne"));
    let error = app.backend().receive_into(folder).unwrap_err();
    assert!(error.to_string().contains("einen anderen"), "{error}");
    assert_eq!(app.now().await.folder, before);
}

/// Ohne Prüfsumme wäre nicht sicher, ob die Datei stimmt. Dann soll sie auch nicht so
/// aussehen, und die App soll nicht endlos weiter versuchen.
#[tokio::test]
async fn an_outdated_sender_stops_the_loading_with_a_reason() {
    use axum::{Router, http::StatusCode, routing::get};

    let page = r#"{"sender":"Kim","files":[{"name":"Plan.pdf","size":4}],"needs_password":false}"#;
    let sender = Router::new()
        .route("/s/{link}", get(move || async move { page }))
        .route(
            "/s/{link}/{file}",
            get(|| async { ([("etag", "\"1\"")], "Plan") }),
        )
        .route(
            "/s/{link}/{file}/checksum",
            get(|| async { StatusCode::NOT_IMPLEMENTED }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let running = tokio::spawn(async move { axum::serve(listener, sender).await });

    let app = ReceivingApp::start().await;
    let link = format!("http://{address}/s/3deda66706db505be359a17cf3315c45");
    assert_eq!(app.ask(&link, None).await, Ok(ReceiveAnswer::Started));
    let reason = app
        .until("angehalten", |files| match &files[0].state {
            ReceivedState::Stopped(reason) => Some(reason.clone()),
            _ => None,
        })
        .await;
    assert!(reason.contains("App aktualisieren"), "{reason}");
    assert!(!app.downloads().join("Plan.pdf").exists());
    running.abort();
}
