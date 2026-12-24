//! Prüft Hoch- und Herunterladen über echte Verbindungen.

mod common;

use std::{
    io::{Cursor, Read},
    time::{Duration, SystemTime},
};

use common::{ALEX, Device, KIM, PATIENCE, Server, eventually, gdtf, noise};
use ep_core::{
    Action, Attachment, ChangeContent, ChatMessage, ChatTarget, ConflictView, Decisions, Entry,
    FileContent, FileName, FileNode, FileVersion, GdtfDetails, GdtfFile, GdtfFixture, Id,
    ImageFormat, ObjectRef, Permission, Plugin, PluginDraft, PluginFile, PluginImage,
    PluginVersion, PluginVersionDraft, Project, ProjectField, ProjectFiles, ProjectModel, Refusal,
};
use ep_server::{Removed, clean_files};
use ep_store::{ContentHash, FileLimits};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const PROJECT: Id = Id::from_u128(10);
const FOLDER: Id = Id::from_u128(100);
const PLAN: Id = Id::from_u128(101);
const COPY: Id = Id::from_u128(102);
const EDIT: &[Permission] = &[
    Permission::ReadProjects,
    Permission::EditProjects,
    Permission::ReadFiles,
    Permission::WriteFiles,
    Permission::DownloadFiles,
];
/// Der größte erlaubte Teil.
const PART: usize = 8 * 1024 * 1024;
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn error(&self) -> String {
        self.json()["error"].as_str().unwrap().to_owned()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (found, value) = line.split_once(": ")?;
            found.eq_ignore_ascii_case(name).then_some(value)
        })
    }
}

/// Eine angemeldete Person mit Dateien und ohne Oberfläche.
struct Client<'a> {
    server: &'a Server,
    cookie: String,
}

impl<'a> Client<'a> {
    async fn new(server: &'a Server, person: Id) -> Self {
        let cookie = server.cookie(person).await;
        Self { server, cookie }
    }

    fn head(&self, request: &str, headers: &str, length: usize) -> String {
        format!(
            "{request} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nCookie: {}\r\n\
             {headers}Content-Length: {length}\r\n\r\n",
            self.cookie
        )
    }

    async fn send(&self, request: &str, headers: &str, body: &[u8]) -> Reply {
        let stream = TcpStream::connect(self.server.socket_address()).await;
        let (mut incoming, mut outgoing) = stream.unwrap().into_split();
        let head = self.head(request, headers, body.len());
        let sending = async {
            // Lehnt der Server früh ab, nimmt er den Rest nicht mehr an.
            let _ = outgoing.write_all(head.as_bytes()).await;
            let _ = outgoing.write_all(body).await;
        };
        let mut answer = Vec::new();
        let receiving = async {
            let _ = incoming.read_to_end(&mut answer).await;
        };
        let both = async { tokio::join!(sending, receiving) };
        tokio::time::timeout(PATIENCE, both).await.unwrap();
        let end = answer.windows(4).position(|part| part == b"\r\n\r\n");
        let end = end.expect("die Antwort hat Kopfzeilen");
        let head = String::from_utf8(answer[..end].to_vec()).unwrap();
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head,
            body: answer.split_off(end + 4),
        }
    }

    async fn begin(&self, content: FileContent) -> Reply {
        let hash = ContentHash::from_bytes(content.hash).to_string();
        let body = json!({ "hash": hash, "size": content.size }).to_string();
        let headers = "Content-Type: application/json\r\n";
        self.send("POST /api/files/upload", headers, body.as_bytes())
            .await
    }

    async fn part(&self, content: FileContent, offset: usize, part: &[u8]) -> Reply {
        let request = part_request(content, offset, part);
        self.send(&request, "", part).await
    }

    /// Lädt so hoch, wie es `docs/server.md` beschreibt.
    async fn upload(&self, bytes: &[u8]) -> FileContent {
        let content = content(bytes);
        let mut reply = self.begin(content).await;
        loop {
            assert_eq!(reply.status, 200, "{}", reply.error());
            let progress = reply.json();
            match progress["state"].as_str().unwrap() {
                "complete" => return content,
                "checking" => reply = self.begin(content).await,
                "receiving" => {
                    let received = progress["received"].as_u64().unwrap() as usize;
                    let end = bytes.len().min(received + PART);
                    reply = self.part(content, received, &bytes[received..end]).await;
                }
                other => panic!("{other}"),
            }
        }
    }

    async fn download(&self, entry: Id, headers: &str) -> Reply {
        self.request_download("GET", entry, headers).await
    }

    async fn download_version(&self, entry: Id, version: Id, zone: &str) -> Reply {
        let request = format!(
            "GET /api/files/content?project={PROJECT}&entry={entry}&version={version}{zone}"
        );
        self.send(&request, "", b"").await
    }

    async fn attachment(&self, message: Id, number: usize) -> Reply {
        let path = format!("/api/chat/content?message={message}&attachment={number}");
        self.send(&format!("GET {path}"), "", b"").await
    }

    async fn model(&self, project: Id, content: FileContent, headers: &str) -> Reply {
        self.send(&model_request(project, content), headers, b"")
            .await
    }

    /// Wie [`Self::attachment`], aber nur zum Anzeigen.
    async fn shown_attachment(&self, message: Id, number: usize) -> Reply {
        let path = format!("/api/chat/content?message={message}&attachment={number}&show=true");
        self.send(&format!("GET {path}"), "", b"").await
    }

    async fn show(&self, entry: Id, headers: &str) -> Reply {
        let request = format!("GET /api/files/content?project={PROJECT}&entry={entry}&show=true");
        self.send(&request, headers, b"").await
    }

    async fn request_download(&self, method: &str, entry: Id, headers: &str) -> Reply {
        let request = format!("{method} /api/files/content?project={PROJECT}&entry={entry}");
        self.send(&request, headers, b"").await
    }
}

fn model_request(project: Id, content: FileContent) -> String {
    let hash = ContentHash::from_bytes(content.hash);
    format!("GET /api/models/content?project={project}&hash={hash}")
}

fn part_request(content: FileContent, offset: usize, part: &[u8]) -> String {
    let hash = ContentHash::from_bytes(content.hash);
    let checksum = ContentHash::of(part);
    let size = content.size;
    format!("PUT /api/files/upload?hash={hash}&size={size}&offset={offset}&checksum={checksum}")
}

fn content(bytes: &[u8]) -> FileContent {
    FileContent {
        hash: *ContentHash::of(bytes).as_bytes(),
        size: bytes.len() as u64,
    }
}

/// Beginnt wie ein echtes JPEG, mehr prüft der Server nicht.
const PHOTO: &[u8] = b"\xff\xd8\xff\xe0Bild";

fn receiving(received: usize) -> Value {
    json!({ "state": "receiving", "received": received, "max_part": PART })
}

fn complete() -> Value {
    json!({ "state": "complete" })
}

/// Ein verbundenes Gerät, das Dateien in den Verlauf einträgt.
async fn device(server: &Server, person: Id) -> Device {
    let mut device = Device::new(server, person).await;
    device.connect(&server.address()).await;
    device
}

async fn add_file(device: &Device, id: Id, name: &str, content: FileContent) {
    let name = FileName::new(name).unwrap();
    for action in FileNode::create_file(&name, None, content) {
        device.change(FileNode::object(PROJECT, id), action).await;
    }
    sent(device).await;
}

/// Wartet, bis der Server alles angenommen oder abgelehnt hat.
async fn sent(device: &Device) {
    eventually("der Postausgang ist leer", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
}

async fn share_plan(server: &Server, enabled: bool) {
    let body = json!({
        "project": PROJECT.to_string(),
        "entry": PLAN.to_string(),
        "account": ALEX.to_string(),
        "enabled": enabled,
    });
    let cookie = server.cookie(KIM).await;
    let address = server.socket_address();
    let answer = common::http(address, "PUT", "/api/files/shares", &cookie, &body).await;
    assert_eq!(answer.status, 204, "{}", answer.body);
}

#[tokio::test]
async fn interrupted_upload_goes_on_where_it_stopped() {
    let mut server = Server::start(EDIT).await;
    let bytes = noise(2 * PART + 1000, 1);
    let content = content(&bytes);
    {
        let kim = Client::new(&server, KIM).await;
        assert_eq!(kim.begin(content).await.json(), receiving(0));
        let reply = kim.part(content, 0, &bytes[..PART]).await;
        assert_eq!(reply.json(), receiving(PART));

        // Mitten im zweiten Teil bricht die Leitung ab.
        let part = &bytes[PART..2 * PART];
        let mut line = TcpStream::connect(server.socket_address()).await.unwrap();
        let head = kim.head(&part_request(content, PART, part), "", part.len());
        line.write_all(head.as_bytes()).await.unwrap();
        line.write_all(&part[..PART / 2]).await.unwrap();
        drop(line);
        assert_eq!(kim.begin(content).await.json(), receiving(PART));
    }

    server.stop().await;
    server.restart().await;
    let kim = Client::new(&server, KIM).await;
    assert_eq!(kim.begin(content).await.json(), receiving(PART));
    // Ein Teil, dessen Antwort verloren ging, oder einer von zu weit hinten.
    for offset in [0, 2 * PART] {
        let reply = kim.part(content, offset, &bytes[offset..offset + 10]).await;
        assert_eq!(reply.status, 409);
        assert!(reply.error().contains(&PART.to_string()));
    }
    // Auch kleinere Teile gehen.
    let reply = kim.part(content, PART, &bytes[PART..PART + 5]).await;
    assert_eq!(reply.json(), receiving(PART + 5));
    kim.upload(&bytes).await;
    assert_eq!(server.files().used(), content.size);

    add_file(&device(&server, KIM).await, PLAN, "Plan.pdf", content).await;
    let file = kim.download(PLAN, "").await;
    assert_eq!(file.status, 200);
    assert!(file.body == bytes);
}

#[tokio::test]
async fn lost_answer_after_the_last_part_costs_nothing() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let bytes = noise(1000, 1);
    let content = content(&bytes);
    assert_eq!(kim.part(content, 0, &bytes[..500]).await.status, 200);
    assert_eq!(
        kim.part(content, 500, &bytes[500..]).await.json(),
        complete()
    );
    // Noch einmal derselbe Teil. Der Server hält dafür keinen Platz frei.
    assert_eq!(kim.part(content, 500, &bytes[500..]).await.status, 409);
    assert_eq!(server.files().used(), 1000);
    assert_eq!(kim.begin(content).await.json(), complete());
    assert_eq!(server.files().used(), 1000);
}

