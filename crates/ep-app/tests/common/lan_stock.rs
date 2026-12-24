//! Was der festgelegte PC an Dateien für die Zeit ohne Hauptserver bereithält.

use std::{collections::BTreeMap, fs, path::PathBuf};

use ep_core::{FileNode, ObjectRef};

use super::*;

const SECRET: &str = "Geheime Zeile";

/// Kim hat die Gala mit zwei Dateien angelegt. Alex darf keine Dateien sehen, aber sein
/// Gerät ist der PC.
struct Hall {
    server: TestServer,
    _data: TempDir,
    kim: App,
    alex: App,
    plan: ObjectRef,
}

fn text(length: usize) -> Vec<u8> {
    SECRET.bytes().cycle().take(length).collect()
}

impl Hall {
    async fn new() -> Self {
        let data = TempDir::new().unwrap();
        let server = TestServer::start(data.path(), None).await;
        let cable = Cable::default();
        let kim = App::new(&server.address, &cable, TIMES).await;
        let body = json!({ "code": server.code, "name": "Kim", "password": PASSWORD });
        kim.send("POST", "api/setup", body).await;
        let kim = kim.sign_in("Kim").await;
        let body = json!({ "name": "Alex", "password": PASSWORD });
        kim.send("POST", "api/accounts", body).await;
        let alex = App::new(&server.address, &cable, TIMES).await;
        let alex = alex.sign_in("Alex").await;
        grant(&kim, &alex, &["read_projects"]).await;

        kim.name_project(GALA, "Gala").await;
        let content = kim.upload(&text(1_000)).await.unwrap();
        let plan = kim.enter_file(20, "Geheimer Plan.pdf", content).await;
        let content = kim.upload(&text(200_000)).await.unwrap();
        kim.enter_file(21, "Geheimer Film.mov", content).await;
        choose_pc(&kim, "Alex").await;
        Self {
            server,
            _data: data,
            kim,
            alex,
            plan,
        }
    }

    /// Was der Admin über den PC erfährt.
    async fn shown(&self) -> Json {
        let answer = self.kim.send("GET", "api/temp-server", Json::Null).await;
        let overview: Json = serde_json::from_str(&answer.body.unwrap()).unwrap();
        overview["chosen"]["files"].clone()
    }

    async fn until_shown(&self, wanted: &Json) {
        let mut last = Json::Null;
        let waiting = async {
            loop {
                last = self.shown().await;
                let wanted = wanted.as_object().unwrap();
                if wanted.iter().all(|(name, value)| last[name] == *value) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "{last} statt {wanted}");
    }
}

impl App {
    fn stock_folder(&self) -> PathBuf {
        let folder = format!("lan-dateien-{}", self.account.unwrap());
        self.folder.path().join(folder)
    }

    /// Die vollständigen Inhalte im Ordner.
    fn stock(&self) -> BTreeMap<String, Vec<u8>> {
        let entries = fs::read_dir(self.stock_folder()).into_iter().flatten();
        let files = entries.filter_map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name()?.to_str()?.to_owned();
            // Alles andere hat eine Endung. Es kann gerade verschwinden.
            let is_whole = !name.contains('.');
            is_whole.then(|| Some((name, fs::read(path).ok()?)))?
        });
        files.collect()
    }

    async fn until_stock(&self, what: &str, fits: impl Fn(&BTreeMap<String, Vec<u8>>) -> bool) {
        let waiting = async {
            while !fits(&self.stock()) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        let names: Vec<_> = self.stock().into_keys().collect();
        assert!(
            result.is_ok(),
            "Zu lange gewartet: {what}, da sind {names:?}"
        );
    }

    async fn restart_with_reserve(self, reserve: u64) -> Self {
        drop(self.backend);
        let backend = open_with_reserve(&self.folder, &self.cable, self.times, reserve).await;
        Self { backend, ..self }
    }
}

