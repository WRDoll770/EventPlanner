//! Was der festgelegte PC an Dateien für die Zeit ohne Hauptserver bereithält.

#[path = "lan_library.rs"]
mod library;

use std::{collections::BTreeMap, fs, path::PathBuf};

use axum::http::{HeaderMap, header::RANGE};
use ep_app::media_piece;
use ep_core::{
    Action, Attachment, ChatMessage, ChatTarget, FileContent, FileName, FileNode, NodeKind,
    ObjectRef,
};
use ep_sync::lan_transfer::LoadError;

use super::*;

const SECRET: &str = "Geheime Zeile";

/// Kim hat die Gala mit zwei Dateien angelegt. Alex darf keine Dateien sehen, aber sein
/// Gerät ist der PC.
struct Hall {
    server: TestServer,
    data: TempDir,
    kim: App,
    alex: App,
    plan: ObjectRef,
}

fn text(length: usize) -> Vec<u8> {
    SECRET.bytes().cycle().take(length).collect()
}

/// Gleich lang wie [`text`], beginnt aber wie eine PDF-Datei. Sonst dürfte nur sehen, wer
/// herunterladen darf.
fn pdf() -> Vec<u8> {
    let mut content = text(1_000);
    content[..5].copy_from_slice(b"%PDF-");
    content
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
        let content = kim.upload(&pdf()).await.unwrap();
        let plan = kim.enter_file(20, "Geheimer Plan.pdf", content).await;
        let content = kim.upload(&text(200_000)).await.unwrap();
        kim.enter_file(21, "Geheimer Film.mov", content).await;
        choose_pc(&kim, "Alex").await;
        Self {
            server,
            data,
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
        // Darin steht nur, wo SQLite was findet, und Windows sperrt sie.
        if path.to_string_lossy().ends_with("-shm") {
            continue;
        }
        // Hält die Ablage geöffnet. Auch sie lässt sich unter Windows nicht lesen.
        if path.ends_with("lock") {
            assert_eq!(fs::metadata(&path).unwrap().len(), 0);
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

const ALL_FILES: [&str; 4] = [
    "read_projects",
    "read_files",
    "view_all_files",
    "download_files",
];

impl App {
    /// Wartet auf eine Dateiliste mit so vielen Inhalten.
    async fn until_list(&self, wanted: usize) {
        let folder = format!("dateilisten-{}", self.account.unwrap());
        let file = self.folder.path().join(folder).join(format!("{GALA}.json"));
        let count = || {
            let list: Json = serde_json::from_str(&fs::read_to_string(&file).ok()?).ok()?;
            Some(list["keys"].as_array()?.len())
        };
        let waiting = async {
            while count() != Some(wanted) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "{:?} statt {wanted} Inhalte", count());
    }

    /// Projekte, deren Dateien laut Oberfläche gerade vom temporären Server kommen.
    async fn shared_files(&self) -> Vec<String> {
        let Place::SignedIn { temp_server, .. } = self.backend.overview(0).await.place else {
            panic!("nicht angemeldet");
        };
        temp_server.files
    }

    async fn read(&self, file: ObjectRef) -> Result<Vec<u8>, AppError> {
        self.backend.file_content(file, None).await
    }

    /// Fragt wie der Player nach einem Stück.
    async fn play(&self, file: ObjectRef, range: &str) -> (u16, Vec<u8>) {
        let ObjectRef { project, object } = file;
        let address = format!("/api/files/content?project={project}&entry={object}");
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, range.parse().unwrap());
        let answer = media_piece(Some(&self.backend), &address, &headers).await;
        (answer.status().as_u16(), answer.into_body())
    }
}

/// Alex ist der PC und darf keine Dateien sehen. Kim und Zoe laden trotzdem alles von
/// ihm, Max darf nur ansehen.
#[tokio::test]
async fn files_come_from_a_pc_that_cannot_read_them() {
    let Hall {
        server,
        data,
        kim,
        alex,
        plan,
    } = Hall::new().await;
    let song = [&b"ID3"[..], &text(200_000)].concat();
    let content = kim.upload(&song).await.unwrap();
    let track = kim.enter_file(22, "Geheimes Lied.mp3", content).await;
    let content = kim.upload(b"Geheimes Archiv").await.unwrap();
    let archive = kim.enter_file(23, "Geheimes Archiv.zip", content).await;
    let mut guests = Vec::new();
    for (name, rights) in [("Zoe", &ALL_FILES[..]), ("Max", &ALL_FILES[..3])] {
        let body = json!({ "name": name, "password": PASSWORD });
        kim.send("POST", "api/accounts", body).await;
        let guest = App::new(&server.address, &alex.cable, TIMES).await;
        let guest = guest.sign_in(name).await;
        grant(&kim, &guest, rights).await;
        guests.push(guest);
    }
    let max = guests.pop().unwrap().restart().await;
    let zoe = guests.pop().unwrap().restart().await;
    let (alex, kim) = (alex.restart().await, kim.restart().await);
    alex.until_stock("alles", |stock| stock.len() == 4).await;
    for app in [&kim, &zoe] {
        app.until_list(4).await;
    }
    max.until_list(2).await;
    for app in [&alex, &kim, &zoe, &max] {
        app.until_online().await;
        app.until_pass_names_a_pc().await;
    }
    for app in [&zoe, &max] {
        let has_all = async |_: &Overview| {
            let state = app.state().await.current;
            [plan, track, archive].into_iter().all(|file| {
                let node = FileNode::find(&state, file);
                node.is_some_and(|node| !node.name.is_empty())
            })
        };
        app.until("alle Dateien", has_all).await;
    }
    assert!(zoe.shared_files().await.is_empty());

    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&kim, &zoe, &max] {
        alex.accept(guest).await;
        assert_eq!(guest.shared_files().await, [GALA.to_string()]);
    }
    for app in [&kim, &zoe, &max] {
        assert_eq!(app.read(plan).await.unwrap(), pdf());
        let (status, piece) = app.play(track, "bytes=65530-65545").await;
        assert_eq!((status, &piece[..]), (206, &song[65_530..=65_545]));
        assert_eq!(app.play(track, "bytes=200003-").await.0, 416);
    }
    let downloads = TempDir::new().unwrap();
    let saving = zoe
        .backend
        .save_file(archive, None, downloads.path(), "Archiv.zip");
    let saved = downloads.path().join(saving.await.unwrap());
    assert_eq!(fs::read(saved).unwrap(), b"Geheimes Archiv");

    // Ohne „Dateien herunterladen“ geht nur, was der Event Planner selbst zeigt.
    let refused = max.read(archive).await;
    assert!(matches!(refused, Err(AppError::Lan(_))), "{refused:?}");
    let saving = max
        .backend
        .save_file(plan, None, downloads.path(), "Plan.pdf");
    let refused = saving.await;
    assert!(
        matches!(refused, Err(AppError::MissingPermission(_))),
        "{refused:?}"
    );
    assert!(alex.shared_files().await.is_empty());
    alex.read(plan).await.unwrap_err();

    // Was am PC beschädigt ist, kommt nicht als echte Datei an.
    let good = alex.stock();
    for name in good.keys() {
        let file = alex.stock_folder().join(name);
        let mut bytes = fs::read(&file).unwrap();
        bytes[0] ^= 1;
        fs::write(&file, bytes).unwrap();
    }
    zoe.read(plan).await.unwrap_err();
    let saving = zoe
        .backend
        .save_file(archive, None, downloads.path(), "Kaputt.zip");
    saving.await.unwrap_err();
    assert_eq!(fs::read_dir(downloads.path()).unwrap().count(), 1);

    // Wer rausfliegt, bekommt nichts mehr.
    alex.backend.kick_all_devices().await.unwrap();
    kim.read(plan).await.unwrap_err();

    // Was Zoe beschädigt fand, holt der PC neu, sobald der Hauptserver wieder da ist.
    let _server = TestServer::start(data.path(), Some(&address)).await;
    let healed = |stock: &BTreeMap<String, Vec<u8>>| {
        let good = good
            .iter()
            .filter(|(id, bytes)| stock.get(*id) == Some(*bytes));
        good.count() == 2
    };
    alex.until_stock("Plan und Archiv neu", healed).await;

    // Nach dem Abmelden bleibt keine Liste auf dem Gerät.
    let lists = |app: &App| {
        let folder = format!("dateilisten-{}", app.account.unwrap());
        app.folder.path().join(folder)
    };
    assert!(lists(&zoe).exists());
    zoe.send("DELETE", "api/session", Json::Null).await;
    assert!(!lists(&zoe).exists());
}

/// Kim ist selbst der PC und öffnet ihre Dateien aus dem verschlüsselten Ordner. Alex
/// behält den Plan und bekommt die Kopie auch ohne Hauptserver.
#[tokio::test]
async fn pc_opens_its_own_files_and_kept_copies_stay_current() {
    let Hall {
        server,
        data: _data,
        kim,
        alex,
        plan,
    } = Hall::new().await;
    choose_pc(&kim, "Kim").await;
    grant(&kim, &alex, &ALL_FILES[1..]).await;
    let kim = kim.restart().await;
    kim.until_stock("beide", |stock| stock.len() == 2).await;
    kim.until_list(2).await;
    let alex = alex.restart().await;
    alex.until_list(2).await;
    alex.until_pass_names_a_pc().await;
    let sees_plan = async |_: &Overview| {
        FileNode::find(&alex.state().await.current, plan).is_some_and(|node| !node.name.is_empty())
    };
    alex.until("den Plan", sees_plan).await;
    server.stop().await;
    kim.until_status(TempServerState::Hosting).await;
    assert_eq!(kim.shared_files().await, [GALA.to_string()]);
    assert_eq!(kim.read(plan).await.unwrap(), pdf());

    kim.accept(&alex).await;
    alex.backend.keep_offline(plan, true).await.unwrap();
    let waiting = async {
        let mut seen = 0;
        loop {
            let overview = alex.backend.offline_files(seen).await.unwrap();
            if overview.files.iter().any(|file| file.has_copy) {
                return;
            }
            seen = overview.version;
        }
    };
    tokio::time::timeout(PATIENCE, waiting).await.unwrap();
    // Mit der Kopie geht es auch ganz ohne PC.
    kim.backend.kick_all_devices().await.unwrap();
    assert_eq!(alex.read(plan).await.unwrap(), pdf());
}

impl App {
    /// Nimmt eine Datei ohne Hauptserver auf, so wie die Oberfläche.
    async fn add_here(&self, bytes: &[u8]) -> FileContent {
        let content = FileContent {
            hash: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        };
        let added = self.backend.add_file_part(content, 0, bytes.to_vec()).await;
        assert_eq!(added.unwrap(), content.size);
        content
    }

    async fn add_new(&self, id: u128, name: &str, bytes: &[u8]) -> ObjectRef {
        let content = self.add_here(bytes).await;
        let file = FileNode::object(GALA, Id::from_u128(id));
        let create = FileNode::create_file(&FileName::new(name).unwrap(), None, content);
        self.create(file, create).await;
        file
    }

    async fn replace(&self, file: ObjectRef, bytes: &[u8]) {
        let content = self.add_here(bytes).await;
        let node = FileNode::find(&self.state().await.current, file).unwrap();
        let actions = node.replace_content(Some(&node), content).unwrap();
        let actions = actions.into_iter().map(|action| (file, action));
        self.write(actions.collect()).await;
    }

    async fn until_file(&self, file: ObjectRef, name: &str, bytes: &[u8]) {
        let hash = *blake3::hash(bytes).as_bytes();
        let is_here = async |_: &Overview| {
            let node = FileNode::find(&self.state().await.current, file);
            node.is_some_and(|node| {
                let is_current =
                    matches!(node.kind, NodeKind::File(Some(content)) if content.hash == hash);
                node.name == name && is_current
            })
        };
        self.until(name, is_here).await;
    }

    async fn until_gone(&self, file: ObjectRef) {
        let is_gone =
            async |_: &Overview| FileNode::find(&self.state().await.current, file).is_none();
        self.until("gelöscht", is_gone).await;
    }

    /// Wartet, bis die Oberfläche neue Dateien anbietet.
    async fn until_takes_new_files(&self) {
        let takes = async |overview: &Overview| match &overview.place {
            Place::SignedIn { temp_server, .. } => temp_server.new_files == [GALA.to_string()],
            _ => false,
        };
        self.until("neue Dateien", takes).await;
    }

    fn new_files(&self) -> Vec<Vec<u8>> {
        let folder = format!("neue-dateien-{}", self.account.unwrap());
        let mut found = Vec::new();
        let mut folders = vec![self.folder.path().join(folder).join("contents")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    found.extend(fs::read(entry.path()));
                }
            }
        }
        found
    }
}