#[tokio::test]
async fn damaged_parts_and_files_are_not_kept() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let bytes = noise(1000, 1);
    let right = content(&bytes);
    let request = part_request(right, 0, &bytes);
    let mut damaged = bytes.clone();
    damaged[7] ^= 1;
    let reply = kim.send(&request, "", &damaged).await;
    assert_eq!(reply.status, 422);
    assert!(reply.error().contains("noch einmal senden"));
    assert_eq!(kim.begin(right).await.json(), receiving(0));

    // Jeder Teil stimmt, aber das Ganze gehört nicht zur Prüfsumme.
    let reply = kim.part(right, 0, &damaged).await;
    assert_eq!(reply.status, 422);
    assert!(reply.error().contains("von vorn"));
    assert!(server.files().list().unwrap().is_empty());
    assert_eq!(kim.begin(right).await.json(), receiving(0));
    kim.upload(&bytes).await;

    // Mehr als angekündigt.
    let short = FileContent { size: 10, ..right };
    assert_eq!(kim.part(short, 0, &bytes).await.status, 422);
}

/// Auch wer die Prüfsumme kennt, kommt an den Inhalt nicht heran.
#[tokio::test]
async fn checksum_alone_gives_no_access() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let bytes = noise(1000, 1);
    let secret = kim.upload(&bytes).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    add_file(&kims, PLAN, "Geheim.pdf", secret).await;

    let hidden = alex.download(PLAN, "").await;
    let missing = alex.download(Id::from_u128(999), "").await;
    assert_eq!((hidden.status, &hidden.body), (404, &missing.body));
    assert!(!hidden.head.contains("Geheim"));

    // Beim Hochladen sieht ein vorhandener Inhalt aus wie ein unbekannter.
    let unknown = FileContent {
        hash: [9; 32],
        ..secret
    };
    let answers = [alex.begin(secret).await, alex.begin(unknown).await];
    assert_eq!(answers[0].json(), receiving(0));
    assert_eq!(answers[0].body, answers[1].body);

    // Eine eigene neue Datei mit fremder Prüfsumme und eine neue Fassung einer
    // eigenen Datei.
    add_file(&alexs, COPY, "Kopie.pdf", secret).await;
    let refused = alexs.store.refused().await.unwrap();
    assert!(matches!(
        refused[..],
        [(Entry::Change(_), Refusal::ContentMissing)]
    ));
    let reply = alex.download(COPY, "").await;
    assert_ne!(reply.status, 200);
    let own = alex.upload(b"eigener Inhalt").await;
    add_file(&alexs, COPY, "Kopie.pdf", own).await;
    assert_eq!(alex.download(COPY, "").await.body, b"eigener Inhalt");
    add_file(&alexs, COPY, "Kopie.pdf", secret).await;
    assert_eq!(alexs.store.refused().await.unwrap().len(), 2);
    assert_eq!(alex.download(COPY, "").await.body, b"eigener Inhalt");

    // Mit Freigabe geht beides, danach nicht mehr.
    share_plan(&server, true).await;
    let shared = alex.download(PLAN, "").await;
    assert!(shared.body == bytes && shared.head.contains("Geheim"));
    share_plan(&server, false).await;
    assert_eq!(alex.download(PLAN, "").await.status, 404);

    // Wer den Inhalt wirklich hat, darf ihn verwenden.
    alex.upload(&bytes).await;
    add_file(&alexs, COPY, "Kopie.pdf", secret).await;
    assert!(alex.download(COPY, "").await.body == bytes);
    // Er liegt trotzdem nur einmal da, daneben die eigene frühere Fassung.
    assert_eq!(server.files().list().unwrap().len(), 2);
}

#[tokio::test]
async fn uploading_needs_a_login_and_the_permission() {
    let server = Server::start(&[]).await;
    let alex = Client::new(&server, ALEX).await;
    let nobody = Client {
        server: &server,
        cookie: String::new(),
    };
    let content = content(b"x");
    for (client, status) in [(&alex, 403), (&nobody, 401)] {
        assert_eq!(client.begin(content).await.status, status);
        assert_eq!(client.part(content, 0, b"x").await.status, status);
    }
    assert_eq!(nobody.download(PLAN, "").await.status, 401);
    assert_eq!(server.files().used(), 0);
}

#[tokio::test]
async fn full_storage_and_large_files_are_explained() {
    let mut server = Server::start(EDIT).await;
    server
        .restart_with(FileLimits {
            max_file: 2_000_000,
            max_total: 3_000_000,
        })
        .await;
    let kim = Client::new(&server, KIM).await;
    let sized = |size| FileContent {
        hash: [1; 32],
        size,
    };
    let reply = kim.begin(sized(2_000_001)).await;
    assert_eq!(reply.status, 413);
    assert_eq!(
        reply.error(),
        "Die Datei ist zu groß. Erlaubt sind höchstens 2 MB"
    );
    assert_eq!(kim.begin(sized(2_000_000)).await.status, 200);
    let reply = kim.begin(sized(1_000_001)).await;
    assert_eq!(reply.status, 507);
    assert!(reply.error().contains("kein Platz"));

    let reply = kim.part(sized(1_000_000), 0, &vec![0; PART + 1]).await;
    assert_eq!(reply.status, 413);
    assert!(reply.error().contains("Ein Teil"));
    for request in [
        "PUT /api/files/upload",
        "PUT /api/files/upload?hash=../../x&size=1&offset=0&checksum=x",
    ] {
        assert_eq!(kim.send(request, "", b"x").await.status, 400);
    }
}

/// Liefe ein Skript aus der Datei, hätte es die Rechte der Person.
#[tokio::test]
async fn active_files_are_only_saved_never_shown() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let kims = device(&server, KIM).await;
    for name in ["Seite.html", "Logo.svg", "Ohne Endung"] {
        let script =
            format!("<svg xmlns='http://www.w3.org/2000/svg'><script>1</script></svg>{name}");
        let content = kim.upload(script.as_bytes()).await;
        add_file(&kims, PLAN, name, content).await;
        let reply = kim.download(PLAN, "").await;
        assert_eq!(reply.body, script.as_bytes());
        let disposition = reply.header("content-disposition").unwrap();
        assert!(disposition.starts_with("attachment; "), "{disposition}");
        for (header, value) in [
            ("content-type", "application/octet-stream"),
            ("x-content-type-options", "nosniff"),
            (
                "content-security-policy",
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
            ("cache-control", "no-store, no-transform"),
        ] {
            assert_eq!(reply.header(header), Some(value));
        }
    }
}

#[tokio::test]
async fn downloads_go_on_in_parts() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let kims = device(&server, KIM).await;
    let bytes = noise(200_000, 1);
    let first = kim.upload(&bytes).await;
    add_file(&kims, PLAN, "Plan.pdf", first).await;

    let whole = kim.download(PLAN, "").await;
    assert_eq!(whole.header("content-length"), Some("200000"));
    assert_eq!(whole.header("accept-ranges"), Some("bytes"));
    let etag = whole.header("etag").unwrap().to_owned();
    let rest = format!("Range: bytes=150000-\r\nIf-Range: {etag}\r\n");
    let part = kim.download(PLAN, &rest).await;
    assert_eq!(part.status, 206);
    assert_eq!(
        part.header("content-range"),
        Some("bytes 150000-199999/200000")
    );
    assert!(part.body == bytes[150_000..]);
    let part = kim.download(PLAN, "Range: bytes=5-9\r\n").await;
    assert_eq!(part.body, bytes[5..10]);
    let outside = kim.download(PLAN, "Range: bytes=200000-\r\n").await;
    assert_eq!(outside.status, 416);
    assert_eq!(outside.header("content-range"), Some("bytes */200000"));

    let head = kim.request_download("HEAD", PLAN, "").await;
    assert_eq!((head.status, head.body.len()), (200, 0));
    assert_eq!(head.header("content-length"), Some("200000"));

    // Mit einer neuen Fassung beginnt der Download von vorn.
    let new = noise(180_000, 2);
    let second = kim.upload(&new).await;
    add_file(&kims, PLAN, "Plan.pdf", second).await;
    let again = kim.download(PLAN, &rest).await;
    assert_eq!(again.status, 200);
    assert!(again.body == new);

    let empty = kim.upload(b"").await;
    add_file(&kims, COPY, "Leer.txt", empty).await;
    let reply = kim.download(COPY, "").await;
    assert_eq!((reply.status, reply.body.len()), (200, 0));

    for action in FileNode::create_folder(&FileName::new("Ordner").unwrap(), None) {
        kims.change(FileNode::object(PROJECT, FOLDER), action).await;
    }
    sent(&kims).await;
    assert_eq!(kim.download(FOLDER, "").await.status, 422);
}

