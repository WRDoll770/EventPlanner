//! Prüft die App mit einem echten Hauptserver, ohne Fenster.

mod common;
#[path = "common/local_files.rs"]
mod local_files;
#[path = "common/offline_files.rs"]
mod offline_files;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Write},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::http::{
    HeaderMap,
    header::{
        ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_RANGE, CONTENT_TYPE, HOST, IF_RANGE,
        ORIGIN, RANGE,
    },
};
use common::{TestServer, browse, start_provider};
use ep_app::{AppError, Backend, Mdns, MediaServer, WebFiles, media_piece};
use ep_core::{
    Action, Answer as Reply, Attachment, ChatMessage, ChatTarget, DevicePass, Field, FileContent,
    FileName, FileNode, GdtfFile, History, Id, ImageFormat, ObjectRef, PackingEntry, Permission,
    Plugin, PluginDraft, PluginFile, PluginImage, PluginVersion, PluginVersionDraft, Project,
    ProjectModel, StockItem, SwitchTimes, Value,
};
use ep_json::{
    Absence, Account, Answer, DecideRequest, Link, Overview, Place, ServerAnswer, ServerRequest,
    Snapshot, WriteRequest, decode, decode_decision,
};
use ep_store::{ContentHash, Store};
use ep_sync::{PublicKey, SignedPass};
use reqwest::Client;
use serde_json::{Value as Json, json};
use tempfile::TempDir;
use tokio::sync::oneshot;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const PASSWORD: &str = "nur für Tests erfunden";
const GALA: Id = Id::from_u128(10);
const FAIR: Id = Id::from_u128(12);
const LAMP: Id = Id::from_u128(3);
const MESSAGE: Id = Id::from_u128(13);
/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(60);

fn named(object: ObjectRef, field: &str, text: &str) -> (ObjectRef, Action) {
    let action = Action::Set {
        field: Field::new(field),
        value: Value::Text(text.to_owned()),
    };
    (object, action)
}

fn project(id: Id, name: &str) -> (ObjectRef, Action) {
    named(Project::object(id), "name", name)
}

/// Der Stand, wie ihn die Oberfläche aus einer Antwort liest.
fn read(answer: &Answer) -> Snapshot {
    let account = Account {
        id: Some(answer.author.parse().unwrap()),
        may_resolve: answer.may_resolve,
        ..Account::default()
    };
    let changes = answer.entries.iter().map(|text| decode(text).unwrap());
    let decisions = &answer.decisions;
    let decisions = decisions.iter().map(|text| decode_decision(text).unwrap());
    Snapshot::new(account, changes, decisions)
}

fn names(state: &Snapshot) -> Vec<String> {
    let projects = Project::all(&state.current).into_iter();
    projects.map(|project| project.name).collect()
}

/// Eine App mit eigenem Ordner.
struct App {
    backend: Backend,
    times: SwitchTimes,
    account: Option<Id>,
    folder: TempDir,
}

async fn open(folder: &TempDir, times: SwitchTimes) -> Backend {
    Backend::open_with(folder.path(), WebFiles::default(), Arc::new(Mdns), times, 0)
        .await
        .unwrap()
}

impl App {
    async fn new() -> Self {
        Self::with_times(SwitchTimes::default()).await
    }

    async fn with_times(times: SwitchTimes) -> Self {
        let folder = TempDir::new().unwrap();
        Self {
            backend: open(&folder, times).await,
            times,
            account: None,
            folder,
        }
    }

    async fn restart(self) -> Self {
        drop(self.backend);
        Self {
            backend: open(&self.folder, self.times).await,
            ..self
        }
    }

