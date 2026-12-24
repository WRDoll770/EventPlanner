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
    DeviceProof, PublicKey, Retry, SignedPass, Stock, StockReport, StockRequest,
    client::{Status, device_key, trusted_servers},
};
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
    time::{Instant, sleep},
};

use crate::{
    AppError,
    offline_files::{Problem, fill, may_load, private_folder, wait_until},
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
        let check = Arc::new(Notify::new());
        let shared = Shared {
            folder: Folder(data.join(format!("{PREFIX}{}", setup.account))),
            setup,
        };
        let keeper = Keeper {
            stock: shared.folder.load(),
            shared: Arc::new(shared),
            check: Arc::clone(&check),
            held: BTreeSet::new(),
            loading: None,
            paused: BTreeMap::new(),
            not_before: None,
            retry: Retry::default(),
            is_full: false,
            reported: None,
        };
        Self {
            check,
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
    folder: Folder,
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

impl Shared {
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

    /// `None`, bevor das Gerät einem Hauptserver vertraut.
    async fn proof(&self) -> Result<Option<DeviceProof>, AppError> {
        let store = &self.setup.store;
        let Some(server) = store.main_server().await? else {
            return Ok(None);
        };
        let server = PublicKey::from_bytes(&server.public_key).ok_or(AppError::NoPlanner)?;
        let device = device_key(store).await?;
        Ok(Some(DeviceProof::new(&device, server, self.setup.account)))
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
        let Some(proof) = self.proof().await? else {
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
        let proof = self.proof().await?.ok_or(Problem::Unreachable)?;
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
        Ok(fs::rename(&part, self.folder.whole(id))?)
    }
}

/// Der Ordner eines Kontos. Es gibt ihn nur auf dem festgelegten PC.
struct Folder(PathBuf);

impl Folder {
    fn whole(&self, id: Id) -> PathBuf {
        self.0.join(id.to_string())
    }

    fn part(&self, id: Id) -> PathBuf {
        self.0.join(format!("{id}.teil"))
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
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or_default();
            let (id, is_part) = match name.strip_suffix(".teil") {
                Some(id) => (id, true),
                None => (name, false),
            };
            let id: Option<Id> = id.parse().ok();
            let wanted = id.and_then(|id| Some((id, *sizes.get(&id)?)));
            match wanted {
                Some(_) if is_part => {}
                Some((id, size)) if entry.metadata().is_ok_and(|found| found.len() == size) => {
                    held.insert(id);
                }
                _ if name == LIST => {}
                _ => {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        held
    }

    fn delete(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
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
    async fn run(mut self) {
        let mut status = self.shared.setup.status.clone();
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
                () = self.check.notified() => self.refresh().await,
                result = progress(&mut self.loading) => {
                    if let Some((id, _)) = self.loading.take() {
                        self.finished(id, result);
                    }
                }
                () = wait_until(next_try) => {}
            }
        }
    }

    /// Fragt den Hauptserver, was hier liegen soll, und meldet ihm, was schon da ist.
    async fn refresh(&mut self) {
        self.reported = self.report();
        match self.shared.role().await {
            Ok(Role::Chosen) => {}
            Ok(Role::NotChosen) => {
                self.loading = None;
                self.stock = None;
                self.held.clear();
                self.reported = None;
                // Klappt es nicht ganz, kommt der Rest beim nächsten Mal dran.
                let _ = self.shared.folder.delete();
                return;
            }
            Ok(Role::Unknown) | Err(_) => return,
        }
        if !self.shared.may_load() {
            return;
        }
        let new = self.shared.ask(self.stock.as_ref(), self.reported).await;
        // Ohne Antwort gilt die bisherige Liste weiter.
        let Ok(new) = new else { return };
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

/// Lädt weiter. Ohne Inhalt wartet das für immer.
async fn progress(loading: &mut Option<(Id, Loading)>) -> Result<(), Problem> {
    match loading {
        Some((_, work)) => work.await,
        None => pending().await,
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
        let folder = Folder(entry.path());
        for _ in 0..TRIES {
            if folder.delete().is_ok() {
                break;
            }
            sleep(PAUSE).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use ep_sync::StockedContent;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn only_complete_wanted_contents_count_and_the_rest_goes() {
        let data = TempDir::new().unwrap();
        let folder = Folder(data.path().join("lan"));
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
        assert_eq!(folder.tidy(&stock), [id(1)].into());
        let left = fs::read_dir(&folder.0).unwrap();
        let left: BTreeSet<_> = left.map(|entry| entry.unwrap().path()).collect();
        let expected = [folder.whole(id(1)), folder.part(id(3)), folder.0.join(LIST)];
        assert_eq!(left, expected.into());
    }

    #[tokio::test]
    async fn signing_out_leaves_nothing_behind() {
        let data = TempDir::new().unwrap();
        let folders = [7, 8].map(|account| {
            let name = format!("{PREFIX}{}", Id::from_u128(account));
            let folder = Folder(data.path().join(name));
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