/// Sucht `secret` in allen Dateien der App.
fn assert_nowhere(folder: &std::path::Path, secret: &str) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_nowhere(&path, secret);
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        let mut parts = bytes.windows(secret.len());
        let is_found = parts.any(|part| part == secret.as_bytes());
        assert!(!is_found, "„{secret}“ steht in {}", path.display());
    }
}

#[tokio::test]
async fn pc_holds_what_its_person_can_neither_read_nor_name() {
    let mut hall = Hall::new().await;
    hall.alex = hall.alex.restart().await;
    hall.alex
        .until_stock("beide", |stock| stock.len() == 2)
        .await;
    let before = hall.alex.stock();
    let size: usize = before.values().map(Vec::len).sum();
    assert!(size > 201_000);
    let all = json!({ "files": 2, "size": size, "missing_files": 0, "is_disk_full": false });
    hall.until_shown(&all).await;
    for secret in [SECRET, "Geheimer Plan", "Geheimer Film"] {
        assert_nowhere(hall.alex.folder.path(), secret);
    }

    // Eine neue Fassung ersetzt die alte, der Rest bleibt.
    let content = hall.kim.upload(b"Neuer Plan").await.unwrap();
    let state = hall.kim.state().await.current;
    let node = FileNode::find(&state, hall.plan).unwrap();
    let actions = node.replace_content(Some(&node), content).unwrap();
    let actions = actions.into_iter().map(|action| (hall.plan, action));
    hall.kim.write(actions.collect()).await;
    hall.kim.until_nothing_waits().await;
    hall.alex = hall.alex.restart().await;
    let is_replaced = |stock: &BTreeMap<String, Vec<u8>>| {
        let same = stock.keys().filter(|id| before.contains_key(*id)).count();
        stock.len() == 2 && same == 1
    };
    hall.alex.until_stock("die neue Fassung", is_replaced).await;

    // Ist ein anderes Gerät der PC, bleibt auf diesem nichts.
    choose_pc(&hall.kim, "Kim").await;
    hall.alex = hall.alex.restart().await;
    let is_gone = async {
        while hall.alex.stock_folder().exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(PATIENCE, is_gone).await.unwrap();
    hall.kim = hall.kim.restart().await;
    hall.kim
        .until_stock("beide bei Kim", |stock| stock.len() == 2)
        .await;
    hall.kim.send("DELETE", "api/session", Json::Null).await;
    assert!(!hall.kim.stock_folder().exists());
    hall.server.stop().await;
}

#[tokio::test]
async fn interrupted_loading_goes_on_where_it_stopped() {
    let mut hall = Hall::new().await;
    hall.alex = hall.alex.restart().await;
    hall.alex
        .until_stock("beide", |stock| stock.len() == 2)
        .await;
    let stock = hall.alex.stock();
    let (id, film) = stock.iter().max_by_key(|(_, bytes)| bytes.len()).unwrap();
    // An dem falschen Byte ist zu sehen, dass der Anfang nicht noch einmal kam.
    let mut half = film[..film.len() / 2].to_vec();
    half[0] ^= 1;
    let mut expected = film.clone();
    expected[0] ^= 1;
    let folder = hall.alex.stock_folder();
    fs::write(folder.join(format!("{id}.teil")), half).unwrap();
    fs::remove_file(folder.join(id)).unwrap();
    hall.alex = hall.alex.restart().await;
    let is_whole = |stock: &BTreeMap<String, Vec<u8>>| stock.get(id) == Some(&expected);
    hall.alex.until_stock("der Rest", is_whole).await;
}

#[tokio::test]
async fn full_disk_is_reported_and_loading_goes_on_later() {
    let mut hall = Hall::new().await;
    hall.alex = hall.alex.restart_with_reserve(u64::MAX).await;
    let full = json!({ "files": 0, "size": 0, "missing_files": 2, "is_disk_full": true });
    hall.until_shown(&full).await;
    assert!(hall.alex.stock().is_empty());

    hall.alex = hall.alex.restart().await;
    let all = json!({ "files": 2, "missing_files": 0, "missing_size": 0, "is_disk_full": false });
    hall.until_shown(&all).await;
    assert_eq!(hall.alex.stock().len(), 2);
}