    async fn send(&self, method: &str, path: &str, body: Json) -> ServerAnswer {
        let request = ServerRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body: Some(body.to_string()),
        };
        self.backend.request(request).await.unwrap()
    }

    async fn upload(&self, bytes: &[u8]) -> FileContent {
        /// So groß darf ein Teil höchstens sein.
        const PART: usize = 8 * 1024 * 1024;
        let hash = blake3::hash(bytes);
        let size = bytes.len();
        let body = json!({ "hash": hash.to_string(), "size": size });
        let answer = self.send("POST", "api/files/upload", body).await;
        assert_eq!(answer.status, 200, "{answer:?}");
        for (at, part) in bytes.chunks(PART).enumerate() {
            let (offset, checksum) = (at * PART, blake3::hash(part));
            let path = format!(
                "api/files/upload?hash={hash}&size={size}&offset={offset}&checksum={checksum}"
            );
            let answer = self.backend.send_bytes(&path, part.to_vec()).await;
            assert_eq!(answer.unwrap().status, 200);
        }
        FileContent {
            hash: *hash.as_bytes(),
            size: size as u64,
        }
    }

    /// Lädt eine Datei hoch und schreibt dazu eine Nachricht im Projekt Gala.
    async fn send_file(&self, message: Id, bytes: &[u8]) {
        let attachment = Attachment {
            name: FileName::new("Plan.txt").unwrap(),
            content: self.upload(bytes).await,
            voice: None,
        };
        let action = ChatMessage::create(ChatTarget::Project(GALA), "", &[attachment]).unwrap();
        self.write(&[(ChatMessage::object(message), action)]).await;
        self.until("die Nachricht ist endgültig", async |_| {
            self.state().await.waiting.is_empty()
        })
        .await;
    }

    async fn sign_in(&mut self, name: &str) {
        let body = json!({ "name": name, "password": PASSWORD });
        let answer = self.send("POST", "api/session", body).await;
        assert!(matches!(answer.status, 200 | 204), "{answer:?}");
        let Place::SignedIn { id, .. } = self.place().await else {
            panic!("nicht angemeldet");
        };
        self.account = Some(id.parse().unwrap());
    }

    async fn place(&self) -> Place {
        self.backend.overview(0).await.place
    }

    async fn state(&self) -> Snapshot {
        read(&self.backend.load(self.account).await.unwrap())
    }

    async fn write(&self, actions: &[(ObjectRef, Action)]) {
        loop {
            let request = WriteRequest::new(&self.state().await, actions);
            let answer = self.backend.write(self.account, request).await.unwrap();
            if answer.done {
                return;
            }
        }
    }

    /// Wartet wie die Oberfläche auf Neues, bis `check` stimmt.
    async fn until(&self, what: &str, check: impl AsyncFn(&Overview) -> bool) {
        let waiting = async {
            let mut seen = 0;
            loop {
                let overview = self.backend.overview(seen).await;
                if check(&overview).await {
                    return;
                }
                seen = overview.version;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "Zu lange gewartet: {what}");
    }

    async fn until_link(&self, wanted: Link) {
        let is_wanted = async |overview: &Overview| matches!(&overview.place, Place::SignedIn { link, .. } if *link == wanted);
        self.until(&format!("{wanted:?}"), is_wanted).await;
    }

    /// Wartet auf einen gültig unterschriebenen Ausweis, für den `check` stimmt.
    async fn until_pass(&self, what: &str, check: impl Fn(&DevicePass) -> bool) -> DevicePass {
        let file = format!("event-planner-{}.db", self.account.unwrap());
        let store = Store::open(self.folder.path().join(file)).await.unwrap();
        let waiting = async {
            loop {
                if let Some((content, signature)) = store.device_pass().await.unwrap() {
                    let server = store.main_server().await.unwrap().unwrap().public_key;
                    let server = PublicKey::from_bytes(&server).unwrap();
                    let pass = SignedPass { content, signature }.open(server).unwrap();
                    if check(&pass) {
                        return pass;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let pass = tokio::time::timeout(PATIENCE, waiting).await;
        store.close().await;
        pass.unwrap_or_else(|_| panic!("Zu lange gewartet: {what}"))
    }

    async fn until_names(&self, wanted: &[&str]) {
        let is_there = async |_: &Overview| {
            let state = self.state().await;
            names(&state) == wanted && state.waiting.is_empty()
        };
        self.until(&format!("{wanted:?}"), is_there).await;
    }
}

/// Ein eingerichteter Server mit dem Admin Kim und dem Konto Alex.
async fn server(folder: &TempDir) -> (TestServer, App) {
    let server = TestServer::start(folder.path(), None).await;
    let mut kim = App::new().await;
    kim.backend.connect(Some(&server.address)).await.unwrap();
    let body = json!({ "code": server.code, "name": "Kim", "password": PASSWORD });
    let answer = kim.send("POST", "api/setup", body).await;
    assert!(matches!(answer.status, 200..=204), "{answer:?}");
    kim.sign_in("Kim").await;
    let body = json!({ "name": "Alex", "password": PASSWORD });
    let answer = kim.send("POST", "api/accounts", body).await;
    assert!(matches!(answer.status, 200..=204), "{answer:?}");
    (server, kim)
}

async fn alex(server: &TestServer) -> App {
    let mut app = App::new().await;
    app.backend.connect(Some(&server.address)).await.unwrap();
    app.sign_in("Alex").await;
    app
}

/// Schaltet Rechte einer Person ein.
async fn allow(kim: &App, person: &App, permissions: &[&str]) {
    for permission in permissions {
        let body = json!({
            "account": person.account.unwrap().to_string(),
            "permission": permission,
            "enabled": true,
        });
        let answer = kim.send("PUT", "api/accounts/permission", body).await;
        assert!(matches!(answer.status, 200..=204), "{answer:?}");
    }
}

#[tokio::test]
async fn first_start_asks_and_remembers_the_choice() {
    let folder = TempDir::new().unwrap();
    let server = TestServer::start(folder.path(), None).await;
    let app = App::new().await;
    assert_eq!(app.place().await, Place::Undecided);
    app.backend.connect(None).await.unwrap();
    let app = app.restart().await;
    assert_eq!(app.place().await, Place::Local);

    let address = format!("{}/", server.address);
    app.backend.connect(Some(&address)).await.unwrap();
    let app = app.restart().await;
    let signed_out = Place::SignedOut {
        server: server.address.clone(),
        servers: Vec::new(),
    };
    assert_eq!(app.place().await, signed_out);

    // Eine falsche Adresse ändert nichts.
    for (address, reason) in [
        ("http://planer.example.com", "https://"),
        ("http://127.0.0.1:9", "nicht erreichbar"),
        ("", "https://"),
    ] {
        let error = app.backend.connect(Some(address)).await.unwrap_err();
        assert!(error.to_string().contains(reason), "{address}: {error}");
    }
    assert_eq!(app.place().await, signed_out);
}

#[tokio::test]
async fn two_apps_share_their_changes_and_work_offline() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let alex = alex(&server).await;
    allow(&kim, &alex, &["read_projects"]).await;
    kim.write(&[project(GALA, "Gala")]).await;
    alex.until_names(&["Gala"]).await;
    kim.until_names(&["Gala"]).await;

    // Ohne Server startet die App mit demselben Konto und denselben Daten.
    let address = server.stop().await;
    kim.until_link(Link::Offline).await;
    let kim = kim.restart().await;
    assert_eq!(names(&kim.state().await), ["Gala"]);
    kim.write(&[project(GALA, "Gala im Park")]).await;
    assert_eq!(kim.state().await.waiting.len(), 1);

    // Der neue Server hat dieselben Daten und hört auf dieselbe Adresse.
    let _server = TestServer::start(folder.path(), Some(&address)).await;
    alex.until_names(&["Gala im Park"]).await;
    kim.until_names(&["Gala im Park"]).await;
}

/// Die BLAKE3-Prüfsumme von „abc“.
const HASH: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";

/// Lädt den Inhalt „abc“ hoch.
async fn upload(kim: &App) -> FileContent {
    let begin = json!({ "hash": HASH, "size": 3 });
    let answer = kim.send("POST", "api/files/upload", begin).await;
    assert_eq!(answer.status, 200, "{answer:?}");
    let path = format!("api/files/upload?hash={HASH}&size=3&offset=0&checksum={HASH}");
    let answer = kim.backend.send_bytes(&path, b"abc".to_vec()).await;
    assert_eq!(answer.unwrap().status, 200);
    FileContent {
        hash: std::array::from_fn(|at| u8::from_str_radix(&HASH[2 * at..][..2], 16).unwrap()),
        size: 3,
    }
}

#[tokio::test]
async fn model_arrives_in_parts() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let alex = alex(&server).await;
    allow(&kim, &alex, &["read_projects"]).await;
    let model = ProjectModel {
        name: FileName::new("Halle.glb").unwrap(),
        content: upload(&kim).await,
    };
    kim.write(&[project(GALA, "Gala")]).await;
    let current = kim.state().await.current;
    let choose = ProjectModel::replace(&current, GALA, None, Some(&model)).unwrap();
    kim.write(&choose).await;
    alex.until("das Modell", async |_| {
        ProjectModel::find(&alex.state().await.current, GALA).is_some()
    })
    .await;

    let part = async |hash, range| alex.backend.model_part(GALA, hash, range).await;
    assert_eq!(part(HASH, 0..2).await.unwrap(), b"ab");
    assert_eq!(part(HASH, 2..3).await.unwrap(), b"c");
    // Ein zu kurzer Teil gilt nicht als ganzer.
    assert!(part(HASH, 2..9).await.is_err());
    let unknown = "0".repeat(64);
    let missing = part(unknown.as_str(), 0..2).await;
    assert!(
        matches!(missing, Err(AppError::NoAttachment)),
        "{missing:?}"
    );
    for (hash, range) in [("x&project=1", 0..2), (HASH, 2..2)] {
        let refused = part(hash, range).await;
        assert!(
            matches!(refused, Err(AppError::InvalidRequest)),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn file_of_a_project_is_saved_and_checked() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let alex = alex(&server).await;
    let rights = ["read_projects", "read_files", "download_files"];
    allow(&kim, &alex, &rights).await;
    let content = upload(&kim).await;
    let file = FileNode::object(GALA, Id::from_u128(20));
    let create = FileNode::create_file(&FileName::new("Plan.txt").unwrap(), None, content);
    let mut actions = vec![project(GALA, "Gala")];
    actions.extend(create.into_iter().map(|action| (file, action)));
    kim.write(&actions).await;
    alex.until_names(&["Gala"]).await;

    let downloads = TempDir::new().unwrap();
    let save = |app: &App| {
        let (backend, folder) = (app.backend.clone(), downloads.path().to_owned());
        async move { backend.save_file(file, None, &folder, "Plan.txt").await }
    };
    let name = save(&kim).await.unwrap();
    assert_eq!(name, "Plan.txt");
    assert_eq!(fs::read(downloads.path().join(&name)).unwrap(), b"abc");
    let shown = kim.backend.file_content(file, None).await.unwrap();
    assert_eq!(shown, b"abc");
    let unknown = Some(Id::from_u128(99));
    kim.backend.file_content(file, unknown).await.unwrap_err();
    // Was schon da ist, bleibt.
    assert_ne!(save(&kim).await.unwrap(), name);
    assert_eq!(kim.backend.file_content(file, None).await.unwrap(), b"abc");
    // Ohne Zugriff kommt nichts an.
    alex.backend.file_content(file, None).await.unwrap_err();
    save(&alex).await.unwrap_err();
    alex.backend.file_content(file, None).await.unwrap_err();
    assert_eq!(fs::read_dir(downloads.path()).unwrap().count(), 2);
}

/// Projekt Gala mit einem „Video“, das in kein einzelnes Stück passt.
async fn video(kim: &App, size: u32) -> (Vec<u8>, String) {
    let mut content: Vec<u8> = (0..size).map(|at| (at % 251) as u8).collect();
    content[..4].copy_from_slice(b"\x1a\x45\xdf\xa3");
    let file = FileNode::object(GALA, Id::from_u128(30));
    let name = FileName::new("Probe.webm").unwrap();
    let create = FileNode::create_file(&name, None, kim.upload(&content).await);
    let mut actions = vec![project(GALA, "Gala")];
    actions.extend(create.into_iter().map(|action| (file, action)));
    kim.write(&actions).await;
    kim.until("das Video ist auf dem Server", async |_| {
        kim.state().await.waiting.is_empty()
    })
    .await;
    let ObjectRef { project, object } = file;
    let address = format!("api/files/content?project={project}&entry={object}&show=true");
    (content, address)
}

fn range(range: &str) -> HeaderMap {
    [(RANGE, range.parse().unwrap())].into_iter().collect()
}

/// Die Oberfläche der App und einige, die es nicht sind.
const OWN_PAGE: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};
const FOREIGN_PAGES: [&str; 5] = [
    "null",
    "https://example.com",
    "tauri://localhost.example.com",
    "http://tauri.localhost:8080",
    "http://127.0.0.1:8081",
];

fn asked_by(page: &str) -> HeaderMap {
    let mut headers = range("bytes=0-9");
    headers.insert(ORIGIN, page.parse().unwrap());
    headers
}

#[tokio::test]
async fn media_comes_in_small_pieces_and_only_with_access() {
    const PIECE: usize = 1024 * 1024;
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let (content, address) = video(&kim, 2_500_000).await;
    let size = content.len();
    let get = async |app: &App, address: &str, headers: HeaderMap| {
        media_piece(Some(&app.backend), address, &headers).await
    };

    for (wanted, start, end) in [
        ("bytes=0-", 0, PIECE),
        ("bytes=0-1", 0, 2),
        ("bytes=2000000-", 2_000_000, size),
        ("bytes=5-2400000", 5, 5 + PIECE),
        ("bytes=-10", size - 10, size),
        // Ohne brauchbare Angabe beginnt es vorn.
        ("x", 0, PIECE),
    ] {
        let answer = get(&kim, &address, range(wanted)).await;
        assert_eq!(answer.status(), 206, "{wanted}");
        let part = format!("bytes {start}-{}/{size}", end - 1);
        assert_eq!(answer.headers()[CONTENT_RANGE], part, "{wanted}");
        assert_eq!(answer.headers()[CONTENT_TYPE], "video/webm");
        assert_eq!(answer.headers()[CACHE_CONTROL], "no-store");
        assert!(*answer.body() == content[start..end], "{wanted}");
    }
    // Nur die Oberfläche der App darf Bilder aus dem Video behalten.
    let answer = get(&kim, &address, asked_by(OWN_PAGE)).await;
    assert_eq!(answer.headers()[ACCESS_CONTROL_ALLOW_ORIGIN], OWN_PAGE);
    for foreign in FOREIGN_PAGES {
        let answer = get(&kim, &address, asked_by(foreign)).await;
        let allowed = answer.headers().get(ACCESS_CONTROL_ALLOW_ORIGIN);
        assert_eq!(
            (answer.status().as_u16(), allowed),
            (206, None),
            "{foreign}"
        );
    }
    let after_end = get(&kim, &address, range("bytes=2500000-")).await;
    assert_eq!(after_end.status(), 416);
    // Eine andere Fassung geht nicht mitten in der alten weiter.
    let mut other = range("bytes=2000000-");
    other.insert(IF_RANGE, "\"alt\"".parse().unwrap());
    let answer = get(&kim, &address, other).await;
    let part = format!("bytes 0-{}/{size}", PIECE - 1);
    assert_eq!(answer.headers()[CONTENT_RANGE], part);

    // Nur Ton und Video, und nicht der Rest der Schnittstelle.
    let text = FileNode::object(GALA, Id::from_u128(31));
    let name = FileName::new("Plan.txt").unwrap();
    let create = FileNode::create_file(&name, None, kim.upload(b"abc").await);
    let actions: Vec<_> = create.into_iter().map(|action| (text, action)).collect();
    kim.write(&actions).await;
    kim.until("der Text ist auf dem Server", async |_| {
        kim.state().await.waiting.is_empty()
    })
    .await;
    let text = address.replace(&Id::from_u128(30).to_string(), &text.object.to_string());
    for foreign in [text.as_str(), "api/session", "api/people", ""] {
        let answer = get(&kim, foreign, range("bytes=0-")).await;
        assert_eq!(answer.status(), 404, "{foreign}");
        assert!(answer.body().is_empty());
    }

    // Alex sieht das Projekt, aber nicht diese Datei.
    let alex = alex(&server).await;
    allow(&kim, &alex, &["read_projects", "read_files"]).await;
    let answer = get(&alex, &address, range("bytes=0-")).await;
    assert_eq!(answer.status(), 404);
    let signed_out = App::new().await;
    let answer = get(&signed_out, &address, range("bytes=0-")).await;
    assert_eq!(answer.status(), 401);
    server.stop().await;
    let answer = get(&kim, &address, range("bytes=0-")).await;
    assert_eq!(answer.status(), 502);
}

#[tokio::test]
async fn media_server_answers_only_the_own_player() {
    let folder = TempDir::new().unwrap();
    let (_server, kim) = server(&folder).await;
    let (content, address) = video(&kim, 2_500_000).await;
    let media = MediaServer::bind().unwrap();
    let start = media.address();
    assert!(start.starts_with("http://127.0.0.1:"), "{start}");
    let backend = kim.backend.clone();
    tokio::spawn(media.run(move || Some(backend.clone())));
    let client = Client::builder().no_proxy().build().unwrap();
    let get = async |address: String, headers: HeaderMap| {
        let answer = client.get(address).headers(headers).send().await.unwrap();
        (
            answer.status().as_u16(),
            answer.headers().clone(),
            answer.bytes().await.unwrap(),
        )
    };

    let own = format!("{start}{address}");
    let (status, headers, body) = get(own.clone(), HeaderMap::new()).await;
    assert_eq!((status, headers.get(CONTENT_RANGE)), (200, None));
    assert_eq!(headers.get(ACCESS_CONTROL_ALLOW_ORIGIN), None);
    assert!(body == content);
    // Über mehrere Stücke hinweg.
    let (status, headers, body) = get(own.clone(), range("bytes=100-2400000")).await;
    assert_eq!(status, 206);
    assert_eq!(headers[CONTENT_RANGE], "bytes 100-2400000/2500000");
    assert!(body == content[100..=2_400_000]);
    let (status, ..) = get(own.clone(), range("bytes=2500000-")).await;
    assert_eq!(status, 416);

    let (_, headers, _) = get(own.clone(), asked_by(OWN_PAGE)).await;
    assert_eq!(headers[ACCESS_CONTROL_ALLOW_ORIGIN], OWN_PAGE);
    for foreign in FOREIGN_PAGES {
        let (_, headers, _) = get(own.clone(), asked_by(foreign)).await;
        let allowed = headers.get(ACCESS_CONTROL_ALLOW_ORIGIN);
        assert_eq!(allowed, None, "{foreign}");
    }

    let root = start.split_inclusive('/').take(3).collect::<String>();
    let wrong = format!("{root}{}/{address}", "0".repeat(64));
    for foreign in [format!("{root}{address}"), wrong, root, start] {
        let (status, _, body) = get(foreign.clone(), HeaderMap::new()).await;
        assert_eq!((status, body.len()), (404, 0), "{foreign}");
    }
    // So käme die Anfrage einer Website an, deren Name hierher führt.
    let foreign = [(HOST, "example.com".parse().unwrap())]
        .into_iter()
        .collect();
    assert_eq!(get(own, foreign).await.0, 404);
}

#[tokio::test]
async fn thumbnail_gets_only_the_beginning_of_a_video_at_once() {
    const PIECE: u32 = 1024 * 1024;
    let folder = TempDir::new().unwrap();
    let (_server, kim) = server(&folder).await;
    let (content, address) = video(&kim, 14 * PIECE).await;
    let media = MediaServer::bind().unwrap();
    let url = format!("{}{address}&thumbnail=true", media.address());
    let backend = kim.backend.clone();
    tokio::spawn(media.run(move || Some(backend.clone())));

    let started = Instant::now();
    let client = Client::builder().no_proxy().build().unwrap();
    let answer = client.get(url).send().await.unwrap();
    assert!(answer.bytes().await.unwrap() == content);
    // Acht Stücke kommen sofort, vor jedem der übrigen sechs ist eine Pause.
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(600), "{took:?}");
}

#[tokio::test]
async fn gdtf_file_is_saved_from_the_library() {
    let folder = TempDir::new().unwrap();
    let (_server, kim) = server(&folder).await;
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    archive.start_file("description.xml", options).unwrap();
    let xml = r#"<GDTF><FixtureType Name="Spot 1" Manufacturer="Beispiel"/></GDTF>"#;
    archive.write_all(xml.as_bytes()).unwrap();
    let bytes = archive.finish().unwrap().into_inner();

    let hash = blake3::hash(&bytes);
    let size = bytes.len();
    let begin = json!({ "hash": hash.to_hex().as_str(), "size": size });
    let answer = kim.send("POST", "api/files/upload", begin).await;
    assert_eq!(answer.status, 200, "{answer:?}");
    let path = format!("api/files/upload?hash={hash}&size={size}&offset=0&checksum={hash}");
    let answer = kim.backend.send_bytes(&path, bytes.clone()).await;
    assert_eq!(answer.unwrap().status, 200);

    let content = FileContent {
        hash: *hash.as_bytes(),
        size: size as u64,
    };
    let details = ep_gdtf::read(&bytes).unwrap();
    let file = GdtfFile::object(content);
    let actions = GdtfFile::add(&History::default(), content, &details);
    let actions: Vec<_> = actions.into_iter().map(|action| (file, action)).collect();
    kim.write(&actions).await;
    kim.until("die Datei ist beim Server", async |_| {
        kim.state().await.waiting.is_empty()
    })
    .await;

    let downloads = TempDir::new().unwrap();
    let name = "Beispiel@Spot 1.gdtf";
    let saved = kim
        .backend
        .save_file(file, None, downloads.path(), name)
        .await;
    assert_eq!(saved.unwrap(), name);
    assert_eq!(fs::read(downloads.path().join(name)).unwrap(), bytes);
}

#[tokio::test]
async fn plugin_version_is_saved_and_its_image_shown() {
    let folder = TempDir::new().unwrap();
    let (_server, kim) = server(&folder).await;
    let id = Id::from_u128(60);
    let picture = b"\x89PNG\r\n\x1a\nBeispiel";
    let image = PluginImage {
        content: kim.upload(picture).await,
        format: ImageFormat::Png,
    };
    let page = PluginDraft {
        title: "Farbkreis".to_owned(),
        desk: "grandMA3".to_owned(),
        images: vec![image],
        ..PluginDraft::default()
    };
    let mut files = Vec::new();
    for name in ["Farbkreis.xml", "Farbkreis.lua"] {
        files.push(PluginFile {
            name: FileName::new(name).unwrap(),
            content: kim.upload(name.as_bytes()).await,
        });
    }
    let version = PluginVersionDraft {
        number: "1.0".to_owned(),
        software: "2.1".to_owned(),
        notes: String::new(),
        files,
    };
    let on = |action| (Plugin::object(id), action);
    let actions = page.check().unwrap().create();
    kim.write(&actions.into_iter().map(on).collect::<Vec<_>>())
        .await;
    let current = kim.state().await.current;
    let version = version.check().unwrap().add(&current, id).unwrap();
    kim.write(&[on(version)]).await;
    kim.until("die Version ist beim Server", async |_| {
        kim.state().await.waiting.is_empty()
    })
    .await;
    let versions = kim.state().await.view(|view| PluginVersion::all(&view, id));
    let version = versions[0].change;

    let downloads = TempDir::new().unwrap();
    let save = |file, name| {
        let backend = &kim.backend;
        backend.save_plugin_version(id, version, file, downloads.path(), name)
    };
    let name = save(Some(1), "Farbkreis.lua").await.unwrap();
    let saved = fs::read(downloads.path().join(name)).unwrap();
    assert_eq!(saved, b"Farbkreis.lua");
    let name = save(None, "Farbkreis 1.0.zip").await.unwrap();
    let archive = fs::File::open(downloads.path().join(name)).unwrap();
    assert_eq!(zip::ZipArchive::new(archive).unwrap().len(), 2);
    save(Some(2), "Fehlt.lua").await.unwrap_err();

    let hash = ContentHash::from_bytes(image.content.hash);
    let shown = kim.backend.plugin_image(id, hash).await.unwrap();
    assert_eq!(shown, picture);
    let unknown = ContentHash::of(b"anderes Bild");
    kim.backend.plugin_image(id, unknown).await.unwrap_err();
}

#[tokio::test]
async fn app_keeps_its_pass_up_to_date_and_can_check_the_chosen_pc_offline() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let alex = alex(&server).await;
    kim.write(&[project(GALA, "Gala")]).await;
    kim.until_names(&["Gala"]).await;
    let of_kim = kim.until_pass("Ausweis von Kim", |_| true).await;
    let of_alex = alex.until_pass("Ausweis von Alex", |_| true).await;
    assert!(of_kim.is_admin && !of_alex.is_admin);
    assert_eq!(Some(of_alex.account), alex.account);
    assert!(!of_alex.permissions.contains(Permission::EditProjects));

    // Kim legt den PC von Alex fest.
    let answer = kim.send("GET", "api/temp-server", Json::Null).await;
    let overview: Json = serde_json::from_str(&answer.body.unwrap()).unwrap();
    let devices = overview["devices"].as_array().unwrap();
    let pc = devices.iter().find(|device| device["name"] == "Alex");
    let body = json!({ "device": pc.unwrap()["id"], "projects": [GALA.to_string()] });
    let answer = kim.send("PUT", "api/temp-server", body).await;
    assert_eq!(answer.status, 204, "{answer:?}");
    allow(&kim, &alex, &["read_projects", "edit_projects"]).await;

    // Beim nächsten Verbinden kommt der neue sofort, sonst nach höchstens 30
    // Sekunden.
    let (kim, alex) = (kim.restart().await, alex.restart().await);
    let is_new = |pass: &DevicePass| pass.temp_server.is_some();
    let of_kim = kim.until_pass("Kim kennt den PC", is_new).await;
    let of_alex = alex.until_pass("Alex kennt den PC", is_new).await;
    assert!(of_alex.permissions.contains(Permission::EditProjects));

    // Der Hauptserver ist weg. Beide prüfen sich nur noch mit den Ausweisen.
    server.stop().await;
    let now = of_kim.issued_at;
    let pc = of_kim.check_temp_server(of_alex.device, now).unwrap();
    assert_eq!(pc.projects, [GALA].into());
    assert!(of_alex.check_temp_server(of_alex.device, now).is_ok());
    assert!(of_kim.check_holder(of_kim.device, now).is_ok());
    assert!(of_kim.check_temp_server(of_kim.device, now).is_err());
    assert!(of_kim.check_holder(of_alex.device, now).is_err());
}

#[tokio::test]
async fn session_stays_inside_the_app() {
    let folder = TempDir::new().unwrap();
    let (server, mut kim) = server(&folder).await;
    let body = json!({ "name": "Kim", "password": PASSWORD });
    let answer = kim.send("POST", "api/session", body).await;
    assert!(!format!("{answer:?}").contains("ep_session"));
    assert!(!format!("{:?}", kim.place().await).contains("ep_session"));

    // Außerhalb der Schnittstelle fragt die App nichts ab.
    for path in ["health", "https://example.com/api/x", "api/../health"] {
        let request = ServerRequest {
            method: "GET".to_owned(),
            path: path.to_owned(),
            body: None,
        };
        assert!(kim.backend.request(request).await.is_err(), "{path}");
    }

    let old = kim.account.take();
    let answer = kim.send("DELETE", "api/session", Json::Null).await;
    assert_eq!(answer.status, 204);
    let signed_out = Place::SignedOut {
        server: server.address.clone(),
        servers: Vec::new(),
    };
    assert_eq!(kim.place().await, signed_out);
    let saved = fs::read_to_string(kim.folder.path().join("verbindung.json")).unwrap();
    assert!(!saved.contains("ep_session"));
    // Eine Seite, die noch das alte Konto zeigt, bekommt keine anderen Daten.
    assert!(kim.backend.load(old).await.is_err());
}

/// Legt Zoe mit einem temporären Passwort an und meldet sie in einer App an.
async fn zoe(server: &TestServer, kim: &App) -> App {
    let body = json!({ "name": "Zoe", "password": PASSWORD, "is_temporary": true });
    assert_eq!(kim.send("POST", "api/accounts", body).await.status, 201);
    let app = App::new().await;
    app.backend.connect(Some(&server.address)).await.unwrap();
    let body = json!({ "name": "Zoe", "password": PASSWORD });
    let answer = app.send("POST", "api/session", body).await;
    assert_eq!(answer.status, 204, "{answer:?}");
    app
}

async fn needs_new_password(app: &App) -> bool {
    let answer = app.send("GET", "api/session", Json::Null).await;
    assert_eq!(answer.status, 200, "{answer:?}");
    let body: Json = serde_json::from_str(&answer.body.unwrap()).unwrap();
    body["needs_new_password"].as_bool().unwrap()
}

#[tokio::test]
async fn temporary_password_is_replaced_before_the_app_signs_in() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    kim.write(&[project(GALA, "Gala")]).await;
    let mut zoe = zoe(&server, &kim).await;
    let signed_out = Place::SignedOut {
        server: server.address.clone(),
        servers: Vec::new(),
    };
    assert!(needs_new_password(&zoe).await);
    assert_eq!(zoe.place().await, signed_out);
    let answer = zoe.send("GET", "api/people", Json::Null).await;
    assert_eq!(answer.status, 403);

    let change = async |new: &str| {
        let body = json!({ "current_password": PASSWORD, "new_password": new });
        zoe.send("PUT", "api/password", body).await.status
    };
    assert_eq!(change(PASSWORD).await, 422);
    assert_eq!(zoe.place().await, signed_out);
    assert_eq!(change("ein ganz anderes Passwort").await, 204);
    let Place::SignedIn { id, name, .. } = zoe.place().await else {
        panic!("nicht angemeldet");
    };
    assert_eq!(name, "Zoe");
    zoe.account = Some(id.parse().unwrap());
    assert!(!needs_new_password(&zoe).await);
    allow(&kim, &zoe, &["read_projects"]).await;
    zoe.until_names(&["Gala"]).await;

    // Auch nach einem Neustart ist Zoe noch angemeldet.
    let zoe = zoe.restart().await;
    zoe.until_link(Link::Online).await;
}