#[tokio::test]
async fn cleanup_keeps_uploads_until_they_are_used() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let kims = device(&server, KIM).await;
    let clean = async |later: Duration| {
        let now = SystemTime::now() + later;
        clean_files(&server.store, server.files(), now)
            .await
            .unwrap()
    };
    let removed = |uploads, contents| Removed { uploads, contents };
    let old = kim.upload(b"alte Fassung").await;
    add_file(&kims, PLAN, "Plan.pdf", old).await;
    let new = kim.upload(b"neue Fassung").await;
    let unused = kim.upload(b"nie verwendet").await;
    let started = content(b"nur angefangen");
    assert_eq!(kim.part(started, 0, b"nur").await.status, 200);

    // Zwischen dem Hochladen und dem Eintrag im Verlauf verschwindet nichts.
    let hour = Duration::from_secs(3600);
    assert_eq!(clean(WEEK - hour).await, removed(0, 0));
    add_file(&kims, PLAN, "Plan.pdf", new).await;
    assert_eq!(clean(WEEK + hour).await, removed(1, 1));

    // Auch die alte Fassung gehört noch zum Verlauf.
    let mut left = server.files().list().unwrap();
    left.sort_unstable();
    let mut expected = [old, new].map(|c| (ContentHash::from_bytes(c.hash), c.size));
    expected.sort_unstable();
    assert_eq!(left, expected);
    assert_eq!(kim.download(PLAN, "").await.body, b"neue Fassung");

    // Zu spät: Die Ablehnung nennt den Grund, danach geht es noch einmal.
    add_file(&kims, COPY, "Spät.pdf", unused).await;
    let refused = kims.store.refused().await.unwrap();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].1, Refusal::ContentMissing);
    let files = ProjectFiles::from_history(&kims.store.load().await.unwrap(), PROJECT);
    assert!(files.nodes.contains_key(&COPY));
    assert_eq!(kim.download(COPY, "").await.status, 503);
    assert_eq!(kim.begin(unused).await.json(), receiving(0));
}

/// Alle Fassungen einer Datei, wie ein Gerät sie kennt, die neueste zuerst.
async fn versions(device: &Device, id: Id) -> Vec<FileVersion> {
    let snapshot = device.store.snapshot().await.unwrap();
    let may_resolve = |change: &ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    FileVersion::all(&view, FileNode::object(PROJECT, id))
}

async fn has_conflict(device: &Device, id: Id) -> bool {
    let snapshot = device.store.snapshot().await.unwrap();
    let may_resolve = |change: &ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    let state = view.object(FileNode::object(PROJECT, id));
    state.is_some_and(|state| state.conflicts().next().is_some())
}

/// Wer über zwei Fassungen entscheidet, kann jede davon prüfen.
#[tokio::test]
async fn both_versions_of_a_conflict_can_be_downloaded() {
    let server = Server::start(&[EDIT, &[Permission::ResolveConflicts]].concat()).await;
    let (kim, alex) = (
        Client::new(&server, KIM).await,
        Client::new(&server, ALEX).await,
    );
    let (mut kims, mut alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let first = kim.upload(b"erste Fassung").await;
    add_file(&kims, PLAN, "Plan.html", first).await;
    share_plan(&server, true).await;
    eventually("Alex sieht den Plan", async || {
        (versions(&alexs, PLAN).await.len() == 1).then_some(())
    })
    .await;

    // Beide ändern ihn, ohne voneinander zu wissen.
    kims.disconnect();
    alexs.disconnect();
    let by_kim = kim.upload(b"von Kim").await;
    let by_alex = alex.upload(b"von Alex").await;
    for (device, content) in [(&kims, by_kim), (&alexs, by_alex)] {
        let name = FileName::new("Plan.html").unwrap();
        let action = FileNode::create_file(&name, None, content).remove(0);
        device.change(FileNode::object(PROJECT, PLAN), action).await;
    }
    kims.connect(&server.address()).await;
    sent(&kims).await;
    alexs.connect(&server.address()).await;
    sent(&alexs).await;
    eventually("beide sehen die Frage", async || {
        let (one, two) = (
            has_conflict(&kims, PLAN).await,
            has_conflict(&alexs, PLAN).await,
        );
        (one && two).then_some(())
    })
    .await;

    let later = SystemTime::now() + 2 * WEEK;
    let removed = clean_files(&server.store, server.files(), later).await;
    let nothing = Removed {
        uploads: 0,
        contents: 0,
    };
    assert_eq!(removed.unwrap(), nothing);
    let known = versions(&kims, PLAN).await;
    assert_eq!(known.len(), 3);
    let expected = |version: &FileVersion| match version.content {
        content if content == first => ("Kim", &b"erste Fassung"[..]),
        content if content == by_kim => ("Kim", &b"von Kim"[..]),
        content if content == by_alex => ("Alex", &b"von Alex"[..]),
        _ => panic!("unbekannte Fassung"),
    };
    for version in &known {
        let (author, body) = expected(version);
        for client in [&kim, &alex] {
            let reply = client.download_version(PLAN, version.change, "").await;
            assert_eq!((reply.status, &reply.body[..]), (200, body));
            // Auch eine einzelne Fassung wird nur gespeichert und nie angezeigt.
            let name = reply.header("content-disposition").unwrap();
            let start = format!("attachment; filename=\"Plan ({author}, 20");
            assert!(name.starts_with(&start), "{name}");
            assert!(name.contains(" UTC).html\""), "{name}");
            assert_eq!(
                reply.header("content-type"),
                Some("application/octet-stream")
            );
            assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
            let policy = reply.header("content-security-policy").unwrap();
            assert!(policy.starts_with("sandbox; "));
        }
    }
    let version = known[0].change;
    let reply = kim
        .download_version(PLAN, version, "&zone=Europe/Berlin")
        .await;
    assert_eq!(reply.status, 200);
    assert!(!reply.header("content-disposition").unwrap().contains("UTC"));
    let reply = kim.download_version(PLAN, version, "&zone=Nirgendwo").await;
    assert_eq!(reply.status, 400);
    let request = format!("GET /api/files/content?project={PROJECT}&entry={PLAN}&version=x");
    assert_eq!(kim.send(&request, "", b"").await.status, 400);

    // Auch nach dem Löschen lassen sich die Fassungen noch prüfen.
    kims.change(FileNode::object(PROJECT, PLAN), Action::Delete)
        .await;
    sent(&kims).await;
    assert_eq!(kim.download(PLAN, "").await.status, 404);
    for client in [&kim, &alex] {
        let reply = client.download_version(PLAN, version, "").await;
        assert_eq!(reply.status, 200);
    }
}

/// Die Antwort verrät nicht einmal, dass es die Fassung gibt.
#[tokio::test]
async fn hidden_versions_look_like_missing_ones() {
    let server = Server::start(EDIT).await;
    let (kim, alex) = (
        Client::new(&server, KIM).await,
        Client::new(&server, ALEX).await,
    );
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let secret = kim.upload(b"geheim").await;
    add_file(&kims, PLAN, "Geheim.pdf", secret).await;
    let own = alex.upload(b"eigener Inhalt").await;
    add_file(&alexs, COPY, "Eigene.pdf", own).await;
    let version = versions(&kims, PLAN).await[0].change;
    let nothing = Id::from_u128(999);

    let missing = alex.download_version(nothing, nothing, "").await;
    assert_eq!(missing.status, 404);
    let check_hidden = async || {
        for (entry, version) in [
            (PLAN, version),
            (PLAN, nothing),
            // Über eine eigene Datei führt auch kein Weg zur fremden Fassung.
            (COPY, version),
            (PROJECT, version),
        ] {
            let reply = alex.download_version(entry, version, "").await;
            assert_eq!((reply.status, &reply.body), (404, &missing.body));
            assert!(!reply.head.contains("Geheim"));
        }
    };
    check_hidden().await;

    share_plan(&server, true).await;
    let reply = alex.download_version(PLAN, version, "").await;
    assert_eq!(reply.body, b"geheim");
    // Lesen allein genügt nicht zum Speichern.
    server.allow(&[Permission::ReadFiles]).await;
    let reply = alex.download_version(PLAN, version, "").await;
    assert_eq!(reply.status, 403);
    assert!(!reply.head.contains("Geheim"));
    // „Geheim.pdf“ ist gar kein PDF, darum hilft auch Ansehen nicht.
    let reply = alex.download_version(PLAN, version, "&show=true").await;
    assert_eq!(reply.status, 403);
    let pdf = kim.upload(b"%PDF-1.7 zweite").await;
    add_file(&kims, PLAN, "Geheim.pdf", pdf).await;
    let second = versions(&kims, PLAN).await[0].change;
    let reply = alex.download_version(PLAN, second, "").await;
    assert_eq!(reply.status, 403);
    let reply = alex.download_version(PLAN, second, "&show=true").await;
    assert_eq!(reply.body, b"%PDF-1.7 zweite");
    server.allow(EDIT).await;
    share_plan(&server, false).await;
    check_hidden().await;

    kims.change(FileNode::object(PROJECT, PLAN), Action::Delete)
        .await;
    sent(&kims).await;
    check_hidden().await;
    let reply = kim.download_version(PLAN, version, "").await;
    assert_eq!(reply.body, b"geheim");

    for action in FileNode::create_folder(&FileName::new("Ordner").unwrap(), None) {
        kims.change(FileNode::object(PROJECT, FOLDER), action).await;
    }
    sent(&kims).await;
    let reply = kim.download_version(FOLDER, version, "").await;
    assert_eq!(reply.status, 404);
}

/// Schreibt eine Nachricht mit je einem Anhang je Inhalt.
async fn say(device: &Device, id: Id, target: ChatTarget, contents: &[FileContent]) {
    let attachments: Vec<_> = contents
        .iter()
        .map(|content| Attachment {
            name: FileName::new("Foto.jpg").unwrap(),
            content: *content,
            voice: None,
        })
        .collect();
    let action = ChatMessage::create(target, "", &attachments).unwrap();
    device.change(ChatMessage::object(id), action).await;
    sent(device).await;
}

#[tokio::test]
async fn attachments_in_the_chat_follow_the_message() {
    // Zum Hochladen genügt es, Nachrichten schreiben zu dürfen.
    let server = Server::start(&[
        Permission::ReadChat,
        Permission::WriteChat,
        Permission::ReadDirect,
        Permission::WriteDirect,
        Permission::DownloadFiles,
    ])
    .await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let [open, direct, foreign, stolen] = [201, 202, 203, 204].map(Id::from_u128);
    let zoe = ChatTarget::Person(Id::from_u128(0x30));

    let (one, two) = (alex.upload(b"eins").await, alex.upload(PHOTO).await);
    say(&alexs, open, ChatTarget::Project(PROJECT), &[one, two]).await;
    let reply = kim.attachment(open, 1).await;
    assert_eq!((reply.status, reply.body.as_slice()), (200, PHOTO));
    let disposition = reply.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment; filename=\"Foto.jpg\""));
    let shown = kim.shown_attachment(open, 1).await;
    assert_eq!(shown.header("content-type"), Some("image/jpeg"));
    let disposition = shown.header("content-disposition").unwrap();
    assert!(disposition.starts_with("inline; "), "{disposition}");
    assert_eq!(kim.attachment(open, 2).await.status, 404);

    // Direktnachrichten: nur die beiden, auch kein Admin.
    let secret = alex.upload(b"nur wir beide").await;
    say(&alexs, direct, ChatTarget::Person(KIM), &[secret]).await;
    assert_eq!(kim.attachment(direct, 0).await.body, b"nur wir beide");
    let hidden = alex.upload(b"nicht der Admin").await;
    say(&alexs, foreign, zoe, &[hidden]).await;
    assert_eq!(alex.attachment(foreign, 0).await.status, 200);
    let refused = kim.attachment(foreign, 0).await;
    let missing = kim.attachment(Id::from_u128(999), 0).await;
    assert_eq!((refused.status, &refused.body), (404, &missing.body));

    // Die Prüfsumme allein genügt nicht, auch nicht neben einem eigenen Inhalt.
    let own = kim.upload(b"von Kim").await;
    let mine = ChatTarget::Project(PROJECT);
    say(&kims, stolen, mine, &[own, hidden]).await;
    let refusals = kims.store.refused().await.unwrap();
    assert_eq!(refusals.len(), 1);
    assert_eq!(refusals[0].1, Refusal::ContentMissing);
    assert_eq!(kim.attachment(stolen, 1).await.status, 404);

    // Solange es die Nachricht gibt, bleibt der Inhalt liegen. Danach geht er mit
    // der nächsten Reinigung.
    let clean = async || {
        let later = SystemTime::now() + 2 * WEEK;
        clean_files(&server.store, server.files(), later)
            .await
            .unwrap()
            .contents
    };
    assert_eq!(clean().await, 1, "nur „von Kim“ verwendet niemand");
    assert_eq!(kim.attachment(open, 0).await.body, b"eins");
    alexs
        .change(ChatMessage::object(open), Action::Delete)
        .await;
    sent(&alexs).await;
    assert_eq!(alex.attachment(open, 0).await.status, 404);
    assert_eq!(clean().await, 2);
    assert_eq!(kim.attachment(direct, 0).await.body, b"nur wir beide");
}

