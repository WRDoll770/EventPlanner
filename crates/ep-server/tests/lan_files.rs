//! Prüft am echten Server, welche Dateien Geräte und der PC für die Zeit ohne
//! Hauptserver bekommen.

mod common;

use common::{ALEX, Answer, Device, KIM, PATIENCE, Server, eventually, http, noise, put_file};
use ep_core::{FileContent, FileName, FileNode, Id, LanAccess, Permission, Project};
use ep_store::ContentHash;
use ep_sync::{
    ContentKey, DeviceProof, FileListRequest, KnownFileList, PassRequest, ProjectFileList,
    PublicKey, Revision, SecretKey, SignedLanAccess, Stock, StockReport, StockRequest,
    client::device_key,
    lan_cipher::{FileCipher, PIECE, sealed_size},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const GALA: Id = Id::from_u128(10);
const OTHER: Id = Id::from_u128(11);
const FOLDER: Id = Id::from_u128(100);
const PLAN: Id = Id::from_u128(101);
const ARCHIVE: Id = Id::from_u128(102);
const FAKE: Id = Id::from_u128(103);
const EMPTY: Id = Id::from_u128(104);
const PC: u8 = 1;
const READ: &[Permission] = &[Permission::ReadProjects, Permission::ReadFiles];

fn device(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

/// Ein Projekt mit einigen Dateien und Kims PC als temporärem Server.
struct Setup {
    server: Server,
    author: Device,
    key: PublicKey,
    kim: String,
    alex: String,
    plan: Vec<u8>,
}

impl Setup {
    async fn new(permissions: &[Permission]) -> Self {
        let server = Server::start(permissions).await;
        let mut author = Device::new(&server, KIM).await;
        author.connect(&server.address()).await;
        for (project, name) in [(GALA, "Gala"), (OTHER, "Messe")] {
            author.write(Project::object(project), "name", name).await;
        }
        let folder = FileNode::create_folder(&FileName::new("Pläne").unwrap(), None);
        for action in folder {
            author.change(FileNode::object(GALA, FOLDER), action).await;
        }
        let plan = [b"%PDF-".to_vec(), noise(3 * PIECE as usize, 1)].concat();
        let this = Self {
            key: device_key(&server.store).await.unwrap().public(),
            kim: server.cookie(KIM).await,
            alex: server.cookie(ALEX).await,
            server,
            author,
            plan,
        };
        this.add(GALA, PLAN, "Plan.pdf", &this.plan).await;
        this.add(GALA, ARCHIVE, "Alles.zip", b"PK\x03\x04").await;
        // Ein umbenanntes Archiv.
        this.add(GALA, FAKE, "Notiz.txt", b"PK\x03\x04\x00").await;
        this.add(GALA, EMPTY, "leer.dat", b"").await;
        this.add(OTHER, Id::from_u128(200), "Messe.pdf", b"%PDF-Messe")
            .await;
        this
    }

    async fn add(&self, project: Id, id: Id, name: &str, bytes: &[u8]) {
        let content = content(bytes);
        put_file(self.server.files(), bytes);
        self.server.has_uploaded(KIM, content).await;
        let folder = (project == GALA).then_some(FOLDER);
        let actions = FileNode::create_file(&FileName::new(name).unwrap(), folder, content);
        for action in actions {
            let file = FileNode::object(project, id);
            self.author.change(file, action).await;
        }
        eventually("der Server hat die Datei", async || {
            self.author.waiting().await.is_empty().then_some(())
        })
        .await;
    }

    async fn send(&self, method: &str, path: &str, cookie: &str, body: Value) -> Answer {
        http(self.server.socket_address(), method, path, cookie, &body).await
    }

    /// Legt Kims PC fest.
    async fn choose(&self, projects: &[Id]) {
        let pass = PassRequest::new(&device(PC), self.key, KIM);
        let path = "/api/device-pass";
        let answer = self.send("POST", path, &self.kim, json!(pass)).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let projects: Vec<_> = projects.iter().map(Id::to_string).collect();
        let choice =
            json!({ "device": device(PC).public().id().to_string(), "projects": projects });
        let path = "/api/temp-server";
        let answer = self.send("PUT", path, &self.kim, choice).await;
        assert_eq!(answer.status, 204, "{}", answer.body);
    }

    async fn share(&self, entry: Id, enabled: bool) {
        let body = json!({
            "project": GALA.to_string(),
            "entry": entry.to_string(),
            "account": ALEX.to_string(),
            "enabled": enabled,
        });
        let path = "/api/files/shares";
        let answer = self.send("PUT", path, &self.kim, body).await;
        assert_eq!(answer.status, 204, "{}", answer.body);
    }

    fn proof(&self, number: u8, account: Id) -> DeviceProof {
        DeviceProof::new(&device(number), self.key, account)
    }

    /// Fragt mit Alex' App nach ihren Listen.
    async fn lists(&self, known: Vec<KnownFileList>) -> Vec<ProjectFileList> {
        let proof = self.proof(2, ALEX);
        let request = json!(FileListRequest { proof, known });
        let path = "/api/lan-files/access";
        let answer = self.send("POST", path, &self.alex, request).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        serde_json::from_value(answer.body).unwrap()
    }

    /// Was Alex aus dem einzigen bereitgestellten Projekt bekommt.
    async fn list(&self) -> (LanAccess, Vec<ContentKey>) {
        let mut lists = self.lists(Vec::new()).await;
        assert_eq!(lists.len(), 1);
        let list = lists.remove(0).list.unwrap();
        let access = SignedLanAccess::open_all(&list.access, &[self.key]).unwrap();
        assert_eq!(access.device, device(2).public().into());
        assert_eq!(access.project, GALA);
        assert!(
            access
                .contents
                .iter()
                .eq(list.keys.iter().map(|key| &key.id))
        );
        (access, list.keys)
    }

    async fn ask_stock(&self, number: u8, account: Id, known: Option<Revision>) -> Answer {
        let proof = self.proof(number, account);
        let cookie = if account == KIM {
            &self.kim
        } else {
            &self.alex
        };
        let request = json!(StockRequest {
            proof,
            known,
            report: None
        });
        let path = "/api/lan-files/contents";
        self.send("POST", path, cookie, request).await
    }

    async fn stock(&self, known: Option<Revision>) -> Option<Stock> {
        let answer = self.ask_stock(PC, KIM, known).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        serde_json::from_value(answer.body).unwrap()
    }

    /// Lädt so wie der PC. Der Kopf der Antwort steht vor dem Inhalt.
    async fn load(
        &self,
        number: u8,
        cookie: &str,
        id: Id,
        headers: &str,
    ) -> (u16, String, Vec<u8>) {
        let account = if cookie == self.kim { KIM } else { ALEX };
        let proof = json!(self.proof(number, account));
        let (device, signature) = (&proof["device"], &proof["signature"]);
        let path = format!(
            "/api/lan-files/content?id={id}&device={}&signature={}",
            device.as_str().unwrap(),
            signature.as_str().unwrap()
        );
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Cookie: {cookie}\r\n{headers}\r\n"
        );
        let address = self.server.socket_address();
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        let reading = stream.read_to_end(&mut answer);
        tokio::time::timeout(PATIENCE, reading)
            .await
            .unwrap()
            .unwrap();
        let end = answer.windows(4).position(|part| part == b"\r\n\r\n");
        let body = answer.split_off(end.unwrap() + 4);
        let head = String::from_utf8(answer).unwrap().to_lowercase();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head, body)
    }
}