#[tokio::test]
async fn app_knows_who_is_blocked_or_deleted() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let mut ids = Vec::new();
    for name in ["Robin", "Sascha"] {
        let body = json!({ "name": name, "password": PASSWORD });
        assert_eq!(kim.send("POST", "api/accounts", body).await.status, 201);
        let people = kim.send("GET", "api/people", Json::Null).await;
        let people: Json = serde_json::from_str(&people.body.unwrap()).unwrap();
        let mut people = people.as_array().unwrap().iter();
        let person = people.find(|person| person["name"] == name).unwrap();
        ids.push(person["id"].as_str().unwrap().to_owned());
    }
    let body = json!({ "account": ids[0], "blocked": true });
    let blocked = kim.send("PUT", "api/accounts/blocked", body).await;
    assert_eq!(blocked.status, 204, "{blocked:?}");
    let path = format!("api/accounts/{}", ids[1]);
    let deleted = kim.send("DELETE", &path, Json::Null).await;
    assert_eq!(deleted.status, 204, "{deleted:?}");

    let mut other = App::new().await;
    let connected = other.backend.connect(Some(&server.address));
    connected.await.unwrap();
    other.sign_in("Kim").await;
    let expected = [Absence::Blocked, Absence::Deleted];
    let expected: BTreeMap<_, _> = ids.into_iter().zip(expected).collect();
    // Auch nach einem Neustart.
    for _ in 0..2 {
        let answer = other.backend.load(other.account).await.unwrap();
        assert_eq!(answer.absent, expected);
        other = other.restart().await;
    }
}

