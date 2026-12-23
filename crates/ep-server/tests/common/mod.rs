//! Server, Geräte und eine störbare Leitung für die Tests des Abgleichs.

#![allow(dead_code, reason = "nicht jeder Test braucht alles")]

use std::{
    io::{Cursor, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ep_core::{
    AccountName, Action, Change, ConflictView, Entry, Field, FileContent, Id, ObjectRef,
    Permission, SwitchTimes, Value, WallTime,
};
use ep_server::{
    AppUpdates, BackupConfig, Copier, DataDir, OidcSettings, PushServices, SetupCode,
    backup::{self, BackupKey, BackupStatus, Backups},
    router, serve,
};
use ep_store::{ContentHash, Delivery, FileLimits, FileStore, LocalLogin, Snapshot, Store};
use ep_sync::client::{Link, Problem, Settings, Status, SyncClient, device_key};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::{oneshot, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const DATABASE: &str = "event-planner.db";
/// Admin aus der Einrichtung.
pub const KIM: Id = Id::from_u128(0x10);
/// Normales Konto.
pub const ALEX: Id = Id::from_u128(0x20);
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
pub const PATIENCE: Duration = Duration::from_secs(60);

pub fn now() -> WallTime {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    WallTime::from_unix_millis(since_epoch.as_millis() as u64)
}

pub fn case(number: u128) -> ObjectRef {
    ObjectRef {
        project: Id::from_u128(10),
        object: Id::from_u128(number),
    }
}

/// Wartet, bis `check` etwas liefert.
pub async fn eventually<T>(what: &str, check: impl AsyncFn() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(start.elapsed() < PATIENCE, "Zu lange gewartet: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Der geltende Titel, wie ihn die Oberfläche zeigt.
pub fn title(snapshot: &Snapshot, object: ObjectRef) -> String {
    let may_resolve = |change: &ep_core::ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    let state = view.object(object).unwrap();
    let Action::Set {
        value: Value::Text(text),
        ..
    } = &state.fields[&Field::new("title")].current.action
    else {
        panic!("kein Text");
    };
    text.clone()
}

/// Lässt sich nicht zusammenfassen und wiederholt sich nicht.
pub fn noise(length: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

pub fn put_file(files: &FileStore, bytes: &[u8]) -> ContentHash {
    let hash = ContentHash::of(bytes);
    let mut upload = files
        .upload(Id::from_u128(7), hash, bytes.len() as u64)
        .unwrap();
    upload.write_part(0, bytes, hash).unwrap();
    upload.finish().unwrap();
    hash
}

/// Eine kleine GDTF-Datei für ein erfundenes Gerät.
pub fn gdtf(name: &str) -> Vec<u8> {
    let xml = format!(
        r#"<GDTF DataVersion="1.2"><FixtureType Name="{name}" Manufacturer="Beispiel">
<Geometries><Geometry Name="Body"/></Geometries>
<DMXModes><DMXMode Name="Basic" Geometry="Body"/></DMXModes>
<Revisions><Revision Text="Erste" Date="2026-01-01T00:00:00"/></Revisions>
</FixtureType></GDTF>"#
    );
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("description.xml", options).unwrap();
    writer.write_all(xml.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

pub struct Answer {
    pub status: u16,
    pub head: String,
    pub body: serde_json::Value,
}

/// Schickt eine einzelne Anfrage mit JSON.
pub async fn http(
    address: SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &serde_json::Value,
) -> Answer {
    let body = body.to_string();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Cookie: {cookie}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    let reading = stream.read_to_string(&mut answer);
    tokio::time::timeout(PATIENCE, reading)
        .await
        .unwrap()
        .unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    Answer {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head: head.to_owned(),
        body: serde_json::from_str(body).unwrap_or_default(),
    }
}

struct Running {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
    copying: JoinHandle<()>,
    files: FileStore,
    /// Einmalcode aus dem Protokoll.
    code: String,
}

pub struct Server {
    pub store: Store,
    running: Option<Running>,
    directory: TempDir,
    backups: TempDir,
    backup_key: BackupKey,
    limits: FileLimits,
    /// Ordner mit Paketen der App.
    app_dir: Option<PathBuf>,
    push: PushServices,
}

impl Server {
    /// Mit dem Admin Kim und dem Konto Alex, das `permissions` hat.
    pub async fn start(permissions: &[Permission]) -> Self {
        let server = Self::start_empty().await;
        let store = &server.store;
        store
            .complete_setup(&login(KIM, "Kim"))
            .await
            .unwrap()
            .unwrap();
        assert!(
            store
                .create_local_login(&login(ALEX, "Alex"))
                .await
                .unwrap()
        );
        server.allow(permissions).await;
        server
    }

    /// Frisch gestartet und noch nicht eingerichtet.
    pub async fn start_empty() -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join(DATABASE)).await.unwrap();
        let limits = FileLimits {
            max_file: u64::MAX,
            max_total: u64::MAX,
        };
        Self {
            running: Some(
                run(
                    &store,
                    directory.path(),
                    limits,
                    PushServices::default(),
                    None,
                )
                .await,
            ),
            limits,
            app_dir: None,
            push: PushServices::default(),
            store,
            directory,
            backups: TempDir::new().unwrap(),
            backup_key: BackupKey::generate(),
        }
    }

    pub fn files(&self) -> &FileStore {
        &self.running.as_ref().unwrap().files
    }

    pub fn code(&self) -> &str {
        &self.running.as_ref().unwrap().code
    }

    pub fn folder(&self) -> &Path {
        self.directory.path()
    }

    pub fn socket_address(&self) -> SocketAddr {
        self.running.as_ref().unwrap().address
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.socket_address())
    }

    /// Startet neu und lässt nur noch diesen nachgebauten Push-Dienst zu.
    pub async fn restart_with_push_service(&mut self, address: &str) {
        self.push = PushServices::for_tests(address).unwrap();
        self.stop().await;
        self.restart().await;
    }

    /// Startet neu mit anderen Grenzen für Dateien.
    pub async fn restart_with(&mut self, limits: FileLimits) {
        self.stop().await;
        self.limits = limits;
        self.restart().await;
    }

    /// Startet neu und bietet die Pakete in `folder` an.
    pub async fn restart_with_app_updates(&mut self, folder: &Path) {
        self.stop().await;
        self.app_dir = Some(folder.to_owned());
        self.restart().await;
    }

    /// Als hätte `person` den Inhalt gerade hochgeladen.
    pub async fn has_uploaded(&self, person: Id, content: FileContent) {
        let saved = self.store.remember_upload(person, content, now());
        saved.await.unwrap();
    }

    /// Setzt die Rechte von Alex, so wie Kim auf der Website.
    pub async fn allow(&self, permissions: &[Permission]) {
        let cookie = self.cookie(KIM).await;
        for permission in Permission::ALL {
            let body = serde_json::json!({
                "account": ALEX.to_string(),
                "permission": permission.code(),
                "enabled": permissions.contains(&permission),
            });
            let path = "/api/accounts/permission";
            let answer = http(self.socket_address(), "PUT", path, &cookie, &body).await;
            assert_eq!(answer.status, 204, "{}", answer.body);
        }
    }

    /// Meldet `person` an und liefert das Cookie.
    pub async fn cookie(&self, person: Id) -> String {
        let token = format!("{person}{:032x}", rand());
        let login = login(person, if person == KIM { "Kim" } else { "Alex" });
        let end = WallTime::from_unix_millis(u64::MAX / 4);
        let hash = Sha256::digest(&token).into();
        assert!(
            self.store
                .start_session(&login, &hash, now(), end)
                .await
                .unwrap()
        );
        format!("__Host-ep_session={token}")
    }

    /// Beendet alle Sitzungen, wie beim Ändern des Passworts.
    pub async fn sign_out(&self, person: Id) {
        let login = login(person, "egal");
        let changed = self
            .store
            .change_password(&login, &login.password_hash, &[0; 32]);
        assert!(changed.await.unwrap());
    }

    pub async fn stop(&mut self) {
        let running = self.running.take().unwrap();
        running.stop.send(()).unwrap();
        running.task.await.unwrap().unwrap();
        running.copying.abort();
        self.store.clone().close().await;
    }

    pub async fn restart(&mut self) {
        self.store = Store::open(self.database()).await.unwrap();
        let (folder, app_dir) = (self.directory.path(), self.app_dir.as_deref());
        let push = self.push.clone();
        self.running = Some(run(&self.store, folder, self.limits, push, app_dir).await);
    }

    /// Sichert alles im laufenden Betrieb.
    pub async fn backup(&self) -> PathBuf {
        let config = BackupConfig {
            dir: Some(self.backups.path().to_owned()),
            key: self.backup_key.clone(),
            time: "02:00".parse().unwrap(),
            keep_days: 14,
        };
        let data = Arc::new(DataDir::lock(self.folder()).unwrap());
        let backups = Backups::new(config, data, self.files().clone(), CancellationToken::new());
        backups.run(SystemTime::now()).await.unwrap().path
    }

    /// Spielt ein Backup wie mit `ep-server restore` ein und startet den Server.
    pub async fn restore(&mut self, backup: &Path) {
        let data = DataDir::lock(self.folder()).unwrap();
        let now = SystemTime::now();
        let restored = backup::restore(&data, backup, &self.backup_key, now).await;
        assert!(restored.unwrap().replaced.is_some());
        drop(data);
        self.restart().await;
    }

    fn database(&self) -> PathBuf {
        self.directory.path().join(DATABASE)
    }
}

async fn run(
    store: &Store,
    directory: &Path,
    limits: FileLimits,
    push: PushServices,
    app_dir: Option<&Path>,
) -> Running {
    device_key(store).await.unwrap();
    // Nach einem Neustart hält eine alte Verbindung die Ablage noch kurz offen.
    let files = eventually("die Dateiablage ist frei", async || {
        FileStore::open(directory.join("files"), limits).ok()
    })
    .await;
    let oidc = OidcSettings::open(store.clone(), directory, None)
        .await
        .unwrap();
    let copier = Copier::new(store.clone(), files.clone(), Arc::clone(&oidc));
    let setup_code = SetupCode::generate();
    let code = setup_code.to_readable();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let shutdown = async {
        let _ = stopped.await;
    };
    let router = router(
        store.clone(),
        setup_code,
        oidc,
        Arc::clone(&copier),
        BackupStatus::not_configured().into(),
        push,
    );
    let router = match app_dir {
        Some(folder) => {
            let updates = AppUpdates::open(folder).unwrap().unwrap();
            updates.serve_with(router)
        }
        None => router,
    };
    let grace = Duration::from_secs(5);
    Running {
        address,
        stop,
        task: tokio::spawn(serve(listener, router, shutdown, grace)),
        copying: tokio::spawn(async move { copier.run().await }),
        files,
        code,
    }
}

/// Argon2 ist hier nicht nötig, weil sich niemand mit Passwort anmeldet.
fn login(id: Id, name: &str) -> LocalLogin {
    LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: "unbenutzt".into(),
        is_temporary: false,
    }
}

fn rand() -> u128 {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).unwrap();
    u128::from_ne_bytes(bytes)
}

async fn all_cookies(server: &Server) -> Vec<(Id, String)> {
    vec![
        (KIM, server.cookie(KIM).await),
        (ALEX, server.cookie(ALEX).await),
    ]
}

pub struct Device {
    pub store: Store,
    pub person: Id,
    pub sync: Option<SyncClient>,
    /// Wann es den Hauptserver wechselt.
    pub times: SwitchTimes,
    /// So viele Millisekunden geht die Uhr vor.
    pub clock_error: u64,
    id: Id,
    cookies: Vec<(Id, String)>,
    _directory: TempDir,
}

impl Device {
    /// Ein Gerät, das noch nicht verbunden ist.
    pub async fn new(server: &Server, person: Id) -> Self {
        Self::with_cookies(person, all_cookies(server).await).await
    }

    /// Meldet sich neu an, nötig nach dem Einspielen eines Backups.
    pub async fn sign_in(&mut self, server: &Server) {
        self.cookies = all_cookies(server).await;
    }

    pub async fn with_cookies(person: Id, cookies: Vec<(Id, String)>) -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("device.db"))
            .await
            .unwrap();
        Self {
            id: device_key(&store).await.unwrap().public().id(),
            store,
            person,
            sync: None,
            times: SwitchTimes::default(),
            clock_error: 0,
            cookies,
            _directory: directory,
        }
    }

    pub async fn connect(&mut self, address: &str) {
        self.connect_to(vec![address.to_owned()]).await;
    }

    pub async fn connect_to(&mut self, addresses: Vec<String>) {
        let (_, session) = self
            .cookies
            .iter()
            .find(|(person, _)| *person == self.person)
            .unwrap();
        let settings = Settings {
            addresses,
            session: session.clone(),
            times: self.times,
        };
        self.disconnect();
        let sync = SyncClient::start(self.store.clone(), settings).await;
        self.sync = Some(sync.unwrap());
    }

    pub fn disconnect(&mut self) {
        self.sync = None;
    }

    fn time(&self) -> WallTime {
        WallTime::from_unix_millis(now().as_unix_millis() + self.clock_error)
    }

    /// Ändert ein Feld, siehe [`Self::change`].
    pub async fn write(&self, object: ObjectRef, field: &str, text: &str) -> Entry {
        let action = Action::Set {
            field: Field::new(field),
            value: Value::Text(text.to_owned()),
        };
        self.change(object, action).await
    }

    /// Ändert etwas so wie die App: speichern, dann wecken.
    pub async fn change(&self, object: ObjectRef, action: Action) -> Entry {
        let snapshot = self.store.snapshot().await.unwrap();
        let may_resolve =
            |change: &ep_core::ChangeContent| snapshot.may_resolve.contains(&change.id);
        let content = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve)
            .next_change(
                Id::from_u128(rand()),
                self.time(),
                self.id,
                self.person,
                object,
                action,
            )
            .unwrap();
        let change = Change {
            content: content.clone(),
            signature: None,
        };
        self.store.save(&[change], Delivery::Pending).await.unwrap();
        self.wake();
        Entry::Change(content)
    }

    /// Beantwortet den einen offenen Konflikt an einem Objekt.
    pub async fn answer(&self, object: ObjectRef, answer: &ep_core::Answer) {
        let snapshot = self.store.snapshot().await.unwrap();
        let may_resolve =
            |change: &ep_core::ChangeContent| snapshot.may_resolve.contains(&change.id);
        let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
        let state = view.object(object).unwrap();
        let choice = state.answer(answer, self.person).unwrap().remove(0);
        let decision = view
            .decide(choice, self.time(), self.id, self.person)
            .unwrap();
        self.store.save_decision(&decision).await.unwrap();
        self.wake();
    }

    pub fn wake(&self) {
        if let Some(sync) = &self.sync {
            sync.wake();
        }
    }

    /// Alles von allen Personen, was noch im Postausgang liegt.
    pub async fn waiting(&self) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (person, _) in &self.cookies {
            entries.extend(self.store.outgoing(*person, self.id).await.unwrap());
        }
        entries
    }

    pub async fn status(&self, what: &str, matches: impl Fn(&Status) -> bool) -> Link {
        let mut status = self.sync.as_ref().unwrap().status();
        let found = tokio::time::timeout(PATIENCE, status.wait_for(matches)).await;
        found.expect(what).unwrap().link.clone()
    }

    pub async fn online(&self) {
        self.status("verbunden", |s| matches!(s.link, Link::Online))
            .await;
    }

    pub async fn offline(&self) -> Link {
        self.status("getrennt", |s| matches!(s.link, Link::Offline(_)))
            .await
    }

    pub async fn stopped(&self) -> Arc<Problem> {
        let link = self
            .status("angehalten", |s| matches!(s.link, Link::Stopped(_)))
            .await;
        let Link::Stopped(problem) = link else {
            unreachable!()
        };
        problem
    }
}

