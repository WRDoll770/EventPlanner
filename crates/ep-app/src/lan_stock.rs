//! Hält auf dem festgelegten PC die Dateien seiner Projekte für die Zeit ohne Hauptserver
//! bereit.
//!
//! Sie liegen hier verschlüsselt und unter Kennungen, die nichts verraten. Den Schlüssel
//! hat der PC nicht. Den Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::pending,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use ep_core::Id;
use ep_json::ServerRequest;
use ep_store::Store;
use ep_sync::{
    Retry, SignedPass, Stock, StockReport, StockRequest,
    client::{Status, device_key, trusted_servers},
};
use tokio::{
    fs::File,
    sync::{Notify, watch},
    task::JoinHandle,
    time::{Instant, sleep},
};

use crate::{
    AppError,
    offline_files::{Problem, fill, may_load, private_folder, wait_until},
    pass::device_proof,
    saved::write_private,
    server::Http,
};

/// So viel Platz lässt die App auf der Festplatte immer frei.
pub const DISK_RESERVE: u64 = 5_000_000_000;

const LIST: &str = "liste.json";
const PREFIX: &str = "lan-dateien-";
/// Klappt eine einzelne Datei nicht, kommen erst andere dran.
const LONG_PAUSE: Duration = Duration::from_secs(60);
/// So oft und in diesem Abstand versucht die App zu löschen. Unter Windows geht das
/// erst, wenn niemand mehr in der Datei liest oder schreibt.
const TRIES: usize = 20;
const PAUSE: Duration = Duration::from_millis(100);

/// Das Laden endet, wenn dieser Wert verschwindet, und geht beim nächsten Mal weiter.
pub struct LanStock {
    check: Arc<Notify>,
    task: JoinHandle<()>,
}

/// Was die App dafür braucht.
pub struct Setup {
    pub store: Store,
    pub account: Id,
    pub http: Http,
    pub session: String,
    pub status: watch::Receiver<Status>,
    /// Siehe [`DISK_RESERVE`].
    pub disk_reserve: u64,
}

impl LanStock {
    /// Macht mit dem weiter, was in `data` steht.
    pub fn start(data: &Path, setup: Setup) -> Self {
        let keeper = Keeper::new(data, setup);
        Self {
            check: Arc::clone(&keeper.check),
            task: tokio::spawn(keeper.run()),
        }
    }

    /// Damit lässt sich sagen, dass der Ausweis gerade frisch vom Hauptserver kommt. Dann
    /// fragt dieser PC auch nach seinen Dateien.
    pub fn check(&self) -> Arc<Notify> {
        Arc::clone(&self.check)
    }

    /// Beendet das Laden und wartet, bis es wirklich ruht.
    pub async fn stop(&mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for LanStock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    folder: StockFolder,
    setup: Setup,
}

/// Ist dieses Gerät der festgelegte PC?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Chosen,
    NotChosen,
    /// Ohne gültigen Ausweis weiß die App es nicht und lässt alles, wie es ist.
    Unknown,
}

/// Was der Ausweis und der Hauptserver sagen.
enum News {
    /// Mit einer neuen Liste, wenn die bisherige nicht mehr stimmt.
    Chosen(Option<Stock>),
    NotChosen,
    /// Dann gilt die bisherige Liste weiter.
    Unknown,
}

impl Shared {
    async fn news(&self, known: Option<Stock>, report: Option<StockReport>) -> News {
        match self.role().await {
            Ok(Role::Chosen) if self.may_load() => {}
            Ok(Role::NotChosen) => return News::NotChosen,
            _ => return News::Unknown,
        }
        let new = self.ask(known.as_ref(), report).await;
        new.map_or(News::Unknown, News::Chosen)
    }

    async fn role(&self) -> Result<Role, AppError> {
        let store = &self.setup.store;
        let Some((content, signature)) = store.device_pass().await? else {
            return Ok(Role::Unknown);
        };
        let servers = trusted_servers(store).await?;
        let Ok(pass) = SignedPass { content, signature }.open_from(&servers) else {
            return Ok(Role::Unknown);
        };
        let device = device_key(store).await?.public().into();
        let is_chosen =
            pass.device == device && pass.temp_server.is_some_and(|pc| pc.key == device);
        Ok(if is_chosen {
            Role::Chosen
        } else {
            Role::NotChosen
        })
    }