#[tokio::test]
async fn material_of_hidden_projects_reaches_the_interface() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let [gala, entry, material] = [1, 2, 3].map(Id::from_u128);
    let entry = ObjectRef {
        project: gala,
        object: entry,
    };
    let set = |field: &str, value| {
        let field = Field::new(field);
        (entry, Action::Set { field, value })
    };
    kim.write(&[
        project(gala, "Gala"),
        set("packing.material", Value::Id(material)),
        set("packing.quantity", Value::Integer(8)),
    ])
    .await;

    let mut alex = alex(&server).await;
    allow(&kim, &alex, &["read_material"]).await;
    let expected = format!(r#"[{{"material":"{material}","quantity":8}}]"#);
    alex.until("das Material ist da", async |_| {
        let answer = alex.backend.load(alex.account).await.unwrap();
        answer.hidden_bookings == expected
    })
    .await;
    // Auch nach einem Neustart ohne Server, und immer ohne den Namen.
    drop(server);
    alex = alex.restart().await;
    let answer = alex.backend.load(alex.account).await.unwrap();
    assert_eq!(answer.hidden_bookings, expected);
    assert!(names(&read(&answer)).is_empty());
}

#[tokio::test]
async fn sign_in_with_a_temporary_password_can_be_given_up() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let zoe = zoe(&server, &kim).await;
    let answer = zoe.send("DELETE", "api/session", Json::Null).await;
    assert_eq!(answer.status, 204);
    let answer = zoe.send("GET", "api/session", Json::Null).await;
    assert_eq!(answer.status, 401);

    // Das Cookie steht nie auf der Platte.
    let body = json!({ "name": "Zoe", "password": PASSWORD });
    let answer = zoe.send("POST", "api/session", body).await;
    assert_eq!(answer.status, 204, "{answer:?}");
    assert!(needs_new_password(&zoe).await);
    let saved = fs::read_to_string(zoe.folder.path().join("verbindung.json")).unwrap();
    assert!(!saved.contains("ep_session"));
    let zoe = zoe.restart().await;
    let answer = zoe.send("GET", "api/session", Json::Null).await;
    assert_eq!(answer.status, 401);
}

