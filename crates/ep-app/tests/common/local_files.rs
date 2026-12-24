//! Dateien in Projekten ganz ohne Server und ihre Übernahme in ein Konto.

use ep_core::ProjectFiles;
use ep_json::{HandedFile, HandedFiles, HandedState};

use super::{
    offline_files::{LIGHT, Line, PLAN, SHOW, file_name, in_gala},
    *,
};

const PART: usize = 1024 * 1024;

fn content(bytes: &[u8]) -> FileContent {
    FileContent {
        hash: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    }
}

fn film() -> Vec<u8> {
    (0..5_000_000_u32).map(|at| (at % 253) as u8).collect()
}

impl App {
    /// Ohne Server, mit dem Projekt Gala. Im Ordner Licht liegt der Plan in zwei
    /// Fassungen, daneben die Show.
    async fn local() -> Self {
        let app = Self::with_times(quick()).await;
        app.backend.connect(None).await.unwrap();
        let light = FileNode::create_folder(&file_name("Licht"), None);
        let mut actions = vec![project(GALA, "Gala"), project(FAIR, "Messe")];
        actions.extend(light.into_iter().map(|action| (in_gala(LIGHT), action)));
        app.write(&actions).await;
        app.add_local(PLAN, "Plan.txt", Some(LIGHT), b"Plan").await;
        app.add_local(SHOW, "Show.webm", None, &film()).await;
        let new = app.store_local(b"Neuer Plan").await;
        let plan = FileNode::find(&app.state().await.current, in_gala(PLAN)).unwrap();
        let actions = plan.replace_content(Some(&plan), new).unwrap();
        app.write_file(PLAN, actions).await;
        app
    }

    /// Legt den Inhalt wie die Oberfläche in Teilen ab.
    async fn store_local(&self, bytes: &[u8]) -> FileContent {
        let content = content(bytes);
        for (at, part) in bytes.chunks(PART).enumerate() {
            let offset = (at * PART) as u64;
            let adding = self.backend.add_file_part(content, offset, part.to_vec());
            assert_eq!(adding.await.unwrap(), offset + part.len() as u64);
        }
        content
    }

    async fn add_local(&self, id: Id, name: &str, folder: Option<Id>, bytes: &[u8]) {
        let content = self.store_local(bytes).await;
        let create = FileNode::create_file(&file_name(name), folder, content);
        self.write_file(id, create).await;
    }

    async fn write_file(&self, id: Id, actions: impl IntoIterator<Item = Action>) {
        let actions = actions.into_iter().map(|action| (in_gala(id), action));
        self.write(&actions.collect::<Vec<_>>()).await;
    }

    async fn read_file(&self, id: Id, version: Option<Id>) -> Result<Vec<u8>, AppError> {
        self.backend.file_content(in_gala(id), version).await
    }