/// Legt das Projekt an, falls nötig, und gibt ihm das Modell.
async fn give_model(device: &Device, name: &str, content: FileContent) {
    let object = Project::object(PROJECT);
    let action = Action::Set {
        field: ProjectField::Name.to_field(),
        value: ep_core::Value::Text("Gala".to_owned()),
    };
    device.change(object, action).await;
    let model = ProjectModel {
        name: FileName::new(name).unwrap(),
        content,
    };
    let history = device.store.load().await.unwrap();
    let seen = ProjectModel::find(&history, PROJECT);
    let changes = ProjectModel::replace(&history, PROJECT, seen.as_ref(), Some(&model));
    for (object, action) in changes.unwrap() {
        device.change(object, action).await;
    }
    sent(device).await;
}

#[tokio::test]
async fn models_are_only_for_people_who_may_read_projects() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let kims = device(&server, KIM).await;
    let bytes = noise(1000, 1);
    let first = kim.upload(&bytes).await;
    give_model(&kims, "Geheime Halle.glb", first).await;

    // Alex braucht dafür nur dieses Recht und keine Freigabe.
    server.allow(&[Permission::ReadProjects]).await;
    let reply = alex.model(PROJECT, first, "").await;
    assert_eq!((reply.status, &reply.body), (200, &bytes));
    assert!(
        reply
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment")
    );
    let part = alex.model(PROJECT, first, "Range: bytes=100-199\r\n").await;
    assert_eq!((part.status, &part.body[..]), (206, &bytes[100..200]));

    // Ohne Anmeldung sieht ein vorhandenes Modell aus wie ein unbekanntes.
    let unknown = content(b"gibt es nicht");
    for cookie in ["", "__Host-ep_session=erfunden"] {
        let stranger = Client {
            server: &server,
            cookie: cookie.to_owned(),
        };
        let replies = [
            stranger.model(PROJECT, first, "").await,
            stranger.model(PROJECT, unknown, "").await,
        ];
        for reply in &replies {
            assert_eq!(reply.status, 401);
            assert!(!reply.head.contains("Halle"));
            assert!(!String::from_utf8_lossy(&reply.body).contains("Halle"));
        }
        assert_eq!(replies[0].body, replies[1].body);
    }

    // Ohne das Recht auch nicht, egal welche anderen Alex hat.
    let others = Permission::ALL.into_iter();
    let others: Vec<_> = others
        .filter(|right| *right != Permission::ReadProjects)
        .collect();
    server.allow(&others).await;
    let replies = [
        alex.model(PROJECT, first, "").await,
        alex.model(PROJECT, first, "Range: bytes=0-9\r\n").await,
        alex.model(PROJECT, unknown, "").await,
    ];
    for reply in &replies {
        assert_eq!(reply.status, 403);
        assert!(!reply.head.contains("Halle"));
        assert_eq!(reply.body, replies[2].body);
    }
    server.allow(EDIT).await;

    // Nur was wirklich ein Modell dieses Projekts ist oder war.
    let file = kim.upload(b"Vertrag").await;
    add_file(&kims, PLAN, "Vertrag.pdf", file).await;
    for (project, content) in [(PROJECT, file), (PROJECT, unknown), (FOLDER, first)] {
        assert_eq!(alex.model(project, content, "").await.status, 404);
    }
    let second = kim.upload(b"neues Modell").await;
    give_model(&kims, "Zelt.glb", second).await;
    for (content, body) in [(first, &bytes[..]), (second, b"neues Modell")] {
        assert_eq!(alex.model(PROJECT, content, "").await.body, body);
    }
    kims.change(Project::object(PROJECT), Action::Delete).await;
    sent(&kims).await;
    assert_eq!(alex.model(PROJECT, second, "").await.status, 404);
}

/// Sonst käme jeder mit einer Prüfsumme über ein Modell an eine fremde Datei.
#[tokio::test]
async fn hidden_file_cannot_become_a_model() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let secret = kim.upload(b"geheim").await;
    add_file(&kims, PLAN, "Geheim.pdf", secret).await;
    give_model(&alexs, "Trick.glb", secret).await;
    let refused = alexs.store.refused().await.unwrap();
    assert!(matches!(
        refused[..],
        [(Entry::Change(_), Refusal::ContentMissing)]
    ));
    assert_eq!(alex.model(PROJECT, secret, "").await.status, 404);
}