#[tokio::test]
async fn ended_session_is_noticed_and_nothing_is_lost() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let mut alex = alex(&server).await;
    allow(&kim, &alex, &["read_projects", "edit_projects"]).await;
    alex.until_link(Link::Online).await;
    let body = json!({ "account": alex.account.unwrap().to_string(), "blocked": true });
    let answer = kim.send("PUT", "api/accounts/blocked", body).await;
    assert!(matches!(answer.status, 200..=204), "{answer:?}");
    alex.until_link(Link::Expired).await;
    alex.write(&[project(GALA, "Gala")]).await;

    let body = json!({ "account": alex.account.unwrap().to_string(), "blocked": false });
    kim.send("PUT", "api/accounts/blocked", body).await;
    let answer = alex.send("DELETE", "api/session", Json::Null).await;
    assert_eq!(answer.status, 204);
    alex.sign_in("Alex").await;
    alex.until_names(&["Gala"]).await;
    kim.until_names(&["Gala"]).await;
}

#[tokio::test]
async fn changes_return_after_the_server_restored_a_backup() {
    let folder = TempDir::new().unwrap();
    let (server, mut kim) = server(&folder).await;
    kim.write(&[project(GALA, "Gala")]).await;
    kim.until_names(&["Gala"]).await;

    let address = server.stop().await;
    let database = folder.path().join("server.db");
    let backup = folder.path().join("backup.db");
    // Vorher schreiben, was SQLite noch in einer zweiten Datei hält.
    Store::open(&database).await.unwrap().close().await;
    fs::copy(&database, &backup).unwrap();
    let server = TestServer::start(folder.path(), Some(&address)).await;
    kim.write(&[project(FAIR, "Messe")]).await;
    kim.until_names(&["Gala", "Messe"]).await;

    server.stop().await;
    Store::open(&database).await.unwrap().close().await;
    fs::copy(&backup, &database).unwrap();
    let store = Store::open(&database).await.unwrap();
    // So endet auch `ep-server restore`.
    store.finish_restore(Some(Id::from_u128(7))).await.unwrap();
    store.close().await;
    let server = TestServer::start(folder.path(), Some(&address)).await;
    kim.until_link(Link::Expired).await;
    assert_eq!(names(&kim.state().await), ["Gala", "Messe"]);
    let answer = kim.send("DELETE", "api/session", Json::Null).await;
    assert_eq!(answer.status, 204);
    kim.sign_in("Kim").await;

    // Der Server hat die Messe nur von Kims App.
    let alex = alex(&server).await;
    allow(&kim, &alex, &["read_projects"]).await;
    alex.until_names(&["Gala", "Messe"]).await;
    kim.until_names(&["Gala", "Messe"]).await;
    assert!(kim.state().await.refused.is_empty());
}