/// Zoe fügt hinzu, Kim ändert, Max darf nur ansehen, Eva und Alex am PC gar nichts sehen.
/// Danach hat der Hauptserver alles, auch wenn Zoe die App dazwischen schließt.
#[tokio::test]
async fn new_files_pass_a_pc_whose_person_sees_nothing_of_them() {
    let Hall {
        server,
        data,
        kim,
        alex,
        plan,
    } = Hall::new().await;
    let may_write = [&ALL_FILES[..], &["write_files"]].concat();
    let mut guests = Vec::new();
    for (name, rights) in [
        ("Zoe", &may_write[..]),
        ("Max", &ALL_FILES[..3]),
        ("Eva", &ALL_FILES[..1]),
    ] {
        let body = json!({ "name": name, "password": PASSWORD });
        kim.send("POST", "api/accounts", body).await;
        let guest = App::new(&server.address, &alex.cable, TIMES).await;
        let guest = guest.sign_in(name).await;
        grant(&kim, &guest, rights).await;
        guests.push(guest);
    }
    let eva = guests.pop().unwrap().restart().await;
    let max = guests.pop().unwrap().restart().await;
    let zoe = guests.pop().unwrap().restart().await;
    let (alex, kim) = (alex.restart().await, kim.restart().await);
    alex.until_stock("alles", |stock| stock.len() == 2).await;
    for (app, wanted) in [(&kim, 2), (&zoe, 2), (&max, 1)] {
        app.until_list(wanted).await;
    }
    for app in [&kim, &zoe, &max, &eva, &alex] {
        app.until_online().await;
        app.until_pass_names_a_pc().await;
    }
    for app in [&zoe, &max] {
        app.until_file(plan, "Geheimer Plan.pdf", &pdf()).await;
    }

    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&kim, &zoe, &max, &eva] {
        alex.accept(guest).await;
    }
    zoe.until_takes_new_files().await;
    let song = [&b"ID3"[..], &text(200_000)].concat();
    let new = zoe.add_new(30, "Geheimes Lied neu.mp3", &song).await;
    let zip = zoe
        .add_new(31, "Geheime Pulte.zip", b"Geheime Zeile A")
        .await;
    let disguised = zoe
        .add_new(32, "Geheimer Trick.pdf", b"Geheime Zeile B")
        .await;
    for app in [&kim, &max] {
        app.until_file(new, "Geheimes Lied neu.mp3", &song).await;
        app.until_file(zip, "Geheime Pulte.zip", b"Geheime Zeile A")
            .await;
        app.until_file(disguised, "Geheimer Trick.pdf", b"Geheime Zeile B")
            .await;
        assert_eq!(app.read(new).await.unwrap(), song);
    }
    assert_eq!(kim.read(zip).await.unwrap(), b"Geheime Zeile A");
    let (status, piece) = max.play(new, "bytes=65530-65545").await;
    assert_eq!((status, &piece[..]), (206, &song[65_530..=65_545]));
    for file in [zip, disguised] {
        let refused = max.read(file).await;
        assert!(matches!(refused, Err(AppError::Lan(_))), "{refused:?}");
    }
    let downloads = TempDir::new().unwrap();
    let saving = max
        .backend
        .save_file(new, None, downloads.path(), "Lied.mp3");
    let refused = saving.await;
    assert!(
        matches!(refused, Err(AppError::MissingPermission(_))),
        "{refused:?}"
    );

    let changed = [&pdf()[..], b"Zwei"].concat();
    kim.replace(plan, &changed).await;
    zoe.until_file(plan, "Geheimer Plan.pdf", &changed).await;
    assert_eq!(zoe.read(plan).await.unwrap(), changed);
    kim.write(vec![(disguised, Action::Delete)]).await;
    zoe.until_gone(disguised).await;

    // Was danach kommt, haben Eva und Alex schon. Trotzdem wissen sie von keiner Datei.
    kim.name_project(GALA, "Gala 2").await;
    for app in [&eva, &alex] {
        app.until_names(&["Gala 2"]).await;
        let state = format!("{:?}", app.state().await.history);
        assert!(!state.contains("Geheim"), "{state}");
        for file in [new, zip, disguised, plan] {
            app.read(file).await.unwrap_err();
        }
        let state = app.state().await;
        let mut objects = state.history.iter().map(|(change, _)| change.object);
        assert!(!objects.any(|object| [new, zip, disguised].contains(&object)));
    }
    let eva_has = eva.store().await.load().await.unwrap();
    assert!(!format!("{eva_has:?}").contains("Geheim"));
    assert!(eva.new_files().is_empty());
    assert_eq!(alex.new_files().len(), 4);

    let zoe = zoe.restart().await;
    let _server = TestServer::start(data.path(), Some(&address)).await;
    for app in [&zoe, &kim] {
        app.until_online().await;
        app.until_nothing_waits().await;
        assert_eq!(app.store().await.refused().await.unwrap(), []);
    }
    for app in [&zoe, &kim] {
        app.until_file(plan, "Geheimer Plan.pdf", &changed).await;
        assert_eq!(app.read(plan).await.unwrap(), changed);
        assert_eq!(app.read(new).await.unwrap(), song);
        assert_eq!(app.read(zip).await.unwrap(), b"Geheime Zeile A");
    }
    let is_clean = async {
        while !(zoe.new_files().is_empty() && alex.new_files().is_empty()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(PATIENCE, is_clean).await.unwrap();
}

impl App {
    /// Schreibt in den Chat der Gala, so wie die Oberfläche: erst die Dateien, dann die
    /// Nachricht.
    async fn send_files(&self, id: u128, files: &[(&str, &[u8])]) -> Id {
        self.send_files_to(ChatTarget::Project(GALA), id, files)
            .await
    }

    async fn send_files_to(&self, target: ChatTarget, id: u128, files: &[(&str, &[u8])]) -> Id {
        let mut attachments = Vec::new();
        for (name, bytes) in files {
            attachments.push(Attachment {
                name: FileName::new(name).unwrap(),
                content: self.add_here(bytes).await,
                voice: None,
            });
        }
        let id = Id::from_u128(id);
        let action = ChatMessage::create(target, "", &attachments).unwrap();
        self.create(ChatMessage::object(id), vec![action]).await;
        id
    }

    async fn has_message(&self, id: Id) -> bool {
        ChatMessage::find(&self.state().await.current, id).is_some()
    }

    async fn until_message(&self, id: Id) {
        self.until("Nachricht", async |_: &Overview| self.has_message(id).await)
            .await;
    }

    async fn until_takes_chat_files(&self) {
        let takes = async |overview: &Overview| match &overview.place {
            Place::SignedIn { temp_server, .. } => temp_server.chat_files == [GALA.to_string()],
            _ => false,
        };
        self.until("Dateien im Chat", takes).await;
    }

    async fn until_new_files(&self, number: usize) {
        let waiting = async {
            while self.new_files().len() != number {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "{} statt {number}", self.new_files().len());
    }
}

const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\nGeheimes Bild";

/// Eine Halle mit Alex am PC, der den Chat nicht lesen darf, und mit Zoe, die alles darf.
/// Max darf nichts herunterladen, und Eva schreibt nur.
async fn chat_hall(reserve: u64) -> (Hall, [App; 3]) {
    let guests = [
        (
            "Zoe",
            &["read_projects", "read_chat", "write_chat", "download_files"][..],
        ),
        ("Max", &["read_projects", "read_chat"]),
        ("Eva", &["read_projects", "write_chat", "download_files"]),
    ];
    Hall::new().await.with_guests(guests, reserve).await
}

impl Hall {
    /// Danach kennen alle ihre Rechte und den PC.
    async fn with_guests<const N: usize>(
        mut self,
        guests: [(&str, &[&str]); N],
        reserve: u64,
    ) -> (Self, [App; N]) {
        let mut apps = Vec::new();
        for (name, rights) in guests {
            let body = json!({ "name": name, "password": PASSWORD });
            self.kim.send("POST", "api/accounts", body).await;
            let guest = App::new(&self.server.address, &self.alex.cable, TIMES).await;
            let guest = guest.sign_in(name).await;
            grant(&self.kim, &guest, rights).await;
            apps.push(guest.restart().await);
        }
        self.alex = self.alex.restart_with_reserve(reserve).await;
        self.kim = self.kim.restart().await;
        for app in apps.iter().chain([&self.alex, &self.kim]) {
            app.until_online().await;
            app.until_pass_names_a_pc().await;
        }
        (self, apps.try_into().ok().unwrap())
    }
}

/// Danach steht jede Nachricht genau einmal am Hauptserver, und der PC hat keine Kopie mehr.
#[tokio::test]
async fn files_in_the_chat_pass_a_pc_whose_person_must_not_read_it() {
    let (hall, [zoe, max, eva]) = chat_hall(0).await;
    let Hall {
        server,
        data,
        kim,
        alex,
        ..
    } = hall;
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &max, &eva, &kim] {
        alex.accept(guest).await;
        guest.until_takes_chat_files().await;
    }
    let song = [&b"ID3"[..], &text(200_000)].concat();
    let files = [
        ("Bild.png", PICTURE),
        ("Pulte.zip", b"Geheime Zeile A"),
        ("Trick.png", b"Geheime Zeile B"),
        ("Lied.mp3", &song[..]),
    ];
    let message = zoe.send_files(40, &files).await;
    for app in [&max, &kim, &zoe] {
        app.until_message(message).await;
        assert_eq!(app.backend.attachment(message, 0).await.unwrap(), PICTURE);
    }
    let downloads = TempDir::new().unwrap();
    let save = async |app: &App, number, name: &str| {
        let saving = app
            .backend
            .save_attachment(message, number, downloads.path(), name);
        saving
            .await
            .map(|name| fs::read(downloads.path().join(name)).unwrap())
    };
    assert_eq!(save(&kim, 1, "Pulte.zip").await.unwrap(), files[1].1);
    let refused = save(&max, 0, "Bild.png").await;
    assert!(
        matches!(refused, Err(AppError::MissingPermission(_))),
        "{refused:?}"
    );
    for number in [1, 2] {
        let refused = max.backend.attachment(message, number).await;
        assert!(matches!(refused, Err(AppError::Lan(_))), "{refused:?}");
    }
    let request = [(RANGE, "bytes=65530-65545".parse().unwrap())];
    let request: HeaderMap = request.into_iter().collect();
    let song_address = format!("api/chat/content?message={message}&attachment=3");
    let answer = media_piece(Some(&max.backend), &song_address, &request).await;
    assert_eq!(answer.status(), 206);
    assert_eq!(answer.body(), &song[65_530..=65_545]);

    // Wer nur schreiben darf, bekommt nichts, und Alex am PC auch nicht.
    let from_eva = eva.send_files(41, &[("Von Eva.png", PICTURE)]).await;
    max.until_message(from_eva).await;
    assert!(!eva.has_message(message).await);
    for (app, message) in [(&eva, message), (&alex, message), (&alex, from_eva)] {
        app.backend.attachment(message, 0).await.unwrap_err();
    }

    // Zu einer gelöschten Nachricht bleibt auf dem PC nichts liegen. Dieselbe Datei kommt
    // danach trotzdem wieder an.
    alex.until_new_files(4).await;
    let text = &[("Text.txt", &b"Doch nicht"[..])];
    let wrong = zoe.send_files(42, text).await;
    max.until_message(wrong).await;
    zoe.write(vec![(ChatMessage::object(wrong), Action::Delete)])
        .await;
    alex.until_new_files(4).await;
    max.until("gelöscht", async |_: &Overview| {
        !max.has_message(wrong).await
    })
    .await;
    let again = zoe.send_files(43, text).await;
    max.until_message(again).await;
    assert_eq!(max.backend.attachment(again, 0).await.unwrap(), text[0].1);

    // Kims Löschung kommt vielleicht vor Zoes Nachricht am Hauptserver an.
    let removed = zoe.send_files(45, &[("Weg.txt", b"Kommt weg")]).await;
    kim.until_message(removed).await;
    kim.write(vec![(ChatMessage::object(removed), Action::Delete)])
        .await;

    // Zoe schließt die App mittendrin.
    let last = zoe.send_files(44, &[("Letztes.mp3", &song[..9_000])]).await;
    let zoe = zoe.restart().await;
    max.until_message(last).await;

    let _server = TestServer::start(data.path(), Some(&address)).await;
    for app in [&zoe, &eva, &kim] {
        app.until_online().await;
        app.until_nothing_waits().await;
        assert_eq!(app.store().await.refused().await.unwrap(), []);
    }
    for id in [message, from_eva, again, last] {
        kim.until_message(id).await;
    }
    let state = kim.state().await;
    assert_eq!(ChatMessage::all(&state.current).len(), 4);
    assert_eq!(kim.backend.attachment(message, 0).await.unwrap(), PICTURE);
    assert_eq!(
        kim.backend.attachment(last, 0).await.unwrap(),
        song[..9_000]
    );
    for app in [&zoe, &eva, &alex] {
        app.until_new_files(0).await;
    }
}

/// Ist auf dem PC kein Platz, wartet die Nachricht, und die App sagt den Grund.
#[tokio::test]
async fn a_message_waits_when_the_disk_of_the_pc_is_full() {
    let (hall, [zoe, max, _eva]) = chat_hall(u64::MAX).await;
    let Hall {
        server, data, alex, ..
    } = hall;
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &max] {
        alex.accept(guest).await;
        guest.until_takes_chat_files().await;
    }
    let message = zoe.send_files(40, &[("Bild.png", PICTURE)]).await;
    let is_full = async |overview: &Overview| match &overview.place {
        Place::SignedIn { temp_server, .. } => temp_server.is_pc_full,
        _ => false,
    };
    zoe.until("Festplatte voll", is_full).await;
    // Zoe selbst sieht ihr Bild, und was keine Datei hat, kommt weiter an.
    assert_eq!(zoe.backend.attachment(message, 0).await.unwrap(), PICTURE);
    let plain = Id::from_u128(41);
    let action = ChatMessage::create(ChatTarget::Project(GALA), "Kommt an", &[]).unwrap();
    zoe.create(ChatMessage::object(plain), vec![action]).await;
    max.until_message(plain).await;
    assert!(!max.has_message(message).await);

    let _server = TestServer::start(data.path(), Some(&address)).await;
    max.until_message(message).await;
    zoe.until_nothing_waits().await;
    max.until_online().await;
    assert_eq!(max.backend.attachment(message, 0).await.unwrap(), PICTURE);
}