/// Was die Leitung mit den Daten macht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Open,
    /// Verschluckt, was das Gerät sendet.
    SwallowUp,
    /// Verschluckt, was der Server sendet.
    SwallowDown,
    /// Trennt alles und lässt niemanden durch.
    Down,
}

/// Eine Leitung zwischen Gerät und Server, die sich gezielt stören lässt.
pub struct Proxy {
    address: SocketAddr,
    line: Arc<Line>,
    task: JoinHandle<()>,
}

struct Line {
    mode: watch::Sender<Mode>,
    /// Ändert sich bei jedem Trennen. `mode` genügt dafür nicht, weil eine
    /// Verbindung einen kurzen Wechsel auf `Down` verpassen kann.
    cuts: watch::Sender<()>,
    target: Mutex<SocketAddr>,
    swallowed: AtomicU64,
    /// So viele Bytes sind angekommen.
    forwarded: AtomicU64,
    /// Nach so vielen Bytes trennt die Leitung, aber nur einmal.
    budget: AtomicUsize,
    was_cut: AtomicBool,
    /// Was der Client sendet, je Verbindung. `None`, solange niemand es braucht.
    recorded: Mutex<Option<Vec<Vec<u8>>>>,
}

impl Proxy {
    pub async fn start(server: &Server) -> Self {
        Self::start_to(server.socket_address()).await
    }