/// Wer keine Projekte lesen darf, kommt auch mit der Prüfsumme nicht an das Modell.
#[tokio::test]
async fn hidden_model_cannot_become_a_file_or_an_attachment() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let model = kim.upload(b"Halle").await;
    give_model(&kims, "Halle.glb", model).await;

    let others = [
        Permission::ReadFiles,
        Permission::WriteFiles,
        Permission::DownloadFiles,
        Permission::ReadChat,
        Permission::WriteChat,
    ];
    server.allow(&others).await;
    let own = alex.upload(b"eigenes").await;
    // Dass es den Inhalt schon gibt, erfährt Alex nicht.
    assert_eq!(alex.begin(model).await.json()["state"], "receiving");
    let attachment = |content| Attachment {
        name: FileName::new("Anhang.glb").unwrap(),
        content,
        voice: None,
    };
    let send = async |id: u128, contents: [FileContent; 2]| {
        let attachments = contents.map(attachment);
        let target = ChatTarget::Project(PROJECT);
        let action = ChatMessage::create(target, "", &attachments).unwrap();
        alexs
            .change(ChatMessage::object(Id::from_u128(id)), action)
            .await;
        sent(&alexs).await;
        alexs.store.refused().await.unwrap().len()
    };
    // Die Reihenfolge der Anhänge ist egal.
    assert_eq!(send(201, [own, model]).await, 1);
    assert_eq!(send(202, [model, own]).await, 2);
    add_file(&alexs, COPY, "Trick.glb", model).await;
    let refused = alexs.store.refused().await.unwrap();
    let missing = refused
        .iter()
        .filter(|(_, reason)| *reason == Refusal::ContentMissing);
    assert_eq!(missing.count(), 3);
    assert_ne!(alex.download(COPY, "").await.status, 200);

    // Mit dem Recht sieht Alex das Modell ohnehin und darf es verwenden.
    server
        .allow(&[&others[..], &[Permission::ReadProjects]].concat())
        .await;
    assert_eq!(send(203, [own, model]).await, refused.len());
    assert_eq!(alex.begin(model).await.json()["state"], "complete");
}

#[tokio::test]
async fn writing_projects_is_enough_to_upload_a_model() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let alex = Client::new(&server, ALEX).await;
    let alexs = device(&server, ALEX).await;
    let model = alex.upload(b"Halle").await;
    give_model(&alexs, "Halle.glb", model).await;
    assert_eq!(alexs.store.refused().await.unwrap().len(), 0);
    assert_eq!(alex.model(PROJECT, model, "").await.body, b"Halle");
}