/// Alex war der PC und darf Zoes neue Datei nicht sehen. Zoes Gerät ist noch weg, wenn der
/// Hauptserver zurückkommt und Kims Rechner der PC wird. Alex sieht die Datei trotzdem nie.
#[tokio::test]
async fn former_pc_still_hides_what_it_took_for_others() {
    let Hall {
        server,
        data,
        kim,
        alex,
        plan: _,
    } = Hall::new().await;
    let body = json!({ "name": "Zoe", "password": PASSWORD });
    kim.send("POST", "api/accounts", body).await;
    let zoe = App::new(&server.address, &alex.cable, TIMES).await;
    let zoe = zoe.sign_in("Zoe").await;
    let rights = [&ALL_FILES[..], &["write_files"]].concat();
    grant(&kim, &zoe, &rights).await;
    let (alex, kim, zoe) = (
        alex.restart().await,
        kim.restart().await,
        zoe.restart().await,
    );
    for app in [&kim, &zoe] {
        app.until_list(2).await;
    }
    for app in [&kim, &zoe, &alex] {
        app.until_online().await;
        app.until_pass_names_a_pc().await;
    }

    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    alex.accept(&zoe).await;
    zoe.until_takes_new_files().await;
    zoe.add_new(30, "Geheimes Lied.mp3", b"ID3").await;
    let has_secret = async |app: &App| {
        let stored = app.store().await.load().await.unwrap();
        format!("{stored:?}").contains("Geheimes Lied")
    };
    let waiting = async {
        while !has_secret(&alex).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(PATIENCE, waiting).await.unwrap();
    let assert_hidden = async |app: &App| {
        let state = format!("{:?}", app.state().await.history);
        assert!(!state.contains("Geheim"), "{state}");
    };
    assert_hidden(&alex).await;

    let App {
        backend,
        account,
        folder,
        cable,
        times,
    } = zoe;
    drop(backend);
    let _server = TestServer::start(data.path(), Some(&address)).await;
    alex.until_online().await;
    kim.until_online().await;
    let old_pc = alex.device_key().await;
    choose_pc(&kim, "Kim").await;
    let alex = alex.restart().await;
    alex.until_pass(|pass| {
        let pc = &pass["temp_server"];
        pc.is_object() && pc["key"] != old_pc
    })
    .await;
    // Nach dem zweiten Start kennt die App von Anfang an nur den neuen Ausweis.
    let alex = alex.restart().await;
    alex.until_online().await;
    assert!(has_secret(&alex).await);
    assert_hidden(&alex).await;
    // Auch nach dem Abmelden bleibt der Eintrag gespeichert, und auch dann verborgen.
    alex.send("DELETE", "api/session", Json::Null).await;
    let alex = alex.sign_in("Alex").await;
    alex.until_online().await;
    assert_hidden(&alex).await;

    // Verloren ist nichts: Zoes Gerät bringt die Datei selbst zum Hauptserver.
    let zoe = App {
        backend: open(&folder, &cable, times).await,
        account,
        folder,
        cable,
        times,
    };
    zoe.until_online().await;
    zoe.until_nothing_waits().await;
    assert_eq!(zoe.store().await.refused().await.unwrap(), []);
    assert_hidden(&alex).await;
}

/// Eva sieht Zoes neue Datei nicht, kennt aber ihre Prüfsumme. Damit allein bekommt sie den
/// Inhalt nicht, auch nicht über eine eigene Datei oder Nachricht.
#[tokio::test]
async fn knowing_a_hash_does_not_open_a_new_file() {
    let Hall {
        server,
        data: _data,
        kim,
        alex,
        ..
    } = Hall::new().await;
    let base = ["read_projects", "read_files", "write_files"];
    let rights = [&base[..], &["download_files", "read_chat", "write_chat"]].concat();
    let mut guests = Vec::new();
    for name in ["Zoe", "Eva"] {
        let body = json!({ "name": name, "password": PASSWORD });
        kim.send("POST", "api/accounts", body).await;
        let guest = App::new(&server.address, &alex.cable, TIMES).await;
        let guest = guest.sign_in(name).await;
        grant(&kim, &guest, &rights).await;
        guests.push(guest.restart().await);
    }
    let [zoe, eva] = guests.try_into().ok().unwrap();
    let (alex, kim) = (alex.restart().await, kim.restart().await);
    kim.until_list(2).await;
    for app in [&zoe, &eva] {
        app.until_list(0).await;
    }
    for app in [&kim, &zoe, &eva, &alex] {
        app.until_online().await;
        app.until_pass_names_a_pc().await;
    }
    server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &eva, &kim] {
        alex.accept(guest).await;
        guest.until_takes_new_files().await;
        guest.until_takes_chat_files().await;
    }

    let secret = b"Geheime Zeile";
    let original = zoe.add_new(30, "Geheim.txt", secret).await;
    kim.until_file(original, "Geheim.txt", secret).await;
    assert_eq!(kim.read(original).await.unwrap(), secret);

    // So macht es nur eine veränderte App: Sie trägt ein, was sie nicht hat.
    let content = FileContent {
        hash: *blake3::hash(secret).as_bytes(),
        size: secret.len() as u64,
    };
    let name = FileName::new("Von Eva.txt").unwrap();
    let file = FileNode::object(GALA, Id::from_u128(31));
    eva.create(file, FileNode::create_file(&name, None, content))
        .await;
    let attachment = Attachment {
        name,
        content,
        voice: None,
    };
    let message = Id::from_u128(40);
    let send = ChatMessage::create(ChatTarget::Project(GALA), "", &[attachment]).unwrap();
    eva.create(ChatMessage::object(message), vec![send]).await;
    kim.until_file(file, "Von Eva.txt", secret).await;
    kim.until_message(message).await;
    for app in [&eva, &kim] {
        let refused = app.read(file).await;
        assert!(matches!(refused, Err(AppError::Lan(_))), "{refused:?}");
        let refused = app.backend.attachment(message, 0).await;
        assert!(matches!(refused, Err(AppError::Lan(_))), "{refused:?}");
    }

    // Hat sie dieselbe Datei wirklich, klappt beides, auch nach einem Neustart des PCs.
    let own = eva.add_new(32, "Wirklich.txt", secret).await;
    kim.until_file(own, "Wirklich.txt", secret).await;
    let sent = eva.send_files(41, &[("Wirklich.txt", secret)]).await;
    kim.until_message(sent).await;
    let assert_open = async || {
        for file in [original, own] {
            assert_eq!(kim.read(file).await.unwrap(), secret);
        }
        assert_eq!(kim.backend.attachment(sent, 0).await.unwrap(), secret);
    };
    assert_open().await;
    let alex = alex.restart().await;
    alex.until_status(TempServerState::Hosting).await;
    kim.until_status(TempServerState::Connected).await;
    kim.until_takes_chat_files().await;
    assert_open().await;
}