fn content(bytes: &[u8]) -> FileContent {
    FileContent {
        hash: *ContentHash::of(bytes).as_bytes(),
        size: bytes.len() as u64,
    }
}

fn open(key: &ContentKey, sealed: &[u8]) -> Vec<u8> {
    let cipher = FileCipher::new(&key.key, key.content.size).unwrap();
    let mut file = Vec::new();
    for number in 0..cipher.pieces() {
        let place = cipher.sealed(number);
        let mut piece = sealed[place.start as usize..place.end as usize].to_vec();
        cipher.open(number, &mut piece).unwrap();
        file.extend(piece);
    }
    file
}

/// Welche Inhalte in der Liste stehen, und ob sie nur zum Ansehen da sind.
fn shown(keys: &[ContentKey]) -> Vec<(u64, bool)> {
    let mut found: Vec<_> = keys
        .iter()
        .map(|key| (key.content.size, key.show_only))
        .collect();
    found.sort_unstable();
    found
}

#[tokio::test]
async fn list_shows_exactly_what_the_person_may_see() {
    let setup = Setup::new(READ).await;
    assert_eq!(setup.lists(Vec::new()).await, [], "kein PC festgelegt");
    setup.choose(&[GALA]).await;
    let size = setup.plan.len() as u64;

    let (access, keys) = setup.list().await;
    assert_eq!((access.entries.len(), keys.len()), (0, 0));
    assert!(!access.sees_all);

    // Ohne „Dateien herunterladen“ nur, was die App selbst zeigt.
    setup.share(FOLDER, true).await;
    let (access, keys) = setup.list().await;
    let expected = [
        (FOLDER, None),
        (PLAN, Some(FOLDER)),
        (ARCHIVE, Some(FOLDER)),
        (FAKE, Some(FOLDER)),
        (EMPTY, Some(FOLDER)),
    ];
    assert_eq!(access.entries, expected.into());
    assert_eq!(shown(&keys), [(size, true)]);

    let more = [READ, &[Permission::DownloadFiles]].concat();
    setup.server.allow(&more).await;
    let all = [(0, false), (4, false), (5, false), (size, false)];
    assert_eq!(shown(&setup.list().await.1), all);

    setup.share(FOLDER, false).await;
    setup.share(PLAN, true).await;
    let (access, keys) = setup.list().await;
    assert_eq!(access.entries, [(PLAN, Some(FOLDER))].into());
    assert_eq!(shown(&keys), [(size, false)]);

    let more = [more, vec![Permission::ViewAllFiles]].concat();
    setup.server.allow(&more).await;
    let (access, keys) = setup.list().await;
    assert!(access.sees_all);
    assert_eq!((access.entries.len(), keys.len()), (5, 4));

    // Ohne „Dateien lesen“ gibt es keine Liste, auch keine leere.
    setup.server.allow(&[Permission::DownloadFiles]).await;
    assert_eq!(setup.lists(Vec::new()).await, []);
}