#[tokio::test]
async fn cleanup_keeps_replaced_models() {
    let server = Server::start(EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let kims = device(&server, KIM).await;
    let first = kim.upload(b"erstes Modell").await;
    give_model(&kims, "Halle.glb", first).await;
    let second = kim.upload(b"zweites Modell").await;
    give_model(&kims, "Zelt.glb", second).await;
    let later = SystemTime::now() + 2 * WEEK;
    clean_files(&server.store, server.files(), later)
        .await
        .unwrap();
    assert_eq!(kim.model(PROJECT, first, "").await.body, b"erstes Modell");
    assert_eq!(kim.model(PROJECT, second, "").await.body, b"zweites Modell");
}

#[tokio::test]
async fn seeing_an_attachment_is_not_saving_it() {
    let server = Server::start(&[Permission::ReadChat]).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let kims = device(&server, KIM).await;
    let message = Id::from_u128(201);
    let mut attachments = Vec::new();
    let zip = b"PK\x03\x04\x14\0\0\0";
    for (name, bytes) in [
        ("Foto.jpg", PHOTO),
        ("Plan.pdf", b"%PDF-1.7\n"),
        ("Notiz.txt", b"Tor 3"),
        // Umbenannt, um es ohne das Recht zum Herunterladen zu bekommen.
        ("Archiv.pdf", zip),
        ("Archiv.txt", zip),
        ("Archiv.jpg", zip),
        ("Archiv.zip", zip),
    ] {
        attachments.push(Attachment {
            name: FileName::new(name).unwrap(),
            content: kim.upload(bytes).await,
            voice: None,
        });
    }
    let target = ChatTarget::Project(PROJECT);
    let action = ChatMessage::create(target, "", &attachments).unwrap();
    kims.change(ChatMessage::object(message), action).await;
    sent(&kims).await;

    let answers = async || {
        let (mut shown, mut saved) = (Vec::new(), Vec::new());
        for number in 0..attachments.len() {
            shown.push(alex.shown_attachment(message, number).await.status);
            saved.push(alex.attachment(message, number).await.status);
        }
        (shown, saved)
    };
    let all = |status| (vec![status; 7], vec![status; 7]);
    let some = vec![200, 200, 200, 403, 403, 403, 403];
    assert_eq!(answers().await, (some, vec![403; 7]));
    let shown = alex.shown_attachment(message, 1).await;
    assert_eq!(shown.header("content-type"), Some("application/pdf"));
    server.allow(&[Permission::DownloadFiles]).await;
    assert_eq!(answers().await, all(404));
    server
        .allow(&[Permission::ReadChat, Permission::DownloadFiles])
        .await;
    assert_eq!(answers().await, all(200));
    // Auch dann soll der Browser nichts Umbenanntes selbst öffnen.
    let renamed = alex.shown_attachment(message, 3).await;
    let disposition = renamed.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    server.allow(&[Permission::WriteChat]).await;
    assert_eq!(answers().await, all(404));
}

#[tokio::test]
async fn reading_a_file_does_not_allow_downloading_it() {
    let server = Server::start(&[Permission::ReadFiles]).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let kims = device(&server, KIM).await;
    let plan = kim.upload(b"Plan").await;
    add_file(&kims, PLAN, "Plan.pdf", plan).await;

    // Ohne Freigabe erfährt Alex auch mit dem Recht nichts von der Datei.
    let read_and_download = [Permission::ReadFiles, Permission::DownloadFiles];
    server.allow(&read_and_download).await;
    assert_eq!(alex.download(PLAN, "").await.status, 404);
    share_plan(&server, true).await;
    assert_eq!(alex.download(PLAN, "").await.body, b"Plan");

    server.allow(&[Permission::ReadFiles]).await;
    assert_eq!(alex.download(PLAN, "").await.status, 403);
    server.allow(&[Permission::DownloadFiles]).await;
    assert_eq!(alex.download(PLAN, "").await.status, 404);
}

#[tokio::test]
async fn seen_file_cannot_be_saved_through_another_project() {
    const OWN: Id = Id::from_u128(11);
    const EDIT_ONLY: &[Permission] = &[
        Permission::ReadProjects,
        Permission::EditProjects,
        Permission::ReadFiles,
        Permission::WriteFiles,
    ];
    let server = Server::start(EDIT_ONLY).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let plan = kim.upload(b"Archiv").await;
    add_file(&kims, PLAN, "Archiv.zip", plan).await;
    share_plan(&server, true).await;
    assert_eq!(alex.download(PLAN, "").await.status, 403);

    // In einem eigenen Projekt ist Alex Owner und darf dort alles.
    let project = ObjectRef {
        project: OWN,
        object: OWN,
    };
    alexs.write(project, "title", "Eigenes").await;
    sent(&alexs).await;
    let name = FileName::new("Archiv.zip").unwrap();
    for action in FileNode::create_file(&name, None, plan) {
        let file = ObjectRef {
            project: OWN,
            object: COPY,
        };
        alexs.change(file, action).await;
    }
    sent(&alexs).await;
    assert_eq!(refusals(&alexs).await, [Refusal::ContentMissing]);
    let request = format!("GET /api/files/content?project={OWN}&entry={COPY}");
    assert_ne!(alex.send(&request, "", b"").await.status, 200);

    // Auch der Weg über eine Direktnachricht ist zu.
    server
        .allow(&[EDIT_ONLY, &[Permission::WriteDirect]].concat())
        .await;
    let message = Id::from_u128(201);
    say(&alexs, message, ChatTarget::Person(KIM), &[plan]).await;
    assert_eq!(refusals(&alexs).await, [Refusal::ContentMissing; 2]);

    // Beim Hochladen verrät der Server nicht, dass er den Inhalt schon hat.
    assert_eq!(alex.begin(plan).await.json(), receiving(0));

    // Im selben Projekt darf Alex die Datei weiter kopieren.
    add_file(&alexs, COPY, "Kopie.zip", plan).await;
    assert_eq!(refusals(&alexs).await.len(), 2);
    assert_eq!(alex.download(COPY, "").await.status, 403);
}

const GDTF: &[Permission] = &[
    Permission::ReadGdtf,
    Permission::WriteGdtf,
    Permission::DeleteGdtf,
    Permission::DownloadFiles,
];

/// Trägt eine Datei so in die GDTF-Ablage ein wie die Oberfläche.
async fn add_gdtf(device: &Device, content: FileContent, details: &GdtfDetails) {
    let history = device.store.load().await.unwrap();
    for action in GdtfFile::add(&history, content, details) {
        device.change(GdtfFile::object(content), action).await;
    }
    sent(device).await;
}

async fn download_gdtf(client: &Client<'_>, content: FileContent) -> Reply {
    let id = GdtfFile::object(content).object;
    let request = format!("GET /api/gdtf/content?file={id}");
    client.send(&request, "", b"").await
}

async fn sees_gdtf(device: &Device, count: usize) {
    eventually("die Ablage ist auf dem Gerät", async || {
        let history = device.store.load().await.unwrap();
        (GdtfFixture::all(&history).len() == count).then_some(())
    })
    .await;
}

async fn refusals(device: &Device) -> Vec<Refusal> {
    let refused = device.store.refused().await.unwrap();
    refused.into_iter().map(|(_, refusal)| refusal).collect()
}

#[tokio::test]
async fn gdtf_files_are_shared_with_everyone_who_may_read_them() {
    let server = Server::start(GDTF).await;
    let (kim, alex) = (
        Client::new(&server, KIM).await,
        Client::new(&server, ALEX).await,
    );
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let bytes = gdtf("Spot 1");
    let details = ep_gdtf::read(&bytes).unwrap();
    let spot = alex.upload(&bytes).await;
    assert_eq!(download_gdtf(&kim, spot).await.status, 404);
    add_gdtf(&alexs, spot, &details).await;
    sees_gdtf(&kims, 1).await;

    let file = download_gdtf(&kim, spot).await;
    assert_eq!(file.status, 200);
    assert!(file.body == bytes);
    let disposition = file.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment"), "{disposition}");
    assert!(disposition.contains("Spot"), "{disposition}");

    // Gelöscht ist sie nicht mehr abrufbar, ihr Inhalt bleibt aber erhalten.
    kims.change(GdtfFile::object(spot), Action::Delete).await;
    sees_gdtf(&alexs, 0).await;
    assert_eq!(download_gdtf(&alex, spot).await.status, 404);
    let later = SystemTime::now() + 2 * WEEK;
    let removed = clean_files(&server.store, server.files(), later).await;
    assert_eq!(removed.unwrap().contents, 0);
    alexs.change(GdtfFile::object(spot), Action::Restore).await;
    sees_gdtf(&kims, 1).await;
    assert!(download_gdtf(&alex, spot).await.body == bytes);
    assert_eq!(refusals(&alexs).await, []);
}

#[tokio::test]
async fn same_gdtf_file_from_two_people_is_one_entry() {
    let server = Server::start(GDTF).await;
    let bytes = gdtf("Spot 1");
    let details = ep_gdtf::read(&bytes).unwrap();
    let mut devices = Vec::new();
    for person in [KIM, ALEX] {
        let spot = Client::new(&server, person).await.upload(&bytes).await;
        // Noch ohne Verbindung, damit keiner vom anderen weiß.
        let device = Device::new(&server, person).await;
        let history = device.store.load().await.unwrap();
        for action in GdtfFile::add(&history, spot, &details) {
            device.change(GdtfFile::object(spot), action).await;
        }
        devices.push(device);
    }
    for device in &mut devices {
        device.connect(&server.address()).await;
        sent(device).await;
    }
    for device in &devices {
        assert_eq!(refusals(device).await, []);
        eventually("beide Einträge sind da", async || {
            let history = device.store.load().await.unwrap();
            (history.iter().count() == 2).then_some(())
        })
        .await;
        let history = device.store.load().await.unwrap();
        let fixtures = GdtfFixture::all(&history);
        assert_eq!(fixtures.len(), 1);
        assert_eq!(fixtures[0].versions().len(), 1);
        let object = GdtfFile::object(content(&bytes));
        let snapshot = device.store.snapshot().await.unwrap();
        let may_resolve = |_: &ChangeContent| true;
        let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
        assert!(view.object(object).unwrap().conflicts().next().is_none());
    }
    assert_eq!(server.files().list().unwrap().len(), 1);
}

#[tokio::test]
async fn server_refuses_wrong_gdtf_files() {
    let server = Server::start(GDTF).await;
    let alex = Client::new(&server, ALEX).await;
    let alexs = device(&server, ALEX).await;
    let details = ep_gdtf::read(&gdtf("Spot 1")).unwrap();

    // Kein Archiv, ein anderes Gerät als angegeben und nie hochgeladen.
    let broken = alex.upload(b"kein GDTF").await;
    add_gdtf(&alexs, broken, &details).await;
    let other = alex.upload(&gdtf("Spot 2")).await;
    add_gdtf(&alexs, other, &details).await;
    add_gdtf(&alexs, content(&gdtf("Spot 1")), &details).await;
    let mut found = refusals(&alexs).await;
    found.sort_by_key(|refusal| refusal.to_string());
    let mut expected = [
        Refusal::InvalidGdtf,
        Refusal::InvalidGdtf,
        Refusal::ContentMissing,
    ];
    expected.sort_by_key(|refusal| refusal.to_string());
    assert_eq!(found, expected);
    for content in [broken, other] {
        assert_eq!(download_gdtf(&alex, content).await.status, 404);
    }
}

#[tokio::test]
async fn gdtf_rights_apply_on_the_server() {
    let server = Server::start(&[Permission::WriteGdtf]).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let kims = device(&server, KIM).await;
    let bytes = gdtf("Spot 1");
    let spot = kim.upload(&bytes).await;
    add_gdtf(&kims, spot, &ep_gdtf::read(&bytes).unwrap()).await;

    // Schreiben allein genügt zum Hochladen, aber nicht zum Lesen.
    assert_eq!(alex.begin(content(b"x")).await.status, 200);
    let alexs = device(&server, ALEX).await;
    alexs.online().await;
    sees_gdtf(&alexs, 0).await;
    let unknown = content(b"gibt es nicht");
    for permissions in [
        &[Permission::WriteGdtf][..],
        &[Permission::ReadGdtf],
        &[Permission::DownloadFiles],
    ] {
        server.allow(permissions).await;
        // Ob es die Datei gibt, verrät die Antwort nicht.
        for content in [spot, unknown] {
            let status = download_gdtf(&alex, content).await.status;
            assert_eq!(status, 403, "{permissions:?}");
        }
    }
    assert_eq!(alex.begin(content(b"x")).await.status, 403);
    server
        .allow(&[Permission::ReadGdtf, Permission::DownloadFiles])
        .await;
    assert!(download_gdtf(&alex, spot).await.body == bytes);
    let bad = alex.send("GET /api/gdtf/content?file=x", "", b"").await;
    assert_eq!(bad.status, 400);

    sees_gdtf(&alexs, 1).await;
    alexs.change(GdtfFile::object(spot), Action::Delete).await;
    sent(&alexs).await;
    let missing = Refusal::MissingPermission(Permission::DeleteGdtf);
    assert_eq!(refusals(&alexs).await, [missing]);
    assert_eq!(download_gdtf(&kim, spot).await.status, 200);
}

const PLUGIN: Id = Id::from_u128(77);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nBeispiel";

fn plugin_page(images: Vec<PluginImage>) -> PluginDraft {
    PluginDraft {
        title: "Farbkreis: 1/2".into(),
        desk: "grandMA3".into(),
        images,
        ..PluginDraft::default()
    }
}

fn png(content: FileContent) -> PluginImage {
    PluginImage {
        content,
        format: ImageFormat::Png,
    }
}

async fn add_plugin(device: &Device, id: Id, page: &PluginDraft) {
    for action in page.check().unwrap().create() {
        device.change(Plugin::object(id), action).await;
    }
    sent(device).await;
}

fn plugin_version(number: &str, files: &[(&str, FileContent)]) -> PluginVersionDraft {
    let file = |(name, content): &(&str, FileContent)| PluginFile {
        name: FileName::new(name).unwrap(),
        content: *content,
    };
    PluginVersionDraft {
        number: number.into(),
        software: "2.1 oder neuer".into(),
        notes: "Neu".into(),
        files: files.iter().map(file).collect(),
    }
}

async fn add_version(device: &Device, id: Id, version: &PluginVersionDraft) {
    let history = device.store.load().await.unwrap();
    let action = version.check().unwrap().add(&history, id).unwrap();
    device.change(Plugin::object(id), action).await;
    sent(device).await;
}

async fn plugin_versions(device: &Device, count: usize) -> Vec<PluginVersion> {
    eventually("die Versionen sind auf dem Gerät", async || {
        let history = device.store.load().await.unwrap();
        let decisions = Decisions::default();
        let versions =
            PluginVersion::all(&ConflictView::new(&history, &decisions, &|_| false), PLUGIN);
        let present = versions
            .iter()
            .filter(|version| !version.is_deleted)
            .count();
        (present == count).then_some(versions)
    })
    .await
}

async fn get_plugin(client: &Client<'_>, version: Id, file: &str) -> Reply {
    let request = format!("GET /api/plugins/content?plugin={PLUGIN}&version={version}{file}");
    client.send(&request, "", b"").await
}

async fn get_image(client: &Client<'_>, image: FileContent) -> Reply {
    let hash = ContentHash::from_bytes(image.hash);
    let request = format!("GET /api/plugins/image?plugin={PLUGIN}&image={hash}");
    client.send(&request, "", b"").await
}

/// Setzt eine Antwort wieder zusammen, deren Länge vorher nicht feststand.
fn unchunk(mut body: &[u8]) -> Vec<u8> {
    let mut whole = Vec::new();
    loop {
        let end = body.windows(2).position(|part| part == b"\r\n").unwrap();
        let length = std::str::from_utf8(&body[..end]).unwrap();
        let length = usize::from_str_radix(length, 16).unwrap();
        if length == 0 {
            return whole;
        }
        let start = end + 2;
        whole.extend_from_slice(&body[start..start + length]);
        body = &body[start + length + 2..];
    }
}

#[tokio::test]
async fn plugin_comes_out_complete_and_unchanged() {
    let server = Server::start(&[
        Permission::ReadPlugins,
        Permission::WritePlugins,
        Permission::DeletePlugins,
        Permission::DownloadFiles,
    ])
    .await;
    let alex = Client::new(&server, ALEX).await;
    let kim = Client::new(&server, KIM).await;
    let (alexs, kims) = (device(&server, ALEX).await, device(&server, KIM).await);
    // Größer als ein Teil beim Senden, ein leeres und eins mit Umlaut im Namen.
    let contents = [
        ("Farbkreis.xml", noise(1_000_000, 7)),
        ("Farbkreis.lua", b"<script>alert(1)</script>".to_vec()),
        ("Lies mich für grandMA3.txt", Vec::new()),
    ];
    let mut files = Vec::new();
    for (name, bytes) in &contents {
        files.push((*name, alex.upload(bytes).await));
    }
    let picture = alex.upload(PNG).await;
    add_plugin(&alexs, PLUGIN, &plugin_page(vec![png(picture)])).await;
    add_version(&alexs, PLUGIN, &plugin_version("1.0", &files)).await;
    assert_eq!(refusals(&alexs).await, []);
    let version = plugin_versions(&kims, 1).await.remove(0);

    let reply = get_plugin(&kim, version.change, "").await;
    assert_eq!(reply.status, 200);
    let disposition = reply.header("content-disposition").unwrap();
    assert!(
        disposition.starts_with("attachment; filename=\"Farbkreis_ 1_2 1.0.zip\""),
        "{disposition}"
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(unchunk(&reply.body))).unwrap();
    assert_eq!(archive.len(), contents.len());
    for (index, (name, bytes)) in contents.iter().enumerate() {
        let mut file = archive.by_index(index).unwrap();
        assert_eq!(file.name().unwrap(), *name);
        let mut unpacked = Vec::new();
        file.read_to_end(&mut unpacked).unwrap();
        assert!(unpacked == *bytes, "{name}");

        let single = get_plugin(&kim, version.change, &format!("&file={index}")).await;
        assert_eq!(single.status, 200);
        assert!(single.body == *bytes, "{name}");
        let disposition = single.header("content-disposition").unwrap();
        assert!(disposition.starts_with("attachment"), "{disposition}");
        assert_eq!(
            single.header("content-type"),
            Some("application/octet-stream")
        );
    }
    let missing = get_plugin(&kim, version.change, "&file=3").await;
    assert_eq!(missing.status, 404);
    let shown = get_image(&kim, picture).await;
    assert!(shown.body == PNG);
    assert_eq!(shown.header("content-type"), Some("image/png"));
    let disposition = shown.header("content-disposition").unwrap();
    assert!(disposition.starts_with("inline"), "{disposition}");
    // Eine Datei des Plugins ist kein Bild.
    assert_eq!(get_image(&kim, files[1].1).await.status, 404);

    // Gelöscht ist sie nicht mehr abrufbar, ihr Inhalt bleibt aber erhalten.
    kims.change(Plugin::object(PLUGIN), version.delete()).await;
    plugin_versions(&alexs, 0).await;
    assert_eq!(get_plugin(&alex, version.change, "").await.status, 404);
    let later = SystemTime::now() + 2 * WEEK;
    let removed = clean_files(&server.store, server.files(), later).await;
    assert_eq!(removed.unwrap().contents, 0);
    alexs
        .change(Plugin::object(PLUGIN), version.restore())
        .await;
    sent(&alexs).await;
    plugin_versions(&kims, 1).await;
    assert_eq!(get_plugin(&kim, version.change, "").await.status, 200);

    kims.change(Plugin::object(PLUGIN), Action::Delete).await;
    sent(&kims).await;
    assert_eq!(get_plugin(&kim, version.change, "").await.status, 404);
    assert_eq!(get_image(&kim, picture).await.status, 404);
}

/// Beide Geräte wissen noch nichts voneinander.
#[tokio::test]
async fn second_plugin_with_the_same_number_is_refused_even_when_written_first() {
    let server = Server::start(&[Permission::ReadPlugins, Permission::WritePlugins]).await;
    let (alex, kim) = (
        Client::new(&server, ALEX).await,
        Client::new(&server, KIM).await,
    );
    let alexs = device(&server, ALEX).await;
    add_plugin(&alexs, PLUGIN, &plugin_page(Vec::new())).await;
    let mut kims = device(&server, KIM).await;
    eventually("Kim kennt das Plugin", async || {
        let history = kims.store.load().await.unwrap();
        Plugin::find(&history, PLUGIN).filter(|plugin| !plugin.desk.is_empty())
    })
    .await;
    kims.disconnect();

    let early = kim.upload(b"von Kim").await;
    let late = alex.upload(b"von Alex").await;
    let history = kims.store.load().await.unwrap();
    let version = plugin_version("1.0", &[("a.lua", early)]).check().unwrap();
    let action = version.add(&history, PLUGIN).unwrap();
    kims.change(Plugin::object(PLUGIN), action).await;
    add_version(&alexs, PLUGIN, &plugin_version("v1.0", &[("a.lua", late)])).await;

    kims.connect(&server.address()).await;
    sent(&kims).await;
    assert_eq!(refusals(&kims).await, [Refusal::PluginNumberTaken]);
    let (_, versions) = server.store.plugin(PLUGIN).await.unwrap().unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].details.files()[0].content, late);
}