    /// Wartet wie die Oberfläche, bis `check` stimmt.
    async fn until_handed(&self, what: &str, check: impl Fn(&[HandedFile]) -> bool) {
        let mut last = HandedFiles::default();
        let waiting = async {
            loop {
                last = self.backend.handed_files(last.version).await.unwrap();
                if check(&last.files) {
                    return;
                }
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "Zu lange gewartet: {what}, {last:?}");
    }

    /// Wartet, bis nichts mehr hochlädt und der Server alles bestätigt hat.
    async fn until_all_handed(&self) {
        self.until_files(2).await;
        self.until_handed("alles übernommen", <[_]>::is_empty).await;
    }

    /// Wartet auf so viele Dateien in Gala, Ordner nicht mitgezählt.
    async fn until_files(&self, count: usize) {
        let is_there = async |_: &Overview| {
            let current = self.state().await.current;
            let files = ProjectFiles::from_history(&current, GALA);
            files.nodes.len() == count + 1 && self.state().await.waiting.is_empty()
        };
        self.until("die Dateien sind im Konto", is_there).await;
    }

    /// Aufgeräumt wird erst nach der letzten Meldung der App, darum sieht der Test selbst nach.
    async fn until_cleaned(&self) {
        let waiting = async {
            while self.local_contents() > 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = tokio::time::timeout(PATIENCE, waiting).await;
        assert!(result.is_ok(), "Zu lange gewartet: aufgeräumt");
    }

    async fn leave_server(&mut self) {
        let answer = self.send("DELETE", "api/session", Json::Null).await;
        assert_eq!(answer.status, 204);
        self.backend.connect(None).await.unwrap();
        self.account = None;
    }

    /// Liegt dieser Inhalt ganz auf diesem Rechner?
    fn has_local(&self, bytes: &[u8]) -> bool {
        fn has(folder: &std::path::Path, bytes: &[u8]) -> bool {
            let mut paths = fs::read_dir(folder).unwrap().map(|e| e.unwrap().path());
            paths.any(|path| match path.is_dir() {
                true => has(&path, bytes),
                false => fs::read(path).unwrap() == bytes,
            })
        }
        let store = self.folder.path().join("dateien-ohne-server");
        has(&store.join("contents"), bytes)
    }

    /// So viele Inhalte liegen ohne Server auf diesem Rechner.
    fn local_contents(&self) -> usize {
        contents(&self.folder.path().join("dateien-ohne-server"))
    }
}

/// So viele Dateien liegen irgendwo unter `contents` in dieser Ablage.
fn contents(store: &std::path::Path) -> usize {
    fn count(folder: &std::path::Path) -> usize {
        let entries = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap());
        let counts = entries.map(|entry| match entry.path() {
            path if path.is_dir() => count(&path),
            _ => 1,
        });
        counts.sum()
    }
    count(&store.join("contents"))
}

/// Alex hat die nötigen Rechte und ist in dieser App angemeldet.
async fn sign_in_alex(kim: &App, app: &mut App, address: &str) {
    app.backend.connect(Some(address)).await.unwrap();
    app.sign_in("Alex").await;
    allow(kim, app, &["read_projects", "edit_projects"]).await;
    // Mit der neuen Anmeldung kennt die App die Rechte sofort.
    app.sign_in("Alex").await;
    app.until_link(Link::Online).await;
}

/// Alles aus [`App::local`] kam genau einmal beim Server an, mit dem ganzen Verlauf.
async fn check_arrived(kim: &App, folder: &TempDir) {
    kim.until_files(2).await;
    assert_eq!(kim.read_file(PLAN, None).await.unwrap(), b"Neuer Plan");
    assert!(kim.read_file(SHOW, None).await.unwrap() == film());
    let state = kim.state().await;
    let plan = FileNode::find(&state.current, in_gala(PLAN)).unwrap();
    assert_eq!(plan.folder, Some(LIGHT));
    let version = first_version(&state);
    assert_eq!(kim.read_file(PLAN, version).await.unwrap(), b"Plan");
    let versions = state.history.iter().filter_map(|(change, _)| {
        let content = FileContent::of_change(change)?;
        Some((change.object, content))
    });
    assert_eq!(versions.count(), 3);
    assert_eq!(contents(&folder.path().join("files")), 3);
}

/// Die Kennung der ersten Fassung des Plans.
fn first_version(state: &Snapshot) -> Option<Id> {
    let mut changes = state.history.iter().map(|(change, _)| change);
    let first = changes.find(|c| FileContent::of_change(c) == Some(content(b"Plan")));
    first.map(|change| change.id)
}

#[tokio::test]
async fn file_without_a_server_opens_after_a_restart() {
    let app = App::local().await.restart().await;
    assert_eq!(app.place().await, Place::Local);
    assert_eq!(app.read_file(PLAN, None).await.unwrap(), b"Neuer Plan");
    let version = first_version(&app.state().await);
    assert_eq!(app.read_file(PLAN, version).await.unwrap(), b"Plan");
    let wrong = app.read_file(SHOW, version).await;
    assert!(matches!(wrong, Err(AppError::NoAttachment)), "{wrong:?}");

    let downloads = TempDir::new().unwrap();
    let (plan, folder) = (in_gala(PLAN), downloads.path());
    let saving = app.backend.save_file(plan, version, folder, "Alt.txt");
    let name = saving.await.unwrap();
    assert_eq!(fs::read(downloads.path().join(name)).unwrap(), b"Plan");

    let address = format!("api/files/content?project={GALA}&entry={SHOW}&show=true");
    let piece = media_piece(Some(&app.backend), &address, &range("bytes=4999990-")).await;
    assert_eq!(piece.status(), 206);
    assert_eq!(piece.body(), &film()[4_999_990..]);

    // Gelöschtes bleibt, darum hat es nach dem Wiederherstellen seinen Inhalt.
    app.write_file(PLAN, [Action::Delete]).await;
    let app = app.restart().await;
    app.write_file(PLAN, [Action::Restore]).await;
    assert_eq!(app.read_file(PLAN, None).await.unwrap(), b"Neuer Plan");
    assert_eq!(app.local_contents(), 3);
}

#[tokio::test]
async fn files_are_only_stored_here_without_a_server() {
    let folder = TempDir::new().unwrap();
    let (_server, kim) = server(&folder).await;
    let adding = kim.backend.add_file_part(content(b"a"), 0, b"a".to_vec());
    let refused = adding.await;
    assert!(
        matches!(refused, Err(AppError::InvalidRequest)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn handed_over_files_arrive_once_with_all_versions() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let mut app = App::local().await;
    sign_in_alex(&kim, &mut app, &server.address).await;
    let nothing = app.backend.handed_files(0).await.unwrap();
    assert_eq!(nothing.files, []);
    app.backend.hand_over(&[GALA].into()).await.unwrap();
    app.until_all_handed().await;
    check_arrived(&kim, &folder).await;
    assert!(app.state().await.refused.is_empty());
    // Erst jetzt geht die Kopie auf dem Rechner weg.
    app.until_cleaned().await;

    // Holt die Person das Projekt hier zurück, sagt die App, wo die Datei ist.
    app.leave_server().await;
    app.write(&[(Project::object(GALA), Action::Restore)]).await;
    let gone = app.read_file(PLAN, None).await;
    assert!(matches!(gone, Err(AppError::HandedOver)), "{gone:?}");
}

#[tokio::test]
async fn interrupted_hand_over_goes_on_after_a_restart() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let line = Line::to(&server.address).await;
    let mut app = App::local().await;
    sign_in_alex(&kim, &mut app, &line.address).await;
    line.allow(2_500_000);
    app.backend.hand_over(&[GALA].into()).await.unwrap();
    app.until_link(Link::Offline).await;
    app.until_handed("die Show fehlt noch", |files| {
        let mut files = files.iter();
        files.any(|file| file.name == "Show.webm" && file.state == HandedState::Waiting)
    })
    .await;
    // Was der Server noch nicht bestätigt hat, bleibt auf dem Rechner, auch nach einem
    // Neustart. Der kleine Plan kann schon vor dem Abbruch ganz fertig sein.
    let app = app.restart().await;
    let missing = app.backend.handed_files(0).await.unwrap().files;
    let is_missing = |id| {
        missing
            .iter()
            .any(|file| file.object() == Some(in_gala(id)))
    };
    assert!(app.has_local(&film()));
    assert!(app.has_local(b"Neuer Plan") || !is_missing(PLAN));
    assert!(app.local_contents() + contents(&folder.path().join("files")) >= 3);
    let kims = ProjectFiles::from_history(&kim.state().await.current, GALA);
    assert!(kims.nodes.values().all(|node| node.name != "Show.webm"));

    line.allow(u64::MAX);
    app.until_all_handed().await;
    check_arrived(&kim, &folder).await;
    assert_eq!(contents(&folder.path().join("files")), 3);
}

/// Alex lädt gerade die Show hoch und verliert dabei „Dateien lesen“, darf aber weiter
/// schreiben. Was der Server bestätigt, darf die App dann nicht behalten.
#[tokio::test]
async fn confirmed_file_is_done_even_if_the_person_may_no_longer_read_files() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let line = Line::to(&server.address).await;
    let mut app = App::local().await;
    sign_in_alex(&kim, &mut app, &line.address).await;
    let rights = ["read_files", "write_files"];
    allow(&kim, &app, &rights).await;
    line.allow(2_500_000);
    app.backend.hand_over(&[GALA].into()).await.unwrap();
    app.until_link(Link::Offline).await;
    kim.until_names(&["Gala"]).await;

    // Als Owner dürfte Alex weiter alles lesen.
    let people = format!("api/projects/{GALA}/access/people");
    for (person, enabled) in [(&kim, true), (&app, false)] {
        let path = format!("{people}/{}/owner", person.account.unwrap());
        let answer = kim.send("PUT", &path, json!({ "enabled": enabled })).await;
        assert_eq!(answer.status, 204, "{answer:?}");
    }
    let body = json!({
        "account": app.account.unwrap().to_string(),
        "permission": "read_files",
        "enabled": false,
    });
    let answer = kim.send("PUT", "api/accounts/permission", body).await;
    assert!(matches!(answer.status, 200..=204), "{answer:?}");

    line.allow(u64::MAX);
    kim.until_files(2).await;
    assert!(kim.read_file(SHOW, None).await.unwrap() == film());
    app.until_handed("alles übernommen", <[_]>::is_empty).await;
    app.until_cleaned().await;
    let state = app.state().await;
    assert!(FileNode::find(&state.current, in_gala(SHOW)).is_none());
    assert!(state.waiting.is_empty() && state.refused.is_empty());
}

#[tokio::test]
async fn refused_file_stays_with_its_reason_until_the_person_decides() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let address = server.stop().await;
    let small = TestServer::start_with_limit(folder.path(), &address, 1000).await;
    kim.until_link(Link::Online).await;
    let mut app = App::local().await;
    sign_in_alex(&kim, &mut app, &address).await;
    app.backend.hand_over(&[GALA].into()).await.unwrap();
    let has_reason = |files: &[HandedFile]| {
        let [file] = files else { return false };
        let HandedState::Failed(reason) = &file.state else {
            return false;
        };
        file.object() == Some(in_gala(SHOW)) && reason.contains("groß")
    };
    app.until_handed("die Show ist zu groß", has_reason).await;
    app.until_files(1).await;