#[tokio::test]
async fn only_chosen_local_projects_reach_the_server() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let mut app = App::new().await;
    app.backend.connect(None).await.unwrap();
    app.write(&[
        named(StockItem::object(LAMP), "title", "Lampe"),
        named(StockItem::object(Id::from_u128(4)), "title", "Kabel"),
        project(GALA, "Gala"),
        project(FAIR, "Messe"),
    ])
    .await;
    let state = app.state().await;
    let entry = Id::from_u128(9);
    app.write(&PackingEntry::plan(&state.current, GALA, LAMP, 2, entry))
        .await;

    app.backend.connect(Some(&server.address)).await.unwrap();
    app.sign_in("Alex").await;
    // Anmelden allein gibt noch nichts weiter.
    app.until_link(Link::Online).await;
    assert!(names(&app.state().await).is_empty());

    // Ohne die nötigen Rechte bleibt alles hier. Nur mit denen zum Schreiben sähe
    // Alex die eigenen Projekte danach nicht mehr.
    let chosen = BTreeSet::from([GALA]);
    let writing = ["edit_projects", "edit_material"];
    let reading = ["read_projects", "read_material"];
    for rights in [&[][..], &writing] {
        allow(&kim, &app, rights).await;
        // Mit der neuen Anmeldung kennt die App die Rechte sofort.
        app.sign_in("Alex").await;
        let error = app.backend.hand_over(&chosen).await.unwrap_err();
        assert!(error.to_string().contains("Recht"), "{error}");
        let local = read(&app.backend.load_local().await.unwrap());
        assert_eq!(names(&local), ["Gala", "Messe"]);
        assert!(names(&app.state().await).is_empty());
    }

    allow(&kim, &app, &reading).await;
    app.sign_in("Alex").await;
    app.backend.hand_over(&chosen).await.unwrap();
    kim.until_names(&["Gala"]).await;
    let state = kim.state().await;
    let stock = StockItem::all(&state.current);
    assert_eq!(stock.len(), 1);
    assert_eq!(stock[0].title, "Lampe");
    assert!(
        PackingEntry::find(
            &state.current,
            ObjectRef {
                project: GALA,
                object: entry
            }
        )
        .is_some()
    );

    // Hier ist nur noch das andere, und das Übergebene ist wiederherstellbar.
    let local = read(&app.backend.load_local().await.unwrap());
    assert_eq!(names(&local), ["Messe"]);
    assert!(local.history.object_state(Project::object(GALA)).is_some());

    // Alex kann weiterarbeiten, und ein zweites Projekt nimmt das Material nicht doppelt mit.
    app.until_names(&["Gala"]).await;
    app.backend.hand_over(&[FAIR].into()).await.unwrap();
    kim.until_names(&["Gala", "Messe"]).await;
    assert!(app.state().await.refused.is_empty());
    assert!(app.backend.hand_over(&[FAIR].into()).await.is_err());
}

#[tokio::test]
async fn refused_changes_show_their_reason_until_discarded() {
    let folder = TempDir::new().unwrap();
    let (server, _kim) = server(&folder).await;
    let alex = alex(&server).await;
    alex.write(&[project(GALA, "Gala")]).await;
    let is_refused = async |_: &Overview| alex.state().await.refused.len() == 1;
    alex.until("Ablehnung", is_refused).await;
    let state = alex.state().await;
    assert!(names(&state).is_empty());
    let ids = [state.refused[0].0.id].into();
    let account = alex.account;
    alex.backend.discard_refused(account, &ids).await.unwrap();
    assert!(alex.state().await.refused.is_empty());
}