fn same_refusals(mut found: Vec<Refusal>, mut expected: Vec<Refusal>) -> bool {
    found.sort_by_key(ToString::to_string);
    expected.sort_by_key(ToString::to_string);
    found == expected
}

#[tokio::test]
async fn server_refuses_wrong_images_and_foreign_contents() {
    let server = Server::start(&[Permission::ReadPlugins, Permission::WritePlugins]).await;
    let (alex, kim) = (
        Client::new(&server, ALEX).await,
        Client::new(&server, KIM).await,
    );
    let alexs = device(&server, ALEX).await;
    let svg = alex.upload(b"<svg onload='alert(1)'/>").await;
    let empty = alex.upload(b"").await;
    let picture = alex.upload(PNG).await;
    let jpeg = PluginImage {
        format: ImageFormat::Jpeg,
        ..png(picture)
    };
    let wrong_size = FileContent {
        size: picture.size + 1,
        ..picture
    };
    let foreign = kim.upload(b"\x89PNG\r\n\x1a\nvon Kim").await;
    for (number, image, expected) in [
        (101, png(svg), Refusal::InvalidPlugin),
        (102, png(empty), Refusal::InvalidPlugin),
        (103, jpeg, Refusal::InvalidPlugin),
        (104, png(wrong_size), Refusal::ContentMissing),
        (105, png(foreign), Refusal::ContentMissing),
    ] {
        let mut before = refusals(&alexs).await;
        let page = plugin_page(vec![png(picture), image]);
        let page = page.check();
        // Dasselbe Bild zweimal lehnt schon die Prüfung ab.
        let page = page.unwrap_or_else(|_| plugin_page(vec![image]).check().unwrap());
        for action in page.create() {
            let object = Plugin::object(Id::from_u128(number));
            alexs.change(object, action).await;
        }
        sent(&alexs).await;
        let refused = refusals(&alexs).await;
        before.push(expected);
        assert!(same_refusals(refused, before), "{number}");
    }
    add_plugin(&alexs, PLUGIN, &plugin_page(vec![png(picture)])).await;
    let mut before = refusals(&alexs).await;
    add_version(&alexs, PLUGIN, &plugin_version("1", &[("a.lua", foreign)])).await;
    let refused = refusals(&alexs).await;
    before.push(Refusal::ContentMissing);
    assert!(same_refusals(refused, before));

    // Das Bild von Alex ist schon auf der Seite. Kim darf es dort behalten.
    let kims = device(&server, KIM).await;
    let plugin = eventually("Kim kennt das Plugin", async || {
        let history = kims.store.load().await.unwrap();
        Plugin::find(&history, PLUGIN).filter(|plugin| !plugin.images.is_empty())
    })
    .await;
    let page = plugin_page(vec![png(foreign), png(picture)])
        .check()
        .unwrap();
    for action in page.update(&plugin, Some(&plugin)).unwrap() {
        kims.change(Plugin::object(PLUGIN), action).await;
    }
    sent(&kims).await;
    assert_eq!(refusals(&kims).await, []);
}