const DIRECT: [&str; 2] = ["read_direct", "write_direct"];
const DIRECT_AND_FILES: [&str; 3] = ["read_direct", "write_direct", "download_files"];

/// Eine Halle mit Alex am PC. Eva fehlt „Dateien herunterladen“.
async fn direct_hall(reserve: u64) -> (Hall, [App; 3]) {
    let guests = [
        ("Zoe", &DIRECT[..]),
        ("Max", &DIRECT_AND_FILES[..]),
        ("Eva", &DIRECT[..]),
    ];
    Hall::new().await.with_guests(guests, reserve).await
}

impl App {
    fn person(&self) -> ChatTarget {
        ChatTarget::Person(self.account.unwrap())
    }

    /// Wartet, bis die Oberfläche Dateien an so viele Konten anbietet.
    async fn until_sends_direct_files(&self, readers: usize) {
        let takes = async |overview: &Overview| match &overview.place {
            Place::SignedIn { temp_server, .. } => temp_server.direct_files.len() == readers,
            _ => false,
        };
        self.until("Dateien in Direktnachrichten", takes).await;
    }

    async fn load(&self, message: Id, number: usize) -> Result<Vec<u8>, AppError> {
        self.backend.attachment(message, number).await
    }

    /// Verändert alles, was andere gebracht haben.
    fn damage_new_files(&self) {
        let folder = format!("neue-dateien-{}", self.account.unwrap());
        let mut folders = vec![self.folder.path().join(folder).join("contents")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let mut bytes = fs::read(&path).unwrap();
                    bytes[0] ^= 1;
                    fs::remove_file(&path).unwrap();
                    fs::write(&path, bytes).unwrap();
                }
            }
        }
    }
}