    fn may_load(&self) -> bool {
        may_load(&self.setup.status.borrow())
    }

    fn address(&self) -> String {
        self.setup.status.borrow().address.clone()
    }

    /// `None`, wenn die Liste noch stimmt.
    async fn ask(
        &self,
        known: Option<&Stock>,
        report: Option<StockReport>,
    ) -> Result<Option<Stock>, AppError> {
        let Some(proof) = device_proof(&self.setup.store, self.setup.account).await? else {
            return Ok(None);
        };
        let known = known.map(|stock| stock.revision);
        let request = StockRequest {
            proof,
            known,
            report,
        };
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: "api/lan-files/contents".to_owned(),
            body: Some(serde_json::to_string(&request).expect("nur Texte, das geht immer")),
        };
        // Ältere Server kennen die Adresse noch nicht. Dann bleibt die Liste leer.
        let Setup { http, session, .. } = &self.setup;
        http.ask(&self.address(), Some(session), request).await
    }

    /// Lädt einen Inhalt ganz. Bricht es ab, bleibt der Anfang für den nächsten Versuch
    /// liegen, aber nie unter dem Namen eines fertigen.
    async fn load(&self, id: Id, size: u64) -> Result<(), Problem> {
        let proof = device_proof(&self.setup.store, self.setup.account)
            .await?
            .ok_or(Problem::Unreachable)?;
        let rest = async |start| {
            let Setup { http, session, .. } = &self.setup;
            let address = self.address();
            let rest = http.rest_of_lan_content(&address, session, &proof, id, start);
            Ok(rest.await?)
        };
        let part = self.folder.part(id);
        let result = fill(&part, size, rest, |_| {}).await;
        // Ein halber Rest macht den Platz nur noch enger.
        if matches!(result, Err(Problem::NoSpace | Problem::Damaged)) {
            let _ = fs::remove_file(&part);
        }
        result?;
        fs::rename(&part, self.folder.whole(id))?;
        // Bleibt es liegen, kommt der Inhalt nur noch einmal.
        let _ = fs::remove_file(self.folder.damaged(id));
        Ok(())
    }
}

/// Der Ordner eines Kontos. Es gibt ihn nur auf dem festgelegten PC.
#[derive(Clone)]
pub struct StockFolder(PathBuf);

impl StockFolder {
    pub fn of(data: &Path, account: Id) -> Self {
        Self(data.join(format!("{PREFIX}{account}")))
    }

    /// Hier liegt ein vollständiger Inhalt, verschlüsselt.
    fn whole(&self, id: Id) -> PathBuf {
        self.0.join(id.to_string())
    }

    fn part(&self, id: Id) -> PathBuf {
        self.0.join(format!("{id}.teil"))
    }

    /// Liegt das hier, muss der vollständige Inhalt neu kommen.
    fn damaged(&self, id: Id) -> PathBuf {
        self.0.join(format!("{id}.defekt"))
    }