#[tokio::test]
async fn plugin_rights_apply_on_the_server() {
    let server = Server::start(&[Permission::WritePlugins]).await;
    let alex = Client::new(&server, ALEX).await;
    let kim = Client::new(&server, KIM).await;
    let kims = device(&server, KIM).await;
    let lua = kim.upload(b"return 1").await;
    let picture = kim.upload(PNG).await;
    // Kim darf nicht lesen. Deshalb entsteht alles auf einmal, bevor der Server es
    // vom Gerät nimmt.
    let mut kims = kims;
    kims.disconnect();
    let page = plugin_page(vec![png(picture)]).check().unwrap();
    for action in page.create() {
        kims.change(Plugin::object(PLUGIN), action).await;
    }
    let history = kims.store.load().await.unwrap();
    let version = plugin_version("1", &[("a.lua", lua)]).check().unwrap();
    let action = version.add(&history, PLUGIN).unwrap();
    kims.change(Plugin::object(PLUGIN), action).await;
    kims.connect(&server.address()).await;
    sent(&kims).await;
    assert_eq!(refusals(&kims).await, []);
    let (_, versions) = server.store.plugin(PLUGIN).await.unwrap().unwrap();
    let version = versions[0].change;

    let unknown = Id::from_u128(999);
    for (permission, sees_image) in [
        (Permission::WritePlugins, false),
        (Permission::DeletePlugins, false),
        (Permission::DownloadFiles, false),
        (Permission::ReadPlugins, true),
    ] {
        server.allow(&[permission]).await;
        // Ob es die Version gibt, verrät die Antwort nicht.
        for version in [version, unknown] {
            for file in ["", "&file=0"] {
                let status = get_plugin(&alex, version, file).await.status;
                assert_eq!(status, 403, "{permission:?}");
            }
        }
        let status = get_image(&alex, picture).await.status;
        assert_eq!(status, if sees_image { 200 } else { 403 }, "{permission:?}");
    }
    assert_eq!(alex.begin(content(b"x")).await.status, 403);
    server
        .allow(&[Permission::ReadPlugins, Permission::DownloadFiles])
        .await;
    assert!(get_plugin(&alex, version, "&file=0").await.body == b"return 1");
    assert_eq!(get_plugin(&alex, unknown, "").await.status, 404);
    for bad in ["plugin=x&version=1", "plugin=1", ""] {
        let request = format!("GET /api/plugins/content?{bad}");
        assert_eq!(alex.send(&request, "", b"").await.status, 400, "{bad}");
    }

    let alexs = device(&server, ALEX).await;
    let known = plugin_versions(&alexs, 1).await.remove(0);
    alexs.change(Plugin::object(PLUGIN), known.delete()).await;
    alexs.change(Plugin::object(PLUGIN), Action::Delete).await;
    sent(&alexs).await;
    let missing = Refusal::MissingPermission(Permission::DeletePlugins);
    assert_eq!(refusals(&alexs).await, [missing, missing]);
    assert_eq!(get_plugin(&alex, version, "").await.status, 200);
}

/// Alex ist Owner eines Projekts und darf dort alles.
#[tokio::test]
async fn owning_a_project_does_not_open_the_gdtf_library() {
    const EDIT: [Permission; 2] = [Permission::ReadProjects, Permission::EditProjects];
    let server = Server::start(&EDIT).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let bytes = gdtf("Spot 1");
    let spot = kim.upload(&bytes).await;
    add_gdtf(&kims, spot, &ep_gdtf::read(&bytes).unwrap()).await;

    let project = Project::object(PROJECT);
    alexs.write(project, "name", "Gala").await;
    sent(&alexs).await;
    assert_eq!(refusals(&alexs).await, []);
    sees_gdtf(&alexs, 0).await;
    assert_eq!(download_gdtf(&alex, spot).await.status, 403);

    // Hochladen darf Alex für das Projekt, aber nicht in die Ablage.
    let bytes = gdtf("Spot 2");
    let other = alex.upload(&bytes).await;
    add_gdtf(&alexs, other, &ep_gdtf::read(&bytes).unwrap()).await;
    let missing = Refusal::MissingPermission(Permission::WriteGdtf);
    assert_eq!(refusals(&alexs).await, [missing]);

    // Auch „Dateien herunterladen“ aus dem Projekt hilft hier nicht.
    server.allow(&[Permission::ReadGdtf]).await;
    sees_gdtf(&alexs, 1).await;
    assert_eq!(download_gdtf(&alex, spot).await.status, 403);
    server
        .allow(&[Permission::ReadGdtf, Permission::DownloadFiles])
        .await;
    assert!(download_gdtf(&alex, spot).await.body == gdtf("Spot 1"));
}

#[tokio::test]
async fn seeing_a_file_is_enough_to_show_it() {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nBildpunkte";
    const ZIP: &[u8] = b"PK\x03\x04\x14\0\0\0Showfile";
    const HTML: &[u8] = b"<script>1</script>";
    let server = Server::start(&[Permission::ReadFiles]).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let kims = device(&server, KIM).await;
    server.allow(&[Permission::ReadFiles]).await;
    let first = kim.upload(ZIP).await;
    add_file(&kims, PLAN, "Alles.zip", first).await;
    share_plan(&server, true).await;

    let text = "text/plain; charset=utf-8";
    for (name, bytes, kind) in [
        ("Foto.png", PNG, Some("image/png")),
        ("Probe.webm", b"\x1a\x45\xdf\xa3Film", Some("video/webm")),
        ("Ansage.mp3", b"ID3\x04\0Ton", Some("audio/mpeg")),
        ("Plan.pdf", b"%PDF-1.7 Plan", Some("application/pdf")),
        ("Patch.csv", b"Kanal;1", Some(text)),
        // Direkt geöffnet wird daraus trotzdem keine Seite.
        ("Seite.txt", HTML, Some(text)),
        ("Alles.zip", ZIP, None),
        ("Seite.html", HTML, None),
        // Umbenennen hilft nicht.
        ("Alles.png", ZIP, None),
        ("Alles.mp4", ZIP, None),
        ("Alles.txt", ZIP, None),
    ] {
        let content = kim.upload(bytes).await;
        add_file(&kims, PLAN, name, content).await;
        let reply = alex.show(PLAN, "").await;
        let status = if kind.is_some() { 200 } else { 403 };
        assert_eq!(reply.status, status, "{name}");
        assert_eq!(alex.download(PLAN, "").await.status, 403, "{name}");
        // Auch ein Teil verrät nichts.
        let part = alex.show(PLAN, "Range: bytes=5-\r\n").await;
        if status == 200 {
            assert_eq!(reply.body, bytes, "{name}");
            assert_eq!(part.body, &bytes[5..], "{name}");
            assert_eq!(reply.header("content-type"), kind, "{name}");
            let nosniff = reply.header("x-content-type-options");
            assert_eq!(nosniff, Some("nosniff"), "{name}");
        } else {
            assert_eq!(part.status, 403, "{name}");
        }
    }

    // Wer herunterladen darf, bekommt auch zum Ansehen alles.
    server
        .allow(&[Permission::ReadFiles, Permission::DownloadFiles])
        .await;
    let reply = alex.show(PLAN, "").await;
    assert_eq!(reply.body, ZIP);
    // Was die App nicht zeigt, soll auch der Browser nur speichern.
    let disposition = reply.header("content-disposition").unwrap();
    assert!(disposition.starts_with("attachment; "), "{disposition}");

    // Wer die Datei nicht sieht, erfährt nichts von ihr.
    let picture = kim.upload(PNG).await;
    add_file(&kims, PLAN, "Foto.png", picture).await;
    server.allow(&[Permission::DownloadFiles]).await;
    assert_eq!(alex.show(PLAN, "").await.status, 404);
    server.allow(&[Permission::ReadFiles]).await;
    assert_eq!(alex.show(COPY, "").await.status, 404);
    share_plan(&server, false).await;
    assert_eq!(alex.show(PLAN, "").await.status, 404);
}

/// Alex ist Owner eines Projekts und darf dort alles.
#[tokio::test]
async fn owning_a_project_does_not_open_the_plugins() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let kim = Client::new(&server, KIM).await;
    let alex = Client::new(&server, ALEX).await;
    let (kims, alexs) = (device(&server, KIM).await, device(&server, ALEX).await);
    let lua = kim.upload(b"return 1").await;
    let picture = kim.upload(PNG).await;
    add_plugin(&kims, PLUGIN, &plugin_page(vec![png(picture)])).await;
    add_version(&kims, PLUGIN, &plugin_version("1", &[("a.lua", lua)])).await;
    let (_, versions) = server.store.plugin(PLUGIN).await.unwrap().unwrap();
    let version = versions[0].change;

    let project = Project::object(PROJECT);
    alexs.write(project, "name", "Gala").await;
    sent(&alexs).await;
    assert_eq!(refusals(&alexs).await, []);
    plugin_versions(&alexs, 0).await;
    assert_eq!(get_plugin(&alex, version, "").await.status, 403);
    assert_eq!(get_image(&alex, picture).await.status, 403);

    let page = plugin_page(Vec::new()).check().unwrap();
    let object = Plugin::object(Id::from_u128(78));
    alexs.change(object, page.create().remove(0)).await;
    sent(&alexs).await;
    let missing = Refusal::MissingPermission(Permission::WritePlugins);
    assert_eq!(refusals(&alexs).await, [missing]);

    // Auch „Dateien herunterladen“ aus dem Projekt hilft hier nicht.
    server.allow(&[Permission::ReadPlugins]).await;
    plugin_versions(&alexs, 1).await;
    assert_eq!(get_plugin(&alex, version, "").await.status, 403);
    assert!(get_image(&alex, picture).await.body == PNG);
}