/// Danach steht jede Nachricht genau einmal am Hauptserver, und der PC hat keine Kopie mehr.
#[tokio::test]
async fn files_in_direct_messages_pass_a_pc_that_cannot_open_them() {
    let (hall, [zoe, max, eva]) = direct_hall(0).await;
    let Hall {
        server,
        data,
        kim,
        alex,
        ..
    } = hall;
    for app in [&zoe, &max, &eva] {
        app.until_reachable(4).await;
    }
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &max, &eva, &kim] {
        alex.accept(guest).await;
        guest.until_sends_direct_files(4).await;
    }
    let song = [&b"ID3"[..], &text(200_000)].concat();
    let files = [
        ("Unser Bild.png", PICTURE),
        ("Unsere Pulte.zip", b"Geheime Zeile A"),
        ("Unser Lied.mp3", &song[..]),
    ];
    let message = zoe.send_files_to(max.person(), 40, &files).await;
    for app in [&max, &zoe] {
        app.until_message(message).await;
        for (number, (_, bytes)) in files.iter().enumerate() {
            assert_eq!(app.load(message, number).await.unwrap(), *bytes);
        }
    }
    let downloads = TempDir::new().unwrap();
    let saving = max
        .backend
        .save_attachment(message, 1, downloads.path(), files[1].0);
    let saved = downloads.path().join(saving.await.unwrap());
    assert_eq!(fs::read(saved).unwrap(), files[1].1);
    let request = [(RANGE, "bytes=65530-65545".parse().unwrap())];
    let request: HeaderMap = request.into_iter().collect();
    let song_address = format!("api/chat/content?message={message}&attachment=2");
    let answer = media_piece(Some(&max.backend), &song_address, &request).await;
    assert_eq!(answer.status(), 206);
    assert_eq!(answer.body(), &song[65_530..=65_545]);

    // Der PC sieht nicht, ob sich etwas nur ansehen lässt. Darum bekommt Eva auch das Bild
    // erst vom Hauptserver.
    let for_eva = max.send_files_to(eva.person(), 41, &files[..1]).await;
    eva.until_message(for_eva).await;
    let refused = eva.load(for_eva, 0).await;
    assert!(matches!(refused, Err(AppError::Lan(_))), "{refused:?}");
    alex.until_new_files(4).await;
    for app in [&kim, &alex] {
        for message in [message, for_eva] {
            assert!(!app.has_message(message).await);
            app.load(message, 0).await.unwrap_err();
        }
    }
    for secret in ["Geheimes Bild", SECRET, "Unser"] {
        assert_nowhere(alex.folder.path(), secret);
    }

    // Zoe schließt die App mittendrin.
    let last = zoe
        .send_files_to(max.person(), 42, &[("Letztes.mp3", &song[..9_000])])
        .await;
    let zoe = zoe.restart().await;
    max.until_message(last).await;
    assert_eq!(max.load(last, 0).await.unwrap(), song[..9_000]);

    alex.damage_new_files();
    let damaged = max.load(message, 1).await;
    assert!(
        matches!(damaged, Err(AppError::Lan(LoadError::Damaged))),
        "{damaged:?}"
    );

    let _server = TestServer::start(data.path(), Some(&address)).await;
    for app in [&zoe, &max, &eva] {
        app.until_online().await;
        app.until_nothing_waits().await;
        assert_eq!(app.store().await.refused().await.unwrap(), []);
    }
    for (app, count) in [(&zoe, 2), (&max, 3), (&eva, 1), (&kim, 0)] {
        let state = app.state().await;
        assert_eq!(ChatMessage::all(&state.current).len(), count);
    }
    assert_eq!(max.load(message, 0).await.unwrap(), PICTURE);
    assert_eq!(max.load(last, 0).await.unwrap(), song[..9_000]);
    assert_eq!(eva.load(for_eva, 0).await.unwrap(), PICTURE);
    for app in [&zoe, &max, &alex] {
        app.until_new_files(0).await;
    }
}