#[tokio::test]
async fn admin_decides_a_conflict_in_the_app() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let alex = alex(&server).await;
    allow(&kim, &alex, &["read_projects", "edit_projects"]).await;
    kim.write(&[project(GALA, "Gala")]).await;
    alex.until_names(&["Gala"]).await;
    kim.until_names(&["Gala"]).await;

    // Beide ändern dasselbe, ohne voneinander zu wissen.
    let address = server.stop().await;
    kim.until_link(Link::Offline).await;
    alex.until_link(Link::Offline).await;
    kim.write(&[project(GALA, "von Kim")]).await;
    alex.write(&[project(GALA, "von Alex")]).await;
    let _server = TestServer::start(folder.path(), Some(&address)).await;
    let question = |state: &Snapshot| {
        let answer = Reply::KeepUser(alex.account.unwrap());
        state.view(|view| {
            let object = view.object(Project::object(GALA)).unwrap();
            object.answer(&answer, kim.account.unwrap()).ok()
        })
    };
    let is_open = async |_: &Overview| {
        let state = kim.state().await;
        question(&state).is_some_and(|choices| !choices.is_empty())
    };
    kim.until("Konflikt", is_open).await;

    let state = kim.state().await;
    assert!(state.account.may_resolve);
    let me = kim.account.unwrap();
    let now = ep_core::WallTime::from_unix_millis(1);
    let made = state.decide(&question(&state).unwrap(), now, me, me);
    let request = DecideRequest::new(&state, made.unwrap().unwrap());
    let answer = kim.backend.decide(kim.account, request).await.unwrap();
    assert!(answer.done);
    assert_eq!(names(&read(&answer)), ["von Alex"]);
    kim.until_names(&["von Alex"]).await;
    alex.until_names(&["von Alex"]).await;
}

#[tokio::test]
async fn new_server_at_the_same_address_needs_consent() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    kim.write(&[project(GALA, "Gala")]).await;
    kim.until_names(&["Gala"]).await;
    let address = server.stop().await;
    kim.until_link(Link::Offline).await;

    // Dieselben Konten, aber ein neuer Schlüssel, wie nach einem Umzug.
    let copy = TempDir::new().unwrap();
    let store = ep_store::Store::open(folder.path().join("server.db"));
    store.await.unwrap().close().await;
    fs::copy(
        folder.path().join("server.db"),
        copy.path().join("server.db"),
    )
    .unwrap();
    remove_key(copy.path()).await;
    let _server = TestServer::start(copy.path(), Some(&address)).await;
    kim.until_link(Link::OtherServer).await;
    kim.write(&[project(GALA, "Gala im Park")]).await;
    kim.backend.trust_new_server().await.unwrap();
    kim.until_link(Link::Online).await;
    kim.until_names(&["Gala im Park"]).await;
}

async fn remove_key(folder: &std::path::Path) {
    use sqlx::Connection;

    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(folder.join("server.db"));
    let connection = sqlx::SqliteConnection::connect_with(&options).await;
    let mut connection = connection.unwrap();
    sqlx::query("DELETE FROM own_key")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
}

/// Ein Server, der nur die Anmeldung über einen Anbieter kennt, und eine App dazu.
async fn server_with_provider(folder: &TempDir) -> (TestServer, App) {
    let issuer = start_provider().await;
    let server = TestServer::start_with_provider(folder.path(), None, issuer).await;
    let app = App::new().await;
    app.backend.connect(Some(&server.address)).await.unwrap();
    (server, app)
}

/// Beginnt die Anmeldung und liefert die Adresse, die sich im Browser öffnet.
async fn begin_browser_login(
    app: &App,
) -> (tokio::task::JoinHandle<Result<bool, AppError>>, String) {
    let (opened, url) = oneshot::channel();
    let backend = app.backend.clone();
    let waiting = tokio::spawn(async move {
        let open = |url: &str| {
            opened.send(url.to_owned()).unwrap();
            Ok(())
        };
        backend.sign_in_with_browser(open).await
    });
    (waiting, url.await.unwrap())
}

#[tokio::test]
async fn login_service_signs_the_app_in_through_the_browser() {
    let folder = TempDir::new().unwrap();
    let (_server, app) = server_with_provider(&folder).await;
    let (waiting, url) = begin_browser_login(&app).await;
    let (visited, page) = browse(&url).await;
    assert!(waiting.await.unwrap().unwrap());
    assert!(page.contains("Du bist angemeldet"), "{page}");
    let is_robin = |place: Place| matches!(place, Place::SignedIn { name, is_admin: false, .. } if name == "robin");
    assert!(is_robin(app.place().await));
    app.until_link(Link::Online).await;

    // Was der Browser gesehen hat, reicht nicht für eine Sitzung.
    let saved = fs::read_to_string(app.folder.path().join("verbindung.json")).unwrap();
    let saved: Json = serde_json::from_str(&saved).unwrap();
    let session = saved["Server"]["login"]["session"].as_str().unwrap();
    let token = session.strip_prefix("__Host-ep_session=").unwrap();
    assert!(!visited.iter().any(|url| url.contains(token)));

    // Auch nach einem Neustart ist die Person angemeldet.
    let app = app.restart().await;
    assert!(is_robin(app.place().await));
    app.until_link(Link::Online).await;
    // Dann gibt es nichts anzumelden, und es öffnet sich auch nichts.
    let open = |_: &str| panic!("Der Browser hat sich geöffnet");
    let again = app.backend.sign_in_with_browser(open).await;
    assert!(matches!(again, Err(AppError::InvalidRequest)));
}

#[tokio::test]
async fn cancelled_browser_login_leaves_the_app_usable() {
    let folder = TempDir::new().unwrap();
    let (server, app) = server_with_provider(&folder).await;
    let signed_out = Place::SignedOut {
        server: server.address.clone(),
        servers: Vec::new(),
    };

    let (waiting, _) = begin_browser_login(&app).await;
    app.backend.cancel_browser_login();
    assert!(!waiting.await.unwrap().unwrap());
    assert_eq!(app.place().await, signed_out);

    // Ohne Browser gibt es einen Fehler statt endlosem Warten.
    let missing = |_: &str| Err(std::io::Error::other("kein Browser"));
    let result = app.backend.sign_in_with_browser(missing).await;
    assert!(matches!(result, Err(AppError::Browser(_))));

    // Ein neuer Versuch ersetzt den alten, und nur er zählt.
    let (old, _) = begin_browser_login(&app).await;
    let (new, url) = begin_browser_login(&app).await;
    assert!(!old.await.unwrap().unwrap());
    browse(&url).await;
    assert!(new.await.unwrap().unwrap());
    assert!(matches!(app.place().await, Place::SignedIn { .. }));
}

#[tokio::test]
async fn browser_stays_closed_if_the_login_is_cancelled_before_the_server_answers() {
    // Nimmt Verbindungen an, antwortet aber nie.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", silent.local_addr().unwrap());
    let folder = TempDir::new().unwrap();
    let saved = json!({ "Server": { "address": address, "login": null } });
    fs::write(folder.path().join("verbindung.json"), saved.to_string()).unwrap();
    let backend = open(&folder, SwitchTimes::default()).await;

    let never = |_: &str| panic!("Der Browser hat sich geöffnet");
    let cancelling = async {
        let connection = silent.accept().await.unwrap();
        backend.cancel_browser_login();
        // Jetzt scheitert die Anfrage, und die Anmeldung könnte weitergehen.
        drop(connection);
    };
    let (result, ()) = tokio::join!(backend.sign_in_with_browser(never), cancelling);
    assert!(!result.unwrap());
}