    pub async fn start_to(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let line = Arc::new(Line {
            mode: watch::Sender::new(Mode::Open),
            cuts: watch::Sender::new(()),
            target: Mutex::new(target),
            swallowed: AtomicU64::new(0),
            forwarded: AtomicU64::new(0),
            budget: AtomicUsize::new(usize::MAX),
            was_cut: AtomicBool::new(false),
            recorded: Mutex::default(),
        });
        Self {
            address: listener.local_addr().unwrap(),
            line: Arc::clone(&line),
            task: tokio::spawn(async move {
                loop {
                    let (client, _) = listener.accept().await.unwrap();
                    tokio::spawn(Arc::clone(&line).forward(client));
                }
            }),
        }
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn socket_address(&self) -> SocketAddr {
        self.address
    }

    pub fn set(&self, mode: Mode) {
        self.line.mode.send_replace(mode);
        if mode == Mode::Down {
            self.line.cuts.send_replace(());
        }
    }

    pub fn forward_to(&self, server: &Server) {
        *self.line.target.lock().unwrap() = server.socket_address();
    }

    pub fn cut_once_after(&self, bytes: usize) {
        self.line.budget.store(bytes, Ordering::SeqCst);
    }

    /// So viele Bytes hat die Leitung bisher in beide Richtungen übertragen.
    pub fn forwarded(&self) -> u64 {
        self.line.forwarded.load(Ordering::SeqCst)
    }

    /// Schreibt ab der nächsten Verbindung mit, was der Client sendet.
    pub fn record(&self) {
        *self.line.recorded.lock().unwrap() = Some(Vec::new());
    }

    /// Alles, was wer an der Leitung mitliest: der Inhalt der WebSocket-Rahmen
    /// ohne die Maske, die nur gegen fehlerhafte Zwischenspeicher hilft.
    pub fn recorded(&self) -> Vec<u8> {
        let recorded = self.line.recorded.lock().unwrap();
        let connections = recorded.as_ref().expect("`record` fehlt");
        connections.iter().flat_map(|bytes| unmask(bytes)).collect()
    }

    pub fn was_cut(&self) -> bool {
        self.line.was_cut.load(Ordering::SeqCst)
    }

    pub fn forget_cut(&self) {
        self.line.was_cut.store(false, Ordering::SeqCst);
    }

    /// Wartet, bis die Leitung etwas verschluckt hat.
    pub async fn swallowed(&self) {
        eventually("die Leitung verschluckt etwas", async || {
            (self.line.swallowed.load(Ordering::SeqCst) > 0).then_some(())
        })
        .await;
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn unmask(connection: &[u8]) -> Vec<u8> {
    let head = b"\r\n\r\n";
    let start = connection.windows(4).position(|part| part == head);
    let Some(start) = start else {
        return Vec::new();
    };
    let mut rest = &connection[start + 4..];
    let mut content = Vec::new();
    while let [_, length, after @ ..] = rest {
        assert_eq!(length & 0x80, 0x80, "ein Client maskiert immer");
        // Kurze Längen stehen im ersten Byte, längere dahinter.
        let extra = match length & 0x7f {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let Some((extended, after)) = after.split_at_checked(extra) else {
            break;
        };
        let length = match extra {
            0 => usize::from(length & 0x7f),
            _ => extended
                .iter()
                .fold(0, |sum, byte| sum << 8 | usize::from(*byte)),
        };
        let Some((mask, after)) = after.split_first_chunk::<4>() else {
            break;
        };
        let (payload, after) = after.split_at(length.min(after.len()));
        content.extend(payload.iter().zip(mask.iter().cycle()).map(|(a, b)| a ^ b));
        rest = after;
    }
    content
}

impl Line {
    async fn forward(self: Arc<Self>, client: TcpStream) {
        let mut cuts = self.cuts.subscribe();
        if *self.mode.borrow() == Mode::Down {
            return;
        }
        let target = *self.target.lock().unwrap();
        let Ok(server) = TcpStream::connect(target).await else {
            return;
        };
        let number = self.recorded.lock().unwrap().as_mut().map(|connections| {
            connections.push(Vec::new());
            connections.len() - 1
        });
        let (client_read, client_write) = client.into_split();
        let (server_read, server_write) = server.into_split();
        tokio::select! {
            // Zuerst, sonst käme noch durch, was genau beim Trennen eintrifft.
            biased;
            _ = cuts.changed() => {}
            () = self.pump(client_read, server_write, Mode::SwallowUp, number) => {}
            () = self.pump(server_read, client_write, Mode::SwallowDown, None) => {}
        }
    }

    async fn pump(
        &self,
        mut from: OwnedReadHalf,
        mut to: OwnedWriteHalf,
        swallow: Mode,
        record: Option<usize>,
    ) {
        // Klein, damit ein Abbruch auch mitten in einer Nachricht trifft.
        let mut buffer = [0; 97];
        while let Ok(count @ 1..) = from.read(&mut buffer).await {
            if *self.mode.borrow() == swallow {
                self.swallowed.fetch_add(count as u64, Ordering::SeqCst);
                continue;
            }
            let left = self.budget.load(Ordering::SeqCst);
            if left < count {
                self.budget.store(usize::MAX, Ordering::SeqCst);
                self.was_cut.store(true, Ordering::SeqCst);
                return;
            }
            if left != usize::MAX {
                self.budget.store(left - count, Ordering::SeqCst);
            }
            self.forwarded.fetch_add(count as u64, Ordering::SeqCst);
            if let Some(number) = record
                && let Some(connections) = self.recorded.lock().unwrap().as_mut()
            {
                connections[number].extend(&buffer[..count]);
            }
            if to.write_all(&buffer[..count]).await.is_err() {
                return;
            }
        }
    }
}