    fn load(&self) -> Option<Stock> {
        let text = fs::read_to_string(self.0.join(LIST)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn save(&self, stock: &Stock) -> Result<(), AppError> {
        private_folder(self.0.clone())?;
        let text = serde_json::to_string(stock).expect("nur Texte, das geht immer");
        write_private(&self.0.join(LIST), &text)
    }

    /// Löscht alles, was nicht in `stock` steht, und liefert, was vollständig da ist. Was
    /// sich gerade nicht löschen lässt, kommt beim nächsten Mal dran.
    fn tidy(&self, stock: &Stock) -> BTreeSet<Id> {
        let contents = stock.contents.iter();
        let sizes: BTreeMap<Id, u64> = contents.map(|one| (one.id(), one.size)).collect();
        let mut held = BTreeSet::new();
        let mut damaged = BTreeSet::new();
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or_default();
            let (id, ending) = name.split_once('.').unwrap_or((name, ""));
            let id: Option<Id> = id.parse().ok();
            let wanted = id.and_then(|id| Some((id, *sizes.get(&id)?)));
            match wanted {
                Some(_) if ending == "teil" => {}
                Some((id, _)) if ending == "defekt" => {
                    damaged.insert(id);
                }
                Some((id, size))
                    if ending.is_empty()
                        && entry.metadata().is_ok_and(|found| found.len() == size) =>
                {
                    held.insert(id);
                }
                _ if name == LIST => {}
                _ => {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        &held - &damaged
    }

    fn delete(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Damit gibt der PC sie den Geräten, siehe [`ep_sync::lan_transfer::Contents`].
impl StockFolder {
    pub async fn open(&self, id: Id) -> Option<(File, u64)> {
        let file = File::open(self.whole(id)).await.ok()?;
        let length = file.metadata().await.ok()?.len();
        Some((file, length))
    }

    pub fn suspect(&self, id: Id) {
        if self.whole(id).exists() {
            // Klappt es nicht, meldet es das nächste Gerät wieder.
            let _ = fs::write(self.damaged(id), "");
        }
    }
}

type Loading = Pin<Box<dyn Future<Output = Result<(), Problem>> + Send>>;

/// Kümmert sich um den Ordner. Lädt immer nur einen Inhalt, damit für alles andere Netz
/// bleibt.
struct Keeper {
    shared: Arc<Shared>,
    check: Arc<Notify>,
    /// Was laut Hauptserver hier liegen soll. `None`, solange die App es nicht weiß.
    stock: Option<Stock>,
    held: BTreeSet<Id>,
    loading: Option<(Id, Loading)>,
    /// Diese Inhalte kommen erst später wieder dran.
    paused: BTreeMap<Id, Instant>,
    /// Vorher versucht es die App gar nicht.
    not_before: Option<Instant>,
    retry: Retry,
    is_full: bool,
    /// Der letzte Bericht, auch wenn er nicht ankam.
    reported: Option<StockReport>,
}

impl Keeper {
    fn new(data: &Path, setup: Setup) -> Self {
        let shared = Shared {
            folder: StockFolder::of(data, setup.account),
            setup,
        };
        Self {
            stock: shared.folder.load(),
            shared: Arc::new(shared),
            check: Arc::default(),
            held: BTreeSet::new(),
            loading: None,
            paused: BTreeMap::new(),
            not_before: None,
            retry: Retry::default(),
            is_full: false,
            reported: None,
        }
    }

    async fn run(mut self) {
        let mut status = self.shared.setup.status.clone();
        let check = Arc::clone(&self.check);
        let mut has_ended = false;
        if let Some(stock) = &self.stock {
            self.held = self.shared.folder.tidy(stock);
        }
        loop {
            if !self.shared.may_load() {
                self.loading = None;
            }
            let next_try = self.load_next();
            if self.loading.is_none() && self.shared.may_load() && self.report() != self.reported {
                // Der Admin soll sofort sehen, wenn alles da ist oder etwas nicht passt.
                self.refresh().await;
                continue;
            }
            tokio::select! {
                changed = status.changed(), if !has_ended => has_ended = changed.is_err(),
                () = check.notified() => self.refresh().await,
                () = self.load_on() => {}
                () = wait_until(next_try) => {}
            }
        }
    }

    /// Fragt den Hauptserver, was hier liegen soll, und meldet ihm, was schon da ist.
    async fn refresh(&mut self) {
        self.reported = self.report();
        let shared = Arc::clone(&self.shared);
        let asking = shared.news(self.stock.clone(), self.reported);
        tokio::pin!(asking);
        // Ruhte das Laden so lange, könnte es die Datenbank festhalten, auf die die Frage
        // wartet. Dann ginge es nie weiter.
        let news = loop {
            tokio::select! {
                news = &mut asking => break news,
                () = self.load_on() => {}
            }
        };
        let new = match news {
            News::Chosen(new) => new,
            News::NotChosen => {
                self.loading = None;
                self.stock = None;
                self.held.clear();
                self.reported = None;
                // Klappt es nicht ganz, kommt der Rest beim nächsten Mal dran.
                let _ = self.shared.folder.delete();
                return;
            }
            News::Unknown => return,
        };
        if let Some(new) = new {
            // Klappt es nicht, fragt die App nach einem Neustart noch einmal.
            let _ = self.shared.folder.save(&new);
            self.stock = Some(new);
        }
        let Some(stock) = &self.stock else { return };
        let is_wanted = |id: Id| stock.contents.iter().any(|content| content.id() == id);
        self.loading.take_if(|(id, _)| !is_wanted(*id));
        self.held = self.shared.folder.tidy(stock);
        self.is_full = false;
    }

    /// Lädt weiter. Ohne Inhalt wartet das für immer.
    async fn load_on(&mut self) {
        let Some((id, work)) = &mut self.loading else {
            return pending().await;
        };
        let (id, result) = (*id, work.await);
        self.loading = None;
        self.finished(id, result);
    }

    /// Beginnt mit dem kleinsten Inhalt, der fehlt und noch Platz hat. Sonst sagt der
    /// Wert, wann es sich lohnt, wieder nachzusehen. `None`: erst nach einer Änderung.
    fn load_next(&mut self) -> Option<Instant> {
        let stock = self.stock.as_ref()?;
        if self.loading.is_some() || self.is_full || !self.shared.may_load() {
            return None;
        }
        let now = Instant::now();
        if let Some(until) = self.not_before.filter(|until| *until > now) {
            return Some(until);
        }
        self.paused.retain(|_, until| *until > now);
        let mut missing = stock.contents.iter().filter(|content| {
            let id = content.id();
            !self.held.contains(&id) && !self.paused.contains_key(&id)
        });
        let Some(next) = missing.next() else {
            return self.paused.values().min().copied();
        };
        let (id, size) = (next.id(), next.size);
        let folder = &self.shared.folder;
        let here = fs::metadata(folder.part(id)).map_or(0, |part| part.len());
        let free = fs4::available_space(&folder.0).unwrap_or(0);
        let reserve = self.shared.setup.disk_reserve;
        if free.saturating_sub(size.saturating_sub(here)) < reserve {
            // Alle weiteren sind mindestens so groß.
            self.is_full = true;
            return None;
        }
        let shared = Arc::clone(&self.shared);
        let work = async move { shared.load(id, size).await };
        self.loading = Some((id, Box::pin(work)));
        None
    }

    fn finished(&mut self, id: Id, result: Result<(), Problem>) {
        match result {
            Ok(()) => {
                self.held.insert(id);
                self.retry.reset();
            }
            Err(Problem::Unreachable) => {
                // Zufall, damit nicht alle Geräte im selben Moment fragen.
                let random = getrandom::u32().unwrap_or_default();
                self.not_before = Some(Instant::now() + self.retry.next_pause(random));
            }
            Err(Problem::NoSpace) => self.is_full = true,
            Err(_) => {
                self.paused.insert(id, Instant::now() + LONG_PAUSE);
            }
        }
    }

    fn report(&self) -> Option<StockReport> {
        let mut report = StockReport {
            is_disk_full: self.is_full,
            ..StockReport::default()
        };
        for content in &self.stock.as_ref()?.contents {
            if self.held.contains(&content.id()) {
                report.files += 1;
                report.size += content.size;
            } else {
                report.missing_files += 1;
                report.missing_size += content.size;
            }
        }
        Some(report)
    }
}

/// Löscht die Dateien aller Konten außer `signed_in`.
///
/// Klappt es nicht ganz, holt die App es beim nächsten Start nach.
pub async fn delete_stock_except(data: &Path, signed_in: Option<Id>) {
    let own = signed_in.map(|account| format!("{PREFIX}{account}"));
    for entry in fs::read_dir(data).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or_default();
        if !name.starts_with(PREFIX) || Some(name) == own.as_deref() {
            continue;
        }
        let folder = StockFolder(entry.path());
        for _ in 0..TRIES {
            if folder.delete().is_ok() {
                break;
            }
            sleep(PAUSE).await;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{future::ready, time::Duration};

    use ep_core::{AccountName, DevicePass, PermissionSet, TempServerPc, Term, WallTime};
    use ep_store::MainServer;
    use ep_sync::{
        SecretKey, StockedContent,
        client::{Direct, Link},
    };
    use tempfile::TempDir;
    use tokio::time::timeout;

    use super::*;
    use crate::detour::CurrentWay;

    /// Der Abgleich, solange kein Hauptserver erreichbar ist.
    pub fn offline() -> (watch::Sender<Status>, watch::Receiver<Status>) {
        watch::channel(Status {
            link: Link::Connecting,
            address: String::new(),
            servers: Vec::new(),
            is_provisional: false,
            is_detour: false,
            is_sync_only: false,
            on_second: BTreeSet::new(),
            clock: None,
            revision: 0,
        })
    }

    #[test]
    fn only_complete_wanted_contents_count_and_the_rest_goes() {
        let data = TempDir::new().unwrap();
        let folder = StockFolder(data.path().join("lan"));
        let id = Id::from_u128;
        let contents = (1..=3).map(|number| StockedContent::new(id(number), 4));
        let stock = Stock::new(contents.collect());
        assert_eq!(folder.load(), None);
        folder.save(&stock).unwrap();
        assert_eq!(folder.load(), Some(stock.clone()));

        fs::write(folder.whole(id(1)), b"ganz").unwrap();
        fs::write(folder.whole(id(2)), b"zu").unwrap();
        fs::write(folder.part(id(3)), b"an").unwrap();
        fs::write(folder.whole(id(4)), b"fort").unwrap();
        fs::write(folder.part(id(4)), b"fort").unwrap();
        folder.suspect(id(4));
        assert!(folder.damaged(id(4)).exists());
        assert_eq!(folder.tidy(&stock), [id(1)].into());
        let left = fs::read_dir(&folder.0).unwrap();
        let left: BTreeSet<_> = left.map(|entry| entry.unwrap().path()).collect();
        let expected = [folder.whole(id(1)), folder.part(id(3)), folder.0.join(LIST)];
        assert_eq!(left, expected.into());

        // Beschädigtes bleibt, bis es neu kommt. Was fehlt, kann nicht beschädigt sein.
        folder.suspect(id(1));
        folder.suspect(id(2));
        assert!(folder.tidy(&stock).is_empty());
        assert!(folder.whole(id(1)).exists() && !folder.damaged(id(2)).exists());
    }

    /// Beides liest den Schlüssel des Geräts, und das geht nur der Reihe nach.
    #[tokio::test]
    async fn asking_while_loading_never_blocks() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path().join("test.db")).await.unwrap();
        let server = SecretKey::from_bytes(&[1; 32]);
        let device = device_key(&store).await.unwrap().public().into();
        let pass = DevicePass {
            device,
            account: Id::from_u128(7),
            name: AccountName::new("Alex").unwrap(),
            is_admin: false,
            permissions: PermissionSet::default(),
            in_projects: BTreeMap::new(),
            downloads_everywhere: false,
            issued_at: WallTime::from_unix_millis(1),
            valid_until: WallTime::from_unix_millis(2),
            temp_server: Some(TempServerPc {
                key: device,
                projects: BTreeSet::new(),
            }),
        };
        let pass = SignedPass::sign(&pass, &server);
        let main_server = MainServer {
            public_key: server.public().to_bytes(),
            term: Term::default(),
        };
        store.save_main_server(&main_server).await.unwrap();
        let saving = store.save_device_pass(&pass.content, &pass.signature);
        saving.await.unwrap();

        let (_sender, status) = offline();
        let setup = Setup {
            store: store.clone(),
            account: Id::from_u128(7),
            http: Http::new(CurrentWay::new(Arc::new(Direct))).await.unwrap(),
            session: String::new(),
            status,
            disk_reserve: 0,
        };
        let mut keeper = Keeper::new(data.path(), setup);
        let loading = async move {
            device_key(&store).await.unwrap();
            Ok(())
        };
        keeper.loading = Some((Id::from_u128(1), Box::pin(loading)));
        tokio::select! {
            biased;
            () = keeper.load_on() => panic!("ist schon fertig"),
            () = ready(()) => {}
        }
        let refreshing = timeout(Duration::from_secs(20), keeper.refresh()).await;
        refreshing.expect("das Laden hält die Frage auf");
        assert_eq!(keeper.held, [Id::from_u128(1)].into());
    }

    #[tokio::test]
    async fn signing_out_leaves_nothing_behind() {
        let data = TempDir::new().unwrap();
        let folders = [7, 8].map(|account| {
            let name = format!("{PREFIX}{}", Id::from_u128(account));
            let folder = StockFolder(data.path().join(name));
            folder.save(&Stock::new(Vec::new())).unwrap();
            folder
        });
        fs::write(data.path().join("anderes.json"), "{}").unwrap();
        delete_stock_except(data.path(), Some(Id::from_u128(7))).await;
        assert!(folders[0].load().is_some() && folders[1].load().is_none());
        delete_stock_except(data.path(), None).await;
        assert!(!folders[0].0.exists());
        assert!(data.path().join("anderes.json").exists());
    }
}