/// Alex sitzt am PC und schreibt selbst.
#[tokio::test]
async fn person_at_the_pc_sends_and_gets_files_directly() {
    let (hall, [zoe]) = Hall::new()
        .await
        .with_guests([("Zoe", &DIRECT_AND_FILES[..])], 0)
        .await;
    let Hall {
        server,
        data,
        kim,
        alex,
        ..
    } = hall;
    grant(&kim, &alex, &DIRECT_AND_FILES).await;
    let alex = alex.restart().await;
    alex.until_pass(|pass| {
        let codes = pass["permissions"].as_array().unwrap();
        codes.contains(&json!("read_direct"))
    })
    .await;
    for app in [&alex, &zoe] {
        app.until_reachable(3).await;
    }
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    alex.accept(&zoe).await;
    for app in [&alex, &zoe] {
        app.until_sends_direct_files(3).await;
    }
    let song = [&b"ID3"[..], &text(1_200_000)].concat();
    let from_alex = alex
        .send_files_to(zoe.person(), 40, &[("Leer.txt", b""), ("Lied.mp3", &song)])
        .await;
    let from_zoe = zoe
        .send_files_to(alex.person(), 41, &[("Bild.png", PICTURE)])
        .await;
    zoe.until_message(from_alex).await;
    alex.until_message(from_zoe).await;
    let alex = alex.restart().await;
    alex.until_status(TempServerState::Hosting).await;
    zoe.until_status(TempServerState::Connected).await;
    for app in [&alex, &zoe] {
        app.until_sends_direct_files(3).await;
        assert_eq!(app.load(from_alex, 0).await.unwrap(), b"");
        assert_eq!(app.load(from_alex, 1).await.unwrap(), song);
        assert_eq!(app.load(from_zoe, 0).await.unwrap(), PICTURE);
    }

    let _server = TestServer::start(data.path(), Some(&address)).await;
    for app in [&alex, &zoe] {
        app.until_online().await;
        app.until_nothing_waits().await;
        app.until_new_files(0).await;
        assert_eq!(app.load(from_alex, 1).await.unwrap(), song);
        assert_eq!(app.load(from_zoe, 0).await.unwrap(), PICTURE);
    }
}

/// Ist auf dem PC kein Platz, wartet nur, was Dateien hat.
#[tokio::test]
async fn direct_messages_with_files_wait_when_the_disk_of_the_pc_is_full() {
    let (hall, [zoe, max, _eva]) = direct_hall(u64::MAX).await;
    let Hall {
        server, data, alex, ..
    } = hall;
    for app in [&zoe, &max] {
        app.until_reachable(4).await;
    }
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &max] {
        alex.accept(guest).await;
        guest.until_sends_direct_files(4).await;
    }
    let message = zoe
        .send_files_to(max.person(), 40, &[("Bild.png", PICTURE)])
        .await;
    let is_full = async |overview: &Overview| match &overview.place {
        Place::SignedIn { temp_server, .. } => temp_server.is_pc_full,
        _ => false,
    };
    zoe.until("Festplatte voll", is_full).await;
    zoe.say(41, max.person()).await;
    max.until_message(Id::from_u128(41)).await;
    assert!(!max.has_message(message).await);

    let _server = TestServer::start(data.path(), Some(&address)).await;
    max.until_message(message).await;
    max.until_online().await;
    assert_eq!(max.load(message, 0).await.unwrap(), PICTURE);
}
