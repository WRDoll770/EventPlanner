//! Dateien, die die App für die Zeit ohne Verbindung behält.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use ep_core::ProjectFiles;
use ep_json::{OfflineFile, OfflineFiles, OfflineState};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, tcp::OwnedReadHalf, tcp::OwnedWriteHalf},
};

use super::*;

pub const LIGHT: Id = Id::from_u128(40);
pub const PLAN: Id = Id::from_u128(41);
pub const SHOW: Id = Id::from_u128(42);
const NEW: Id = Id::from_u128(43);
const FILE_RIGHTS: [&str; 4] = [
    "read_projects",
    "read_files",
    "view_all_files",
    "download_files",
];

pub fn in_gala(id: Id) -> ObjectRef {
    FileNode::object(GALA, id)
}

pub fn file_name(text: &str) -> FileName {
    FileName::new(text).unwrap()
}

impl App {
    async fn add_file(&self, id: Id, name: &str, folder: Option<Id>, bytes: &[u8]) {
        let create = FileNode::create_file(&file_name(name), folder, self.upload(bytes).await);
        let actions = create.into_iter().map(|action| (in_gala(id), action));
        self.write(&actions.collect::<Vec<_>>()).await;
    }

    async fn replace_file(&self, id: Id, bytes: &[u8]) {
        let content = self.upload(bytes).await;
        let node = FileNode::find(&self.state().await.current, in_gala(id)).unwrap();
        let actions = node.replace_content(Some(&node), content).unwrap();
        let actions = actions.into_iter().map(|action| (in_gala(id), action));
        self.write(&actions.collect::<Vec<_>>()).await;
    }

