//! Prüft Backup und Wiederherstellung von außen, mit echten Dateien.

mod common;

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use common::http;
use ep_core::{
    Action, Change, ChangeContent, Field, History, Id, ObjectRef, Timestamp, Value, WallTime,
};
use ep_server::{
    BackupConfig, DataDir, DataDirError,
    backup::{self, BackupError, BackupKey, Backups},
    backup_is_needed,
};
use ep_store::{ContentHash, Delivery, FileLimits, FileStore, Store};
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const LIMITS: FileLimits = FileLimits {
    max_file: 1 << 30,
    max_total: 1 << 40,
};
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn text(id: u128, value: &str) -> Change {
    let device = Id::from_u128(0xa);
    Change {
        content: ChangeContent {
            timestamp: Timestamp::from_parts(WallTime::from_unix_millis(1), 0, device),
            id: Id::from_u128(id),
            author: Id::from_u128(0xc),
            object: ObjectRef {
                project: Id::from_u128(1),
                object: Id::from_u128(id),
            },
            action: Action::Set {
                field: Field::new("title"),
                value: Value::Text(value.into()),
            },
            seen: [].into(),
            seen_decisions: [].into(),
        },
        signature: None,
    }
}

fn put(files: &FileStore, id: u128, content: &[u8]) -> ContentHash {
    let hash = ContentHash::of(content);
    let mut upload = files
        .upload(Id::from_u128(id), hash, content.len() as u64)
        .unwrap();
    upload.write_part(0, content, hash).unwrap();
    upload.finish().unwrap();
    hash
}

/// Ein Server ohne Netz, mit eigenem Datenverzeichnis und Ordner für Backups.
struct Server {
    data: TempDir,
    target: TempDir,
    key: BackupKey,
}

impl Server {
    fn new() -> Self {
        Self {
            data: TempDir::new().unwrap(),
            target: TempDir::new().unwrap(),
            key: BackupKey::generate(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.data.path().join(name)
    }

    fn open_files(&self) -> FileStore {
        FileStore::open(self.path("files"), LIMITS).unwrap()
    }

    async fn open_store(&self) -> Store {
        Store::open(self.path("event-planner.db")).await.unwrap()
    }

    fn backups(&self, files: &FileStore) -> Backups {
        let config = BackupConfig {
            dir: Some(self.target.path().to_owned()),
            key: self.key.clone(),
            time: "02:00".parse().unwrap(),
            keep_days: 14,
        };
        let data = Arc::new(DataDir::lock(self.data.path()).unwrap());
        Backups::new(config, data, files.clone(), CancellationToken::new())
    }

    async fn restore(
        &self,
        backup: &Path,
        key: &BackupKey,
    ) -> Result<Option<PathBuf>, BackupError> {
        let data = DataDir::lock(self.data.path()).unwrap();
        let restored = backup::restore(&data, backup, key, SystemTime::now()).await?;
        Ok(restored.replaced)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ep-server"));
        command
            .env("EP_DATA_DIR", self.data.path())
            .env("EP_LISTEN", "127.0.0.1:0")
            .env("EP_BACKUP_DIR", self.target.path())
            .env("EP_BACKUP_KEY", self.key.expose())
            .env_remove("EP_BACKUP_TIME")
            .env_remove("EP_BACKUP_KEEP_DAYS")
            .env_remove("EP_LOG");
        command
    }

    fn program(&self, arguments: &[&str]) -> Output {
        self.command().args(arguments).output().unwrap()
    }

    fn list(&self) -> Vec<PathBuf> {
        let backups = backup::list(self.target.path()).unwrap();
        backups.into_iter().map(|(_, path)| path).collect()
    }
}

/// Alle Dateien unter `folder` mit Inhalt.
fn tree(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_owned()];
    while let Some(path) = open.pop() {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                let name = path.strip_prefix(folder).unwrap().to_owned();
                // Windows lässt eine gesperrte Datei nicht lesen.
                if !name.ends_with("lock") {
                    found.insert(name, fs::read(path).unwrap());
                }
            }
        }
    }
    found
}

fn clear(folder: &Path) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
}