    // Der Grund steht auch nach einem Neustart noch da, und die Datei liegt noch hier.
    let app = app.restart().await;
    app.until_handed("die Show ist zu groß", has_reason).await;
    assert!(app.local_contents() >= 1);
    small.stop().await;
    app.until_link(Link::Offline).await;
    let _server = TestServer::start(folder.path(), Some(&address)).await;
    app.until_link(Link::Online).await;
    app.backend.send_handed_file(in_gala(SHOW)).await.unwrap();
    app.until_all_handed().await;
    kim.until_link(Link::Online).await;
    check_arrived(&kim, &folder).await;
}

#[tokio::test]
async fn unwanted_file_stays_on_this_computer() {
    let folder = TempDir::new().unwrap();
    let (server, kim) = server(&folder).await;
    let address = server.stop().await;
    let _small = TestServer::start_with_limit(folder.path(), &address, 1000).await;
    kim.until_link(Link::Online).await;
    let mut app = App::local().await;
    sign_in_alex(&kim, &mut app, &address).await;
    app.backend.hand_over(&[GALA].into()).await.unwrap();
    app.until_handed(
        "abgelehnt",
        |files| matches!(files, [file] if matches!(file.state, HandedState::Failed(_))),
    )
    .await;
    app.backend.keep_handed_file(in_gala(SHOW)).await.unwrap();
    app.until_handed("weg", <[_]>::is_empty).await;
    app.leave_server().await;
    let app = app.restart().await;
    app.write(&[(Project::object(GALA), Action::Restore)]).await;
    assert!(app.read_file(SHOW, None).await.unwrap() == film());
}