    /// Wartet wie die Oberfläche, bis `check` stimmt.
    async fn until_offline(
        &self,
        what: &str,
        check: impl Fn(&OfflineFiles) -> bool,
    ) -> OfflineFiles {
        let waiting = async {
            let mut seen = 0;
            loop {
                let overview = self.backend.offline_files(seen).await.unwrap();
                if check(&overview) {
                    return overview;
                }
                seen = overview.version;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        result.unwrap_or_else(|_| panic!("Zu lange gewartet: {what}"))
    }

    /// Wartet, bis genau diese Dateien in der geltenden Fassung hier liegen.
    async fn until_kept(&self, ids: &[Id]) -> OfflineFiles {
        let is_kept = |overview: &OfflineFiles| {
            let current = overview.files.iter().filter(|file| is_current(file));
            let current: Vec<Id> = current.map(|file| file.object().unwrap().object).collect();
            current == ids && overview.files.len() == ids.len()
        };
        self.until_offline(&format!("{ids:?} liegen hier"), is_kept)
            .await
    }

    fn offline_folder(&self) -> PathBuf {
        let folder = format!("offline-{}", self.account.unwrap());
        self.folder.path().join(folder)
    }

    /// Alles, was neben der Liste im Ordner liegt.
    fn copies(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(self.offline_folder()).unwrap();
        let paths = entries.map(|entry| entry.unwrap().path());
        paths
            .filter(|path| !path.ends_with("dateien.json"))
            .collect()
    }

    async fn until_no_copies(&self) {
        let waiting = async {
            while !self.copies().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "noch da: {:?}", self.copies());
    }

    async fn open_file(&self, id: Id) -> Result<Vec<u8>, AppError> {
        self.backend.file_content(in_gala(id), None).await
    }
}

fn is_current(file: &OfflineFile) -> bool {
    assert!(file.has_copy || file.state != OfflineState::Current);
    file.state == OfflineState::Current
}

/// Das Projekt Gala mit dem Ordner Licht. Darin liegt der Plan, daneben die Show.
async fn gala(folder: &TempDir) -> (TestServer, App) {
    let (server, kim) = server(folder).await;
    let light = FileNode::create_folder(&file_name("Licht"), None);
    let mut actions = vec![project(GALA, "Gala")];
    actions.extend(light.into_iter().map(|action| (in_gala(LIGHT), action)));
    kim.write(&actions).await;
    kim.add_file(PLAN, "Plan.txt", Some(LIGHT), b"Plan").await;
    kim.add_file(SHOW, "Show.txt", None, b"Show").await;
    (server, kim)
}

/// Alex behält den Ordner Licht.
async fn keeper(server: &str, kim: &App) -> App {
    let mut alex = App::with_times(quick()).await;
    alex.backend.connect(Some(server)).await.unwrap();
    alex.sign_in("Alex").await;
    allow(kim, &alex, &FILE_RIGHTS).await;
    alex.until("Alex sieht den Plan und darf ihn laden", async |overview| {
        let Place::SignedIn { permissions, .. } = &overview.place else {
            return false;
        };
        let current = alex.state().await.current;
        permissions.iter().any(|own| own == "download_files")
            && ProjectFiles::from_history(&current, GALA).nodes.len() == 3
    })
    .await;
    alex.backend
        .keep_offline(in_gala(LIGHT), true)
        .await
        .unwrap();
    alex.until_kept(&[PLAN]).await;
    alex
}

#[tokio::test]
async fn kept_folder_stays_current_and_opens_without_the_server() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let alex = keeper(&server.address, &kim).await;
    assert_eq!(alex.copies().len(), 1);

    // Was dazukommt oder sich ändert, holt die App von selbst.
    let mut video: Vec<u8> = (0..3_000_000_u32).map(|at| (at % 251) as u8).collect();
    video[..4].copy_from_slice(b"\x1a\x45\xdf\xa3");
    kim.add_file(NEW, "Probe.webm", Some(LIGHT), &video).await;
    kim.replace_file(PLAN, b"Neuer Plan").await;
    alex.until("die neue Fassung ist bekannt", async |_| {
        let node = FileNode::find(&alex.state().await.current, in_gala(PLAN));
        node.is_some_and(|node| format!("{:?}", node.kind).contains("size: 10"))
    })
    .await;
    // Bis die App den Ordner neu durchgesehen hat, gilt dort noch die alte Fassung.
    let is_new = |kept: &OfflineFiles| kept.used == 3_000_010;
    alex.until_offline("die neue Fassung liegt hier", is_new)
        .await;
    let kept = alex.until_kept(&[PLAN, NEW]).await;
    assert!(kept.is_marked(in_gala(LIGHT)) && !kept.is_marked(in_gala(PLAN)));
    // Die alte Fassung ist weg.
    assert_eq!(alex.copies().len(), 2);

    let address = server.stop().await;
    alex.until_link(Link::Offline).await;
    // Auch nach einem Neustart.
    for alex in [&alex, &alex.restart_offline().await] {
        assert_eq!(alex.open_file(PLAN).await.unwrap(), b"Neuer Plan");
        alex.open_file(SHOW).await.unwrap_err();
        let version = Some(Id::from_u128(99));
        let older = alex.backend.file_content(in_gala(PLAN), version).await;
        older.unwrap_err();
        let downloads = TempDir::new().unwrap();
        let file = in_gala(PLAN);
        let saving = alex
            .backend
            .save_file(file, None, downloads.path(), "a/b.txt");
        let name = saving.await.unwrap();
        assert_eq!(name, "a_b.txt");
        let saved = fs::read(downloads.path().join(name)).unwrap();
        assert_eq!(saved, b"Neuer Plan");

        let address = format!("api/files/content?project={GALA}&entry={NEW}&show=true");
        let play = async |wanted| media_piece(Some(&alex.backend), &address, &range(wanted)).await;
        let piece = play("bytes=2999990-").await;
        assert_eq!(piece.status(), 206);
        assert_eq!(piece.headers()[CONTENT_TYPE], "video/webm");
        assert_eq!(
            piece.headers()[CONTENT_RANGE],
            "bytes 2999990-2999999/3000000"
        );
        assert_eq!(piece.body(), &video[2_999_990..]);
        assert_eq!(play("bytes=0-").await.body(), &video[..1024 * 1024]);
        assert_eq!(play("bytes=3000000-").await.status(), 416);
    }
    drop(address);
}

impl App {
    /// Eine zweite App mit denselben Daten, solange der Server fehlt.
    async fn restart_offline(&self) -> Self {
        let folder = TempDir::new().unwrap();
        copy_folder(self.folder.path(), folder.path());
        Self {
            backend: open(&folder, self.times).await,
            times: self.times,
            account: self.account,
            folder,
        }
    }
}

fn copy_folder(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[tokio::test]
async fn copies_go_when_the_person_no_longer_wants_them() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let alex = keeper(&server.address, &kim).await;
    let keep = async |id, keep| alex.backend.keep_offline(in_gala(id), keep).await.unwrap();
    // Der Ordner behält den Plan weiter.
    keep(PLAN, true).await;
    keep(SHOW, true).await;
    alex.until_kept(&[PLAN, SHOW]).await;
    keep(PLAN, false).await;
    keep(SHOW, false).await;
    alex.until_kept(&[PLAN]).await;
    server.stop().await;
    alex.until_link(Link::Offline).await;
    // Aufräumen geht auch ohne Verbindung.
    keep(LIGHT, false).await;
    alex.until_no_copies().await;
    alex.open_file(PLAN).await.unwrap_err();
}

#[tokio::test]
async fn copies_go_at_the_next_sync_after_losing_the_file() {
    let folder = TempDir::new().unwrap();
    let (mut server, kim) = gala(&folder).await;
    let alex = keeper(&server.address, &kim).await;
    let account = alex.account.unwrap().to_string();
    let permission = |permission: &str, enabled: bool| {
        let body = json!({ "account": account, "permission": permission, "enabled": enabled });
        ("api/accounts/permission", body)
    };
    let blocked = |blocked: bool| {
        let body = json!({ "account": account, "blocked": blocked });
        ("api/accounts/blocked", body)
    };
    for (lose, regain) in [
        // Ohne das sieht Alex die Datei nicht mehr, denn sie ist nicht freigegeben.
        (
            permission("view_all_files", false),
            permission("view_all_files", true),
        ),
        (
            permission("download_files", false),
            permission("download_files", true),
        ),
    ] {
        kim.send("PUT", lose.0, lose.1).await;
        alex.until_no_copies().await;
        assert!(
            alex.backend
                .offline_files(0)
                .await
                .unwrap()
                .files
                .is_empty()
        );
        kim.send("PUT", regain.0, regain.1).await;
        // Gewollt ist der Ordner immer noch.
        alex.until_kept(&[PLAN]).await;
    }

    // Ohne Verbindung bleibt die Kopie, danach ist sie weg.
    let file = in_gala(PLAN);
    let address = server.stop().await;
    alex.until_link(Link::Offline).await;
    kim.write(&[(file, Action::Delete)]).await;
    assert_eq!(alex.open_file(PLAN).await.unwrap(), b"Plan");
    server = TestServer::start(folder.path(), Some(&address)).await;
    alex.until_no_copies().await;
    kim.write(&[(file, Action::Restore)]).await;
    alex.until_kept(&[PLAN]).await;

    // Ein gesperrtes Konto gleicht nie wieder ab. Auch dann bleibt nichts.
    let (path, body) = blocked(true);
    kim.send("PUT", path, body).await;
    alex.until_link(Link::Expired).await;
    alex.until_no_copies().await;
    drop(server);
}

#[tokio::test]
async fn keeping_needs_the_right_to_download() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let alex = alex(&server).await;
    let refused = alex.backend.keep_offline(in_gala(LIGHT), true).await;
    assert!(
        matches!(
            refused,
            Err(AppError::MissingPermission(Permission::DownloadFiles))
        ),
        "{refused:?}"
    );
    let overview = alex.backend.offline_files(0).await.unwrap();
    assert!(overview.marked.is_empty());
    drop(kim);
}