#[tokio::test]
async fn emptied_server_is_restored_completely() {
    let server = Server::new();
    let (store, files) = (server.open_store().await, server.open_files());
    let confirmed = [text(1, "eins"), text(2, "zwei")];
    let pending = [text(3, "drei")];
    store.save(&confirmed, Delivery::Confirmed).await.unwrap();
    store.save(&pending, Delivery::Pending).await.unwrap();
    let large = vec![7; 300_000];
    let contents: [&[u8]; 3] = [b"", b"Plan", &large];
    for (id, content) in contents.iter().enumerate() {
        put(&files, id as u128, content);
    }
    // Den Schlüssel gibt es noch nicht. Gesichert wird aber auch Unbekanntes.
    fs::create_dir_all(server.path("keys/old")).unwrap();
    fs::write(server.path("keys/server.key"), [1, 2, 3]).unwrap();
    fs::write(server.path("keys/old/server.key"), [4]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let secret = fs::Permissions::from_mode(0o600);
        fs::set_permissions(server.path("keys/server.key"), secret).unwrap();
    }

    let before = store.load().await.unwrap();
    let finished = server.backups(&files).run(SystemTime::now()).await.unwrap();
    assert!(finished.damaged.is_empty());
    assert!(!server.path("backup-temp").exists());
    store.close().await;
    drop(files);
    let mut expected = tree(server.data.path());
    clear(server.data.path());

    let replaced = server.restore(&finished.path, &server.key).await.unwrap();
    assert_eq!(replaced, None);
    let mut restored = tree(server.data.path());
    // Die Datenbank ist neu geschrieben, deshalb zählt dort nur der Inhalt.
    for tree in [&mut expected, &mut restored] {
        assert!(tree.remove(Path::new("event-planner.db")).is_some());
    }
    assert_eq!(restored, expected);
    assert_eq!(restored.len(), 5);

    let store = server.open_store().await;
    assert_eq!(store.load().await.unwrap(), before);
    assert_eq!(store.outbox().await.unwrap(), pending);
    let files = server.open_files();
    for content in contents {
        let stored = files.find(ContentHash::of(content)).unwrap().unwrap();
        assert_eq!(stored.size(), content.len() as u64);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(server.path("keys/server.key")).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_during_changes_is_consistent() {
    let server = Server::new();
    let (store, files) = (server.open_store().await, server.open_files());
    let stop = Arc::new(AtomicBool::new(false));

    let used = Arc::new(Mutex::new(HashSet::new()));
    // Anzahl der Änderungen, die sicher gespeichert sind.
    let saved = Arc::new(AtomicU64::new(0));

    // Speichert erst eine Datei und dann eine Änderung, die sie nennt.
    let writer = tokio::spawn({
        let (store, files) = (store.clone(), files.clone());
        let (stop, used, saved) = (Arc::clone(&stop), Arc::clone(&used), Arc::clone(&saved));
        async move {
            let mut id = 0;
            while !stop.load(Ordering::Relaxed) {
                id += 1;
                let content = format!("Datei {id}");
                let hash = ContentHash::of(content.as_bytes());
                used.lock().unwrap().insert(hash);
                put(&files, id, content.as_bytes());
                let change = text(id, &hash.to_string());
                store.save(&[change], Delivery::Confirmed).await.unwrap();
                saved.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    // Räumt dabei ständig auf.
    let cleaner = tokio::spawn({
        let (files, stop) = (files.clone(), Arc::clone(&stop));
        async move {
            while !stop.load(Ordering::Relaxed) {
                put(&files, u128::MAX, b"Rest");
                let cleanup = files.start_cleanup();
                let used = used.lock().unwrap().clone();
                // Auch das gerade erst Angekommene gilt hier als alt.
                let cutoff = SystemTime::now() + Duration::from_secs(86_400);
                cleanup.remove_unused(&used, cutoff).unwrap();
                tokio::task::yield_now().await;
            }
        }
    });

    let backups = server.backups(&files);
    let mut finished = Vec::new();
    let (start, begin) = (SystemTime::now(), Instant::now());
    let mut number = 0;
    // Es zählen nur Backups, während derer wirklich etwas dazukam. Wie viele
    // Versuche das braucht, hängt vom Rechner ab.
    while finished.len() < 5 {
        assert!(begin.elapsed() < PATIENCE, "Zu selten gleichzeitig");
        number += 1;
        let before = saved.load(Ordering::SeqCst);
        let backup = backups.run(start + Duration::from_secs(number)).await;
        let after = saved.load(Ordering::SeqCst);
        if after > before {
            finished.push((backup.unwrap().path, before, after));
        } else {
            backup.unwrap();
        }
    }
    stop.store(true, Ordering::Relaxed);
    writer.await.unwrap();
    cleaner.await.unwrap();

    for (path, before, after) in finished {
        let copy = Server::new();
        copy.restore(&path, &server.key).await.unwrap();
        let history = copy.open_store().await.load().await.unwrap();
        let files = copy.open_files();
        let count = history.iter().count() as u64;
        // Genau die ersten Änderungen, ohne Lücke, und alle ihre Dateien.
        let expected: History = (1..=u128::from(count))
            .map(|id| {
                let hash = ContentHash::of(format!("Datei {id}").as_bytes());
                assert!(files.find(hash).unwrap().is_some(), "Datei {id} fehlt");
                text(id, &hash.to_string())
            })
            .collect();
        assert_eq!(history, expected);
        // Eine Änderung kann gespeichert, aber noch nicht gezählt sein.
        assert!(
            (before..=after + 1).contains(&count),
            "{before} {count} {after}"
        );
    }
}

#[tokio::test]
async fn unusable_backup_leaves_the_data_untouched() {
    let server = Server::new();
    let (store, files) = (server.open_store().await, server.open_files());
    store
        .save(&[text(1, "alt")], Delivery::Confirmed)
        .await
        .unwrap();
    let good = server.backups(&files).run(SystemTime::now()).await.unwrap();
    store
        .save(&[text(2, "neu")], Delivery::Confirmed)
        .await
        .unwrap();
    store.close().await;
    drop(files);
    let before = tree(server.data.path());

    let bytes = fs::read(&good.path).unwrap();
    let other = TempDir::new().unwrap();
    let broken = other.path().join("broken");
    let mut changed = bytes.clone();
    changed[bytes.len() / 2] ^= 1;
    for content in [&changed[..], &bytes[..bytes.len() - 1], b"", b"Urlaub"] {
        fs::write(&broken, content).unwrap();
        let result = server.restore(&broken, &server.key).await;
        assert!(matches!(result, Err(BackupError::Damaged(_))), "{result:?}");
        assert_eq!(tree(server.data.path()), before);
    }
    let result = server.restore(&good.path, &BackupKey::generate()).await;
    assert!(matches!(result, Err(BackupError::WrongKey)), "{result:?}");
    let result = server
        .restore(&other.path().join("fehlt"), &server.key)
        .await;
    assert!(matches!(result, Err(BackupError::Io { .. })), "{result:?}");
    assert_eq!(tree(server.data.path()), before);

    // Gelingt es, liegen die ersetzten Daten vollständig daneben.
    let replaced = server.restore(&good.path, &server.key).await.unwrap();
    assert_eq!(tree(&replaced.unwrap()), before);
    let history = server.open_store().await.load().await.unwrap();
    assert_eq!(history, [text(1, "alt")].into_iter().collect());
}

#[tokio::test]
async fn interrupted_restore_blocks_the_server_until_it_is_repeated() {
    let server = Server::new();
    let files = server.open_files();
    let store = server.open_store().await;
    store
        .save(&[text(1, "eins")], Delivery::Confirmed)
        .await
        .unwrap();
    store.close().await;
    let good = server.backups(&files).run(SystemTime::now()).await.unwrap();
    drop(files);

    // So sieht es nach einem Absturz mitten im Austausch aus.
    fs::write(server.path("restore-unfinished"), "").unwrap();
    fs::create_dir(server.path("replaced-frueher")).unwrap();
    let database = "event-planner.db";
    fs::rename(server.path(database), server.path("replaced-frueher/x.db")).unwrap();

    let data = DataDir::lock(server.data.path()).unwrap();
    assert!(matches!(
        data.check_complete(),
        Err(DataDirError::UnfinishedRestore)
    ));
    drop(data);
    let output = server.program(&[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("restore"));
    assert!(!server.path(database).exists());

    server.restore(&good.path, &server.key).await.unwrap();
    let data = DataDir::lock(server.data.path()).unwrap();
    data.check_complete().unwrap();
    assert!(server.path("replaced-frueher/x.db").exists());
    let history = server.open_store().await.load().await.unwrap();
    assert_eq!(history, [text(1, "eins")].into_iter().collect());
}

#[tokio::test]
async fn old_backups_go_unless_the_server_has_damaged_files() {
    let server = Server::new();
    let files = server.open_files();
    server.open_store().await.close().await;
    let hash = put(&files, 1, b"Plan");
    let backups = server.backups(&files);
    let now = SystemTime::now();
    let foreign = server.target.path().join("urlaub.tar.age");
    fs::write(&foreign, "").unwrap();
    // Rest eines Absturzes.
    let name = "event-planner-2026-01-01T00-00-00Z.tar.age.partial";
    let partial = server.target.path().join(name);
    fs::write(&partial, "").unwrap();

    for days in [40, 39, 38, 37] {
        backups.run(now - DAY * days).await.unwrap();
    }
    assert!(!partial.exists());
    assert_eq!(server.list().len(), 4);

    // Dieselbe Größe, anderer Inhalt.
    let content = server.path("files/contents").join(hash.to_string());
    fs::write(&content, "Flan").unwrap();
    let finished = backups.run(now - DAY).await.unwrap();
    assert_eq!((finished.damaged, finished.removed), (vec![hash], 0));
    assert_eq!(server.list().len(), 5);

    fs::write(&content, "Plan").unwrap();
    let finished = backups.run(now).await.unwrap();
    assert_eq!((finished.damaged, finished.removed), (vec![], 3));
    assert_eq!(server.list().len(), 3);
    assert_eq!(server.list().last(), Some(&finished.path));
    assert!(foreign.exists());
}

#[tokio::test]
async fn unusable_folders_are_reported() {
    let server = Server::new();
    let files = server.open_files();
    server.open_store().await.close().await;
    let data = Arc::new(DataDir::lock(server.data.path()).unwrap());
    let run = async |dir: PathBuf| {
        let config = BackupConfig {
            dir: Some(dir),
            key: server.key.clone(),
            time: "02:00".parse().unwrap(),
            keep_days: 14,
        };
        let cancel = CancellationToken::new();
        let backups = Backups::new(config, Arc::clone(&data), files.clone(), cancel);
        backups.run(SystemTime::now()).await.unwrap_err()
    };
    let error = run(server.target.path().join("fehlt")).await;
    assert!(matches!(error, BackupError::FolderMissing(_)), "{error}");
    fs::create_dir(server.path("backups")).unwrap();
    for inside in [server.path("backups"), server.path("backups/..")] {
        let error = run(inside).await;
        assert!(matches!(error, BackupError::FolderInsideData(_)), "{error}");
    }
}

#[tokio::test]
async fn backup_before_an_update_does_not_change_the_old_database() {
    let server = Server::new();
    let files = server.open_files();
    let data = DataDir::lock(server.data.path()).unwrap();
    assert!(!backup_is_needed(&data, "2").await.unwrap());

    // Eine leere Datei ist für SQLite eine Datenbank mit Version 0.
    fs::write(server.path("event-planner.db"), "").unwrap();
    fs::write(server.path("server-version"), "1").unwrap();
    assert!(backup_is_needed(&data, "2").await.unwrap());
    // Auch bei gleicher Version, wenn die Datenbank umgebaut würde.
    assert!(backup_is_needed(&data, "1").await.unwrap());
    drop(data);

    server.backups(&files).run(SystemTime::now()).await.unwrap();
    assert_eq!(fs::read(server.path("event-planner.db")).unwrap(), b"");

    server.open_store().await.close().await;
    let data = DataDir::lock(server.data.path()).unwrap();
    assert!(!backup_is_needed(&data, "1").await.unwrap());
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn program_backs_up_before_updates_and_restores() {
    let server = Server::new();
    let start = || {
        let log = fs::File::create(server.target.path().join("log")).unwrap();
        let child = server.command().stdout(log).stderr(Stdio::null()).spawn();
        child.unwrap()
    };
    let version = || fs::read_to_string(server.path("server-version")).unwrap_or_default();

    // Nach dem ersten Start ist gleich ein Backup fällig.
    let mut child = start();
    wait_for("Kein erstes Backup", || server.list().len() == 1);
    let backup = server.list().remove(0);
    let output = server.program(&["restore", backup.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("laufender Server"));
    child.kill().unwrap();
    child.wait().unwrap();
    let current = version();
    assert!(!current.is_empty());

    // Ohne Ordner für das Backup bleibt die alte Version gültig.
    fs::write(server.path("server-version"), "alt").unwrap();
    let output = server
        .command()
        .env("EP_BACKUP_DIR", server.path("fehlt"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Ohne Backup"));
    assert_eq!(version(), "alt");

    // Der Dateiname ist sekundengenau.
    thread::sleep(Duration::from_millis(1100));
    let mut child = start();
    wait_for("Kein Start nach dem Update", || version() == current);
    assert_eq!(server.list().len(), 2);
    child.kill().unwrap();
    child.wait().unwrap();
    let log = fs::read_to_string(server.target.path().join("log")).unwrap();
    assert!(log.contains("Vor dem Update"), "{log}");
    assert!(!log.contains("AGE-SECRET-KEY"), "{log}");

    let output = server.program(&["restore"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains(backup.to_str().unwrap()), "{text}");
    let output = server.program(&["restore", backup.to_str().unwrap()]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("replaced-"), "{text}");
}

/// Das Client-Secret ist nur mit dem Schlüssel neben der Datenbank lesbar. Beide
/// müssen im Backup sein.
#[tokio::test(flavor = "multi_thread")]
async fn login_settings_and_their_secret_are_restored() {
    const SETTINGS: &str = "/api/oidc/settings";
    let server = Server::new();
    let start = || {
        let path = server.target.path().join("log");
        let log = fs::File::create(&path).unwrap();
        let mut command = server.command();
        // Backups macht dieser Test selbst.
        command
            .env_remove("EP_BACKUP_DIR")
            .env_remove("EP_BACKUP_KEY");
        let child = command.stdout(log).stderr(Stdio::null()).spawn();
        (child.unwrap(), path)
    };
    // Das Wort nach `text` in einer Zeile des Protokolls.
    let logged = |path: &Path, text: &str| {
        let mut found = String::new();
        wait_for(text, || {
            let log = fs::read_to_string(path).unwrap();
            let line = log
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'));
            let word = line.filter_map(|line| line.split_once(text)).next();
            let word = word.and_then(|(_, rest)| rest.split_whitespace().next());
            found = word.unwrap_or_default().to_owned();
            !found.is_empty()
        });
        found
    };
    let credentials = json!({ "name": "Kim", "password": "Kabeltrommel-81" });
    let sign_in = async |address| {
        let answer = http(address, "POST", "/api/session", "", &credentials).await;
        assert_eq!(answer.status, 204);
        let (_, cookie) = answer.head.split_once("set-cookie: ").unwrap();
        cookie.split(';').next().unwrap().to_owned()
    };

    let (mut child, log) = start();
    let address = logged(&log, "http://").parse().unwrap();
    let mut setup = credentials.clone();
    setup["code"] = logged(&log, "zweiter Hauptserver: ").into();
    let answer = http(address, "POST", "/api/setup", "", &setup).await;
    assert_eq!(answer.status, 201);
    let settings = json!({
        "issuer": "https://login.example.com",
        "client_id": "event-planner",
        "client_secret": "Seifenblasen-83",
        "redirect_urls": ["https://plan.example.com/api/oidc/callback"],
        "access_role": "planner",
    });
    let cookie = sign_in(address).await;
    let saved = http(address, "PUT", SETTINGS, &cookie, &settings).await;
    assert_eq!(saved.status, 200);
    child.kill().unwrap();
    child.wait().unwrap();

    let files = server.open_files();
    let backup = server.backups(&files).run(SystemTime::now()).await.unwrap();
    drop(files);
    clear(server.data.path());
    server.restore(&backup.path, &server.key).await.unwrap();

    let (mut child, log) = start();
    let address = logged(&log, "http://").parse().unwrap();
    let cookie = sign_in(address).await;
    let restored = http(address, "GET", SETTINGS, &cookie, &json!(null)).await;
    child.kill().unwrap();
    child.wait().unwrap();
    // „Gesetzt“ meldet der Server nur, wenn er das Secret entschlüsseln konnte.
    assert_eq!(restored.body["draft"]["client_secret_is_set"], true);
    assert_eq!(restored.body, saved.body);
}

#[test]
fn program_generates_usable_keys() {
    let server = Server::new();
    let generate = || {
        let output = server.program(&["backup-key"]);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let (first, second) = (generate(), generate());
    assert!(first.parse::<BackupKey>().is_ok());
    assert_ne!(first, second);
}