/// Die Datenbank des neuen Kontos lässt sich nicht öffnen, zum Beispiel weil die
/// Platte defekt ist.
#[tokio::test]
async fn failed_change_of_the_account_leaves_the_app_signed_out() {
    let folder = TempDir::new().unwrap();
    let (server, mut kim) = server(&folder).await;
    let alex = alex(&server).await.account.unwrap();
    let blocked = format!("event-planner-{alex}.db");
    let blocked = kim.folder.path().join(blocked);
    fs::create_dir(&blocked).unwrap();

    let before = kim.backend.overview(0).await.version;
    let request = ServerRequest {
        method: "POST".to_owned(),
        path: "api/session".to_owned(),
        body: Some(json!({ "name": "Alex", "password": PASSWORD }).to_string()),
    };
    assert!(kim.backend.request(request).await.is_err());
    let signed_out = Place::SignedOut {
        server: server.address.clone(),
        servers: Vec::new(),
    };
    // Die Oberfläche erfährt es sofort.
    let news = tokio::time::timeout(PATIENCE, kim.backend.overview(before)).await;
    assert_eq!(news.unwrap().place, signed_out);
    // Eine Anmeldung über den Browser geht wieder. Dieser hier fehlt nur.
    let missing = |_: &str| Err(std::io::Error::other("kein Browser"));
    let result = kim.backend.sign_in_with_browser(missing).await;
    assert!(matches!(result, Err(AppError::Browser(_))), "{result:?}");
    // Auch nach einem Neustart ist es dabei geblieben.
    kim = kim.restart().await;
    assert_eq!(kim.place().await, signed_out);

    fs::remove_dir(&blocked).unwrap();
    kim.sign_in("Alex").await;
    assert_eq!(kim.account, Some(alex));
}

/// Dasselbe mit einem temporären Passwort: Das neue gilt, und die nächste Frage
/// versucht das Anmelden noch einmal.
#[tokio::test]
async fn sign_in_after_a_new_password_can_be_repeated() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let zoe = zoe(&server, &kim).await;
    let answer = zoe.send("GET", "api/session", Json::Null).await;
    let info: Json = serde_json::from_str(&answer.body.unwrap()).unwrap();
    let file = format!("event-planner-{}.db", info["id"].as_str().unwrap());
    let blocked = zoe.folder.path().join(file);
    fs::create_dir(&blocked).unwrap();

    let body = json!({ "current_password": PASSWORD, "new_password": "ein ganz anderes Passwort" });
    assert_eq!(zoe.send("PUT", "api/password", body).await.status, 204);
    assert!(matches!(zoe.place().await, Place::SignedOut { .. }));
    fs::remove_dir(&blocked).unwrap();
    assert!(!needs_new_password(&zoe).await);
    assert!(matches!(zoe.place().await, Place::SignedIn { .. }));
}

#[tokio::test]
async fn login_for_a_server_no_longer_chosen_is_dropped() {
    let folder = TempDir::new().unwrap();
    let (_server, app) = server_with_provider(&folder).await;
    let (waiting, url) = begin_browser_login(&app).await;
    app.backend.connect(None).await.unwrap();
    let (_, page) = browse(&url).await;
    assert!(page.contains("nicht geklappt"), "{page}");
    assert!(!waiting.await.unwrap().unwrap());
    assert_eq!(app.place().await, Place::Local);
}

/// Kürzer als im Alltag. Server 2 springt trotzdem erst nach 10 Sekunden ein.
fn quick() -> SwitchTimes {
    SwitchTimes {
        to_other: Duration::from_secs(2),
        back: Duration::from_secs(3),
        ..SwitchTimes::default()
    }
}

/// Server 1 aus, weiterarbeiten, Server 1 an, nichts fehlt.
#[tokio::test]
async fn app_switches_to_the_second_server_and_back() {
    let folders = [TempDir::new().unwrap(), TempDir::new().unwrap()];
    let (first, kim) = server(&folders[0]).await;
    let second = TestServer::start(folders[1].path(), None).await;
    let both = vec![first.address.clone(), second.address.clone()];
    let mut alex = App::with_times(quick()).await;
    // Eine Adresse genügt.
    alex.backend.connect(Some(&both[0])).await.unwrap();
    alex.sign_in("Alex").await;
    allow(&kim, &alex, &["read_projects", "edit_projects"]).await;
    alex.write(&[project(GALA, "Gala")]).await;
    alex.until("Gala ist endgültig", async |_| {
        alex.state().await.waiting.is_empty()
    })
    .await;

    let chat = ["read_chat", "write_chat", "download_files"];
    allow(&kim, &alex, &chat).await;
    let plan = b"Plan";
    alex.send_file(MESSAGE, plan).await;

    let body = json!({ "address": both[1], "code": second.code, "own_address": both[0] });
    let answer = kim.send("POST", "api/main-servers/second", body).await;
    assert_eq!(answer.status, 201, "{answer:?}");
    let is_at = |overview: &Overview, address: &str, provisional: bool| {
        matches!(
            &overview.place,
            Place::SignedIn { server, servers, is_provisional, link: Link::Online, .. }
                if server == address && *servers == both && *is_provisional == provisional
        )
    };
    alex.until("Alex kennt beide Server", async |overview| {
        is_at(overview, &both[0], false)
    })
    .await;
    // Bis dahin muss Server 2 auch die Anmeldung kennen.
    tokio::time::sleep(Duration::from_secs(3)).await;

    let address = first.stop().await;
    alex.write(&[project(FAIR, "Messe")]).await;
    alex.until("Server 2 hat die Messe", async |overview| {
        let Place::SignedIn { on_second, .. } = &overview.place else {
            panic!("nicht mehr angemeldet");
        };
        let on_second: BTreeSet<Id> = on_second.iter().map(|id| id.parse().unwrap()).collect();
        let state = alex.state().await;
        is_at(overview, &both[1], true)
            && state.saved_on_second(&on_second) == [Project::object(FAIR)].into()
    })
    .await;
    // Nur Server 1 leert den Postausgang.
    let waiting = [Project::object(FAIR)].into();
    assert_eq!(alex.state().await.waiting, waiting);
    // Auch andere Anfragen gehen jetzt an Server 2.
    let answer = alex.send("GET", "api/people", Json::Null).await;
    assert_eq!(answer.status, 200);

    // Dateien aus dem Chat kommen von dort, neue nimmt es nicht an.
    assert_eq!(alex.backend.attachment(MESSAGE, 0).await.unwrap(), plan);
    let path = "api/files/upload?hash=0&size=1&offset=0&checksum=0";
    let refused = alex.backend.send_bytes(path, vec![0]).await.unwrap();
    assert_eq!(refused.status, 503);

    // Wer sich erst jetzt anmeldet, landet auch dort.
    let mut late = App::with_times(quick()).await;
    late.backend.connect(Some(&both[1])).await.unwrap();
    late.sign_in("Alex").await;
    late.until("auch dort steht die Messe", async |_| {
        names(&late.state().await) == ["Gala", "Messe"]
    })
    .await;

    let first = TestServer::start(folders[0].path(), Some(&address)).await;
    for app in [&alex, &late] {
        app.until("zurück bei Server 1", async |overview| {
            is_at(overview, &both[0], false) && app.state().await.waiting.is_empty()
        })
        .await;
    }
    kim.until_names(&["Gala", "Messe"]).await;

    // Wer abgemeldet ist, kennt weiter beide.
    let answer = alex.send("DELETE", "api/session", Json::Null).await;
    assert_eq!(answer.status, 204);
    let signed_out = Place::SignedOut {
        server: both[0].clone(),
        servers: both.clone(),
    };
    assert_eq!(alex.place().await, signed_out);
    drop(first);
    // Eine Frage beantwortet dann eben Server 2, sobald er einspringt.
    let is_answered = async {
        while alex.send("GET", "api/server", Json::Null).await.status != 200 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let result = tokio::time::timeout(PATIENCE, is_answered).await;
    assert!(result.is_ok(), "Server 2 antwortet nicht");
}