#[tokio::test]
async fn signing_out_deletes_the_copies_but_not_the_choice() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let mut alex = keeper(&server.address, &kim).await;
    let answer = alex.send("DELETE", "api/session", Json::Null).await;
    assert_eq!(answer.status, 204);
    assert_eq!(alex.copies(), Vec::<PathBuf>::new());
    let signed_out = alex.backend.offline_files(0).await;
    assert!(matches!(signed_out, Err(AppError::NotSignedIn)));
    alex.sign_in("Alex").await;
    alex.until_kept(&[PLAN]).await;

    // Meldet sich jemand anderes an, ohne dass sich Alex abgemeldet hat, ebenso.
    let alex_folder = alex.offline_folder();
    alex.sign_in("Kim").await;
    assert_ne!(alex.offline_folder(), alex_folder);
    assert_eq!(fs::read_dir(alex_folder).unwrap().count(), 1);
}

/// Lässt nur so viele Bytes durch, wie der Test erlaubt. Danach kommt nichts mehr an.
pub struct Line {
    pub address: String,
    left: Arc<AtomicU64>,
}

impl Line {
    pub async fn to(server: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let left = Arc::new(AtomicU64::new(u64::MAX));
        let allowed = Arc::clone(&left);
        let server = server.trim_start_matches("http://").to_owned();
        tokio::spawn(async move {
            loop {
                let (app, _) = listener.accept().await.unwrap();
                let Ok(server) = TcpStream::connect(&server).await else {
                    continue;
                };
                let (from_app, to_app) = app.into_split();
                let (from_server, to_server) = server.into_split();
                let allowed = Arc::clone(&allowed);
                tokio::spawn(async move {
                    tokio::select! {
                        () = pass(from_app, to_server, &allowed) => {}
                        () = pass(from_server, to_app, &allowed) => {}
                    }
                });
            }
        });
        Self { address, left }
    }