#[tokio::test]
async fn unchanged_list_is_not_sent_again() {
    let setup = Setup::new(READ).await;
    setup.choose(&[GALA, OTHER]).await;
    setup.share(PLAN, true).await;
    let known: Vec<_> = (setup.lists(Vec::new()).await.into_iter())
        .map(|project| project.list.unwrap().known)
        .collect();
    assert_eq!(known.len(), 2);
    let again = setup.lists(known.clone()).await;
    let unchanged = [GALA, OTHER].map(|project| ProjectFileList::new(project, None));
    assert_eq!(again, unchanged);

    setup.share(ARCHIVE, true).await;
    let changed = setup.lists(known).await;
    let changed: Vec<_> = changed
        .iter()
        .map(|project| (project.project(), project.list.is_some()))
        .collect();
    assert_eq!(changed, [(GALA, true), (OTHER, false)]);
}

#[tokio::test]
async fn pc_loads_encrypted_contents_that_only_the_list_opens() {
    let setup = Setup::new(&[READ, &[Permission::DownloadFiles]].concat()).await;
    setup.choose(&[GALA]).await;
    setup.share(FOLDER, true).await;
    let (_, keys) = setup.list().await;
    let stock = setup.stock(None).await.unwrap();
    // Die kleinsten zuerst, und nur aus dem gewählten Projekt.
    let sizes: Vec<_> = stock.contents.iter().map(|content| content.size).collect();
    let plan_size = sealed_size(setup.plan.len() as u64).unwrap();
    assert_eq!(sizes, [16, 20, 21, plan_size]);

    let mut files = Vec::new();
    for stocked in &stock.contents {
        let (status, _, sealed) = setup.load(PC, &setup.kim, stocked.id(), "").await;
        assert_eq!((status, sealed.len() as u64), (200, stocked.size));
        let key = keys.iter().find(|key| key.id == stocked.id()).unwrap();
        let file = open(key, &sealed);
        assert_eq!(content(&file), key.content);
        files.push(file);
    }
    assert!(files[3] == setup.plan);

    // Fortsetzen an beliebiger Stelle.
    let plan = stock.contents[3].id();
    let (_, _, whole) = setup.load(PC, &setup.kim, plan, "").await;
    let piece = PIECE as usize + 16;
    for (start, end) in [
        (0, 1),
        (5, piece),
        (piece - 1, piece + 1),
        (piece, 2 * piece),
        (whole.len() - 3, whole.len()),
        (7, whole.len()),
    ] {
        let range = format!("Range: bytes={start}-{}\r\n", end - 1);
        let (status, head, part) = setup.load(PC, &setup.kim, plan, &range).await;
        assert_eq!(status, 206);
        assert!(part == whole[start..end], "{start}..{end}");
        let place = format!("content-range: bytes {start}-{}/{}", end - 1, whole.len());
        assert!(head.contains(&place), "{head}");
    }
    let behind = format!("Range: bytes={}-\r\n", whole.len());
    assert_eq!(setup.load(PC, &setup.kim, plan, &behind).await.0, 416);

    // Der PC selbst erfährt weder Namen noch Prüfsummen.
    let text = json!(stock).to_string();
    assert!(!text.contains("Plan") && !text.contains(&ContentHash::of(&setup.plan).to_string()));
}

