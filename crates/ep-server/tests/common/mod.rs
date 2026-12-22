//! Server, Geräte und eine störbare Leitung für die Tests des Abgleichs.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ep_core::{
    Account, AccountName, Action, Answer, Change, ConflictView, Entry, Field, Id, ObjectRef,
    Permission, PermissionSet, Person, Value, WallTime,
};
use ep_server::{OidcSettings, SetupCode, router, serve};
use ep_store::{Delivery, LocalLogin, Snapshot, Store};
use ep_sync::client::{Link, Problem, Settings, Status, SyncClient, device_key};
use sha2::{Digest, Sha256};
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};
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
        project: Id::from_u128(1),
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

struct Running {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

pub struct Server {
    pub store: Store,
    running: Option<Running>,
    directory: TempDir,
}

impl Server {
    /// Mit dem Admin Kim und dem Konto Alex, das `permissions` hat.
    pub async fn start(permissions: &[Permission]) -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("server.db"))
            .await
            .unwrap();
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
        let server = Self {
            running: Some(run(&store, directory.path()).await),
            store,
            directory,
        };
        server.allow(permissions).await;
        server
    }

    pub fn socket_address(&self) -> SocketAddr {
        self.running.as_ref().unwrap().address
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.socket_address())
    }

    /// Setzt die Rechte von Alex.
    pub async fn allow(&self, permissions: &[Permission]) {
        let setup = self.store.initial_setup().await.unwrap();
        let kim = Person::from_local_login(Account::new(KIM, PermissionSet::EMPTY), &setup);
        for permission in Permission::ALL {
            let enabled = permissions.contains(&permission);
            let changed = self
                .store
                .change_permission(kim, ALEX, permission, enabled, now());
            assert_eq!(changed.await.unwrap(), Ok(true));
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
        self.store.clone().close().await;
    }

    pub async fn restart(&mut self) {
        self.store = Store::open(self.database()).await.unwrap();
        self.running = Some(run(&self.store, self.directory.path()).await);
    }

    /// Kopiert die Datenbank im laufenden Betrieb.
    pub async fn backup(&mut self) -> PathBuf {
        let copy = self.directory.path().join("backup.db");
        let options = SqliteConnectOptions::new().filename(self.database());
        let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("VACUUM INTO ?")
            .bind(copy.to_str().unwrap())
            .execute(&mut connection)
            .await
            .unwrap();
        copy
    }

    pub async fn restore(&mut self, backup: &PathBuf) {
        for ending in ["-wal", "-shm"] {
            let mut path = self.database().into_os_string();
            path.push(ending);
            assert!(!PathBuf::from(path).exists());
        }
        std::fs::copy(backup, self.database()).unwrap();
        self.restart().await;
    }

    fn database(&self) -> PathBuf {
        self.directory.path().join("server.db")
    }
}

async fn run(store: &Store, data_dir: &Path) -> Running {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let shutdown = async {
        let _ = stopped.await;
    };
    let oidc = OidcSettings::open(store.clone(), data_dir, None);
    let router = router(store.clone(), SetupCode::generate(), oidc.await.unwrap());
    let grace = Duration::from_secs(5);
    Running {
        address,
        stop,
        task: tokio::spawn(serve(listener, router, shutdown, grace)),
    }
}

/// Argon2 ist hier nicht nötig, weil sich niemand mit Passwort anmeldet.
fn login(id: Id, name: &str) -> LocalLogin {
    LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: "unbenutzt".into(),
    }
}

fn rand() -> u128 {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).unwrap();
    u128::from_ne_bytes(bytes)
}

pub struct Device {
    pub store: Store,
    pub person: Id,
    pub sync: Option<SyncClient>,
    /// So viele Millisekunden geht die Uhr vor.
    pub clock_error: u64,
    id: Id,
    cookies: [(Id, String); 2],
    _directory: TempDir,
}

impl Device {
    /// Ein Gerät, das noch nicht verbunden ist.
    pub async fn new(server: &Server, person: Id) -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("device.db"))
            .await
            .unwrap();
        Self {
            id: device_key(&store).await.unwrap().public().id(),
            store,
            person,
            sync: None,
            clock_error: 0,
            cookies: [
                (KIM, server.cookie(KIM).await),
                (ALEX, server.cookie(ALEX).await),
            ],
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
    pub async fn answer(&self, object: ObjectRef, answer: &Answer) {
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

    fn wake(&self) {
        if let Some(sync) = &self.sync {
            sync.wake();
        }
    }

    /// Alles von allen Personen, was noch im Postausgang liegt.
    pub async fn waiting(&self) -> Vec<Entry> {
        let mut entries = self.store.outgoing(KIM, self.id).await.unwrap();
        entries.extend(self.store.outgoing(ALEX, self.id).await.unwrap());
        entries
    }

    async fn status(&self, what: &str, matches: impl Fn(&Status) -> bool) -> Link {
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
    /// Nach so vielen Bytes trennt die Leitung, aber nur einmal.
    budget: AtomicUsize,
    was_cut: AtomicBool,
}

impl Proxy {
    pub async fn start(server: &Server) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let line = Arc::new(Line {
            mode: watch::Sender::new(Mode::Open),
            cuts: watch::Sender::new(()),
            target: Mutex::new(server.socket_address()),
            swallowed: AtomicU64::new(0),
            budget: AtomicUsize::new(usize::MAX),
            was_cut: AtomicBool::new(false),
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

    pub fn was_cut(&self) -> bool {
        self.line.was_cut.load(Ordering::SeqCst)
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
        let (client_read, client_write) = client.into_split();
        let (server_read, server_write) = server.into_split();
        tokio::select! {
            // Zuerst, sonst käme noch durch, was genau beim Trennen eintrifft.
            biased;
            _ = cuts.changed() => {}
            () = self.pump(client_read, server_write, Mode::SwallowUp) => {}
            () = self.pump(server_read, client_write, Mode::SwallowDown) => {}
        }
    }

    async fn pump(&self, mut from: OwnedReadHalf, mut to: OwnedWriteHalf, swallow: Mode) {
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
            if to.write_all(&buffer[..count]).await.is_err() {
                return;
            }
        }
    }
}