    pub fn allow(&self, bytes: u64) {
        self.left.store(bytes, Ordering::SeqCst);
    }
}

async fn pass(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, left: &AtomicU64) {
    let mut buffer = vec![0; 16 * 1024];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        let less = |left: u64| left.checked_sub(count as u64);
        let is_allowed = left.try_update(Ordering::SeqCst, Ordering::SeqCst, less);
        if is_allowed.is_err() {
            left.store(0, Ordering::SeqCst);
            return;
        }
        if to.write_all(&buffer[..count]).await.is_err() {
            return;
        }
    }
}

#[tokio::test]
async fn interrupted_copy_is_never_complete_and_goes_on_where_it_stopped() {
    const SIZE: usize = 12_000_000;
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let line = Line::to(&server.address).await;
    let alex = keeper(&line.address, &kim).await;
    let before = server.file_bytes.load(Ordering::SeqCst);
    let film: Vec<u8> = (0..SIZE).map(|at| (at % 253) as u8).collect();
    line.allow(5_000_000);
    kim.add_file(NEW, "Film.bin", Some(LIGHT), &film).await;
    let overview = alex.until_offline("Pause", |overview| {
        let mut files = overview.files.iter();
        files.any(|file| file.state == OfflineState::Waiting)
    });
    let overview = overview.await;
    let film_state = overview
        .files
        .iter()
        .find(|file| !is_current(file))
        .unwrap();
    assert!(!film_state.has_copy);
    assert_eq!(overview.used, 4);
    alex.open_file(NEW).await.unwrap_err();
    // Auch ein Neustart macht daraus keine fertige Datei.
    let again = alex.restart_offline().await;
    again.open_file(NEW).await.unwrap_err();
    assert_eq!(again.open_file(PLAN).await.unwrap(), b"Plan");
    drop(again);

    line.allow(u64::MAX);
    alex.until_kept(&[PLAN, NEW]).await;
    assert!(alex.open_file(NEW).await.unwrap() == film);
    let loaded = server.file_bytes.load(Ordering::SeqCst) - before;
    // Einmal ganz angefragt und danach nur noch der Rest. Dazu kommt der Vergleich oben.
    let rest = loaded - 2 * SIZE as u64;
    assert!((1..SIZE as u64).contains(&rest), "{rest} Bytes");
}

#[tokio::test]
async fn damaged_beginning_is_noticed_and_loaded_again() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let alex = keeper(&server.address, &kim).await;
    let hash = blake3::hash(b"Show");
    fs::write(alex.offline_folder().join(format!("{hash}.teil")), b"Sx").unwrap();
    alex.backend
        .keep_offline(in_gala(SHOW), true)
        .await
        .unwrap();
    alex.until_kept(&[PLAN, SHOW]).await;
    let copy = alex.offline_folder().join(hash.to_string());
    assert_eq!(fs::read(copy).unwrap(), b"Show");
}

/// `/dev/full` ist eine Festplatte ohne freien Platz.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn full_disk_leaves_nothing_that_counts_as_complete() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = gala(&folder).await;
    let alex = keeper(&server.address, &kim).await;
    let hash = blake3::hash(b"Show");
    let part = alex.offline_folder().join(format!("{hash}.teil"));
    std::os::unix::fs::symlink("/dev/full", &part).unwrap();
    alex.backend
        .keep_offline(in_gala(SHOW), true)
        .await
        .unwrap();
    let has_failed = |file: &OfflineFile| matches!(&file.state, OfflineState::Failed(text) if text.contains("zu wenig Platz"));
    let overview = alex.until_offline("der Platz fehlt", |overview| {
        overview.files.iter().any(has_failed)
    });
    let overview = overview.await;
    let show = overview.files.iter().find(|file| has_failed(file)).unwrap();
    assert!(!show.has_copy);
    // Der Rest macht die Festplatte nicht noch voller.
    assert_eq!(alex.copies().len(), 1);

    // Inzwischen ist wieder Platz.
    alex.backend
        .keep_offline(in_gala(SHOW), false)
        .await
        .unwrap();
    alex.until_kept(&[PLAN]).await;
    alex.backend
        .keep_offline(in_gala(SHOW), true)
        .await
        .unwrap();
    alex.until_kept(&[PLAN, SHOW]).await;
}