#[tokio::test]
async fn stock_follows_files_and_chosen_projects() {
    let setup = Setup::new(READ).await;
    setup.choose(&[GALA]).await;
    let first = setup.stock(None).await.unwrap();
    assert_eq!(setup.stock(Some(first.revision)).await, None);

    // Eine neue Fassung ersetzt die alte.
    let old = first.contents[3].id();
    setup.add(GALA, PLAN, "Plan.pdf", b"%PDF-neu").await;
    let second = setup.stock(Some(first.revision)).await.unwrap();
    assert_eq!(second.contents.len(), 4);
    assert!(second.contents.iter().all(|content| content.id() != old));
    assert_eq!(setup.load(PC, &setup.kim, old, "").await.0, 404);
    let kept = |stock: &Stock| stock.contents[0];
    assert_eq!(kept(&first), kept(&second), "Kennungen bleiben gleich");

    setup.choose(&[OTHER]).await;
    let other = setup.stock(Some(second.revision)).await.unwrap();
    assert_eq!(other.contents.len(), 1);
    let gone = second.contents[0].id();
    assert_eq!(setup.load(PC, &setup.kim, gone, "").await.0, 404);
}

#[tokio::test]
async fn admin_sees_what_the_pc_holds() {
    let setup = Setup::new(READ).await;
    let overview = async || {
        let answer = setup.send("GET", "/api/temp-server", &setup.kim, Value::Null);
        answer.await.body
    };
    let sizes = overview().await["file_sizes"].clone();
    let gala = setup.plan.len() + 4 + 5;
    let expected = json!({ GALA.to_string(): gala, OTHER.to_string(): 10 });
    assert_eq!(sizes, expected);

    setup.choose(&[GALA]).await;
    assert_eq!(overview().await["chosen"]["files"], Value::Null);
    let report = StockReport {
        files: 3,
        size: 57,
        missing_files: 1,
        missing_size: 200_000,
        is_disk_full: true,
    };
    let send = async |number, account, cookie| {
        let proof = setup.proof(number, account);
        let request = json!(StockRequest {
            proof,
            known: None,
            report: Some(report)
        });
        let path = "/api/lan-files/contents";
        setup.send("POST", path, cookie, request).await.status
    };
    // Sonst könnte jemand dem Admin etwas vormachen.
    assert_eq!(send(2, ALEX, &setup.alex).await, 403);
    assert_eq!(overview().await["chosen"]["files"], Value::Null);
    assert_eq!(send(PC, KIM, &setup.kim).await, 200);
    let mut shown = overview().await["chosen"]["files"].clone();
    let time = shown.as_object_mut().unwrap().remove("reported_at");
    assert!(time.unwrap().as_u64().unwrap() > 0);
    assert_eq!(shown, json!(report));
}

#[tokio::test]
async fn nobody_else_gets_contents_or_foreign_lists() {
    let setup = Setup::new(&Permission::ALL).await;
    setup.choose(&[GALA]).await;
    let id = setup.stock(None).await.unwrap().contents[0].id();
    // Eine andere App derselben Person und die einer anderen.
    for (number, account) in [(3, KIM), (2, ALEX)] {
        assert_eq!(setup.ask_stock(number, account, None).await.status, 403);
        let cookie = if account == KIM {
            &setup.kim
        } else {
            &setup.alex
        };
        assert_eq!(setup.load(number, cookie, id, "").await.0, 403);
    }
    // Der Schlüssel des PCs gehört zu Kims Konto.
    assert_eq!(setup.load(PC, &setup.alex, id, "").await.0, 403);
    assert_eq!(setup.load(PC, "", id, "").await.0, 401);

    let path = "/api/lan-files/access";
    let request = |proof| {
        json!(FileListRequest {
            proof,
            known: Vec::new()
        })
    };
    let own = request(setup.proof(2, ALEX));
    assert_eq!(setup.send("POST", path, "", own).await.status, 401);
    for wrong in [
        setup.proof(2, KIM),
        setup.proof(PC, ALEX),
        DeviceProof::new(&device(2), device(9).public(), ALEX),
    ] {
        let answer = setup.send("POST", path, &setup.alex, request(wrong)).await;
        assert_eq!(answer.status, 403);
    }

    let gone = setup.send("DELETE", "/api/temp-server", &setup.kim, Value::Null);
    assert_eq!(gone.await.status, 204);
    assert_eq!(setup.ask_stock(PC, KIM, None).await.status, 403);
    assert_eq!(setup.load(PC, &setup.kim, id, "").await.0, 403);
}
