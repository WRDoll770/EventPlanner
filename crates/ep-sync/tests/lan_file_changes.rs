//! Neue und geänderte Dateien über den temporären Server, mit echten Geräten auf beiden
//! Seiten.
//!
//! Kim sieht den Ordner „Pläne“ und den Ordner „Geheim“, Alex nur „Pläne“. Die Person am PC
//! sieht keine Dateien.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use ep_core::{
    AccountName, Action, Change, ChangeContent, DevicePass, FileContent, FileName, FileNode,
    GdtfDetails, GdtfFile, History, Id, ImageFormat, LanAccess, LibraryContent, ObjectRef,
    Permission, Plugin, PluginDraft, PluginImage, TempServerPc, Timestamp, Value, WallTime,
};
use ep_store::{Delivery, Store};
use ep_sync::{
    NewFileList, SecretKey,
    client::{
        device_key,
        lan::{BridgeTalk, GuestFiles, Lan, LanEnded, LanFiles, LanStatus},
    },
    lan::Taken,
    lan_transfer::Shelf,
};
use tempfile::TempDir;
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

const PROJECT: Id = Id::from_u128(10);
const PLANS: Id = Id::from_u128(11);
const SECRET: Id = Id::from_u128(12);
/// Liegt in „Pläne“.
const PLAN: Id = Id::from_u128(13);
const KIM: Id = Id::from_u128(0x10);
const ALEX: Id = Id::from_u128(0x20);
const NOW: WallTime = WallTime::from_unix_millis(1_000_000);
const PATIENCE: Duration = Duration::from_secs(30);
/// So lange muss nichts ankommen, was nicht ankommen darf.
const A_WHILE: Duration = Duration::from_millis(300);

fn main_server() -> SecretKey {
    SecretKey::from_bytes(&[1; 32])
}

fn content(number: u8) -> FileContent {
    FileContent {
        hash: [number; 32],
        size: 5,
    }
}

fn file(id: Id) -> ObjectRef {
    FileNode::object(PROJECT, id)
}

struct Guest {
    account: Id,
    lan: Lan,
    pass: DevicePass,
    lists: watch::Sender<BTreeMap<Id, Arc<NewFileList>>>,
    given: watch::Sender<BTreeSet<FileContent>>,
    status: watch::Sender<LanStatus>,
    next: u128,
    _folder: TempDir,
}

impl Guest {
    async fn new(account: Id, folders: &[Id], permissions: &[Permission]) -> Self {
        let folder = TempDir::new().unwrap();
        let store = Store::open(folder.path().join("a.db")).await.unwrap();
        let key = device_key(&store).await.unwrap();
        let mut entries: BTreeMap<_, _> = folders.iter().map(|id| (*id, None)).collect();
        entries.insert(PLAN, Some(PLANS));
        let access = LanAccess {
            device: key.public().into(),
            project: PROJECT,
            issued_at: NOW,
            valid_until: LanAccess::end(NOW),
            sees_all: false,
            entries,
            contents: BTreeSet::new(),
        };
        let list = NewFileList::issue(access, Vec::new(), &main_server(), None).unwrap();
        let lists = watch::Sender::new([(PROJECT, Arc::new(list))].into());
        let given = watch::Sender::default();
        let pc = pc();
        let pass = DevicePass {
            device: key.public().into(),
            account,
            name: AccountName::new("Kim").unwrap(),
            is_admin: false,
            permissions: permissions.iter().copied().collect(),
            in_projects: BTreeMap::new(),
            downloads_everywhere: false,
            issued_at: NOW,
            valid_until: LanAccess::end(NOW),
            temp_server: Some(pc.clone()),
        };
        let files = GuestFiles {
            lists: lists.subscribe(),
            given: given.subscribe(),
        };
        Self {
            account,
            lan: Lan {
                store,
                key,
                pc,
                direct: None,
                files: Some(LanFiles::Guest(files)),
                has_libraries: true,
            },
            pass,
            lists,
            given,
            status: watch::Sender::default(),
            next: account.as_u128() * 1_000,
            _folder: folder,
        }
    }

    /// Schreibt auf diesem Gerät und liefert die Kennungen der Änderungen.
    async fn write(&mut self, object: Id, actions: Vec<Action>) -> Vec<Id> {
        self.write_to(file(object), actions).await
    }

    async fn write_to(&mut self, object: ObjectRef, actions: Vec<Action>) -> Vec<Id> {
        let mut changes = Vec::new();
        for action in actions {
            self.next += 1;
            let time = WallTime::from_unix_millis(self.next as u64);
            let content = ChangeContent {
                timestamp: Timestamp::from_parts(time, 0, self.lan.key.public().id()),
                id: Id::from_u128(self.next),
                author: self.account,
                object,
                action,
                seen: [].into(),
                seen_decisions: [].into(),
            };
            changes.push(Change {
                content,
                signature: None,
            });
        }
        let ids = changes.iter().map(|change| change.content.id).collect();
        self.lan
            .store
            .save(&changes, Delivery::Pending)
            .await
            .unwrap();
        ids
    }

    async fn create(&mut self, id: Id, folder: Option<Id>, new: FileContent) -> Vec<Id> {
        let name = FileName::new("Neu.pdf").unwrap();
        self.write(id, FileNode::create_file(&name, folder, new))
            .await
    }

    async fn move_folder(&mut self, id: Id, folder: Id) -> Vec<Id> {
        let action = Action::Set {
            field: ep_core::FileField::Folder.of_folder().unwrap(),
            value: Value::Id(folder),
        };
        self.write(id, vec![action]).await
    }

    async fn has(&self, ids: &[Id]) -> bool {
        has(&self.lan.store, ids).await
    }

    async fn answered(&self, id: Id) -> Taken {
        let mut status = self.status.subscribe();
        let waiting = status.wait_for(|status| status.answers.contains_key(&id));
        timeout(PATIENCE, waiting).await.unwrap().unwrap().answers[&id]
    }
}

async fn has(store: &Store, ids: &[Id]) -> bool {
    let history = store.load().await.unwrap();
    let known: BTreeSet<_> = history.iter().map(|(change, _)| change.id).collect();
    ids.iter().all(|id| known.contains(id))
}

async fn eventually(store: &Store, ids: &[Id]) {
    let waiting = async {
        while !has(store, ids).await {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(PATIENCE, waiting).await.expect("kommt an");
}

fn pc() -> TempServerPc {
    TempServerPc {
        key: SecretKey::from_bytes(&[2; 32]).public().into(),
        projects: [PROJECT].into(),
    }
}

struct Pc {
    lan: Lan,
    running: JoinSet<LanEnded>,
    _folder: TempDir,
}

impl Pc {
    async fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let store = Store::open(folder.path().join("pc.db")).await.unwrap();
        let key = device_key(&store).await.unwrap();
        let shelf = Shelf::new(
            vec![main_server().public()],
            [PROJECT].into(),
            Arc::new(|| NOW),
        );
        Self {
            lan: Lan {
                store,
                key,
                pc: pc(),
                direct: None,
                files: Some(LanFiles::Pc(Arc::new(shelf))),
                has_libraries: true,
            },
            running: JoinSet::new(),
            _folder: folder,
        }
    }

    fn connect(&mut self, guest: &Guest) {
        let (here, there) = tokio::io::duplex(1024);
        let (lan, pass) = (self.lan.clone(), guest.pass.clone());
        self.running.spawn(async move {
            let revision = watch::Sender::new(0);
            lan.serve(here, &pass, &revision, BridgeTalk::none()).await
        });
        let (lan, account, status) = (guest.lan.clone(), guest.account, guest.status.clone());
        self.running.spawn(async move {
            lan.follow(there, account, &status, BridgeTalk::none())
                .await
        });
    }

    fn has_no_problem(&mut self) {
        assert!(self.running.try_join_next().is_none());
    }
}

const WRITER: [Permission; 2] = [Permission::ReadFiles, Permission::WriteFiles];

async fn hall() -> (Pc, Guest, Guest) {
    let kim = Guest::new(KIM, &[PLANS, SECRET], &WRITER).await;
    let alex = Guest::new(ALEX, &[PLANS], &[Permission::ReadFiles]).await;
    let mut pc = Pc::new().await;
    pc.connect(&kim);
    pc.connect(&alex);
    (pc, kim, alex)
}

#[tokio::test]
async fn new_files_reach_only_who_sees_their_folder() {
    let (mut pc, mut kim, alex) = hall().await;
    let [hidden, on_top, shared] = [21, 22, 23].map(Id::from_u128);
    let hidden = kim.create(hidden, Some(SECRET), content(1)).await;
    let on_top = kim.create(on_top, None, content(2)).await;
    let shared = kim.create(shared, Some(PLANS), content(3)).await;
    // Was der PC selbst nicht kennt, darf er nicht für etwas anderes halten.
    let deleted = kim.write(SECRET, vec![Action::Delete]).await;
    eventually(&alex.lan.store, &shared).await;
    eventually(&pc.lan.store, &deleted).await;
    sleep(A_WHILE).await;
    for ids in [hidden, on_top, deleted] {
        assert!(has(&pc.lan.store, &ids).await);
        assert!(!alex.has(&ids[..1]).await);
    }
    pc.has_no_problem();
}

#[tokio::test]
async fn a_moved_folder_takes_everything_new_with_it() {
    let (mut pc, mut kim, alex) = hall().await;
    let before = kim.create(Id::from_u128(21), Some(PLANS), content(1)).await;
    eventually(&alex.lan.store, &before).await;
    let moved = kim.move_folder(PLANS, SECRET).await;
    let after = kim.create(Id::from_u128(22), Some(PLANS), content(2)).await;
    let version = Action::Set {
        field: ep_core::FileField::Content.of_file(),
        value: Value::Text(content(3).to_string()),
    };
    let version = kim.write(PLAN, vec![version]).await;
    eventually(&pc.lan.store, &version).await;
    sleep(A_WHILE).await;
    for ids in [moved, after, version] {
        assert!(!alex.has(&ids[..1]).await);
    }
    // Auch ein Gerät, das erst jetzt kommt, bekommt nur noch das Eigene davon.
    let late = Guest::new(ALEX, &[PLANS], &WRITER).await;
    pc.connect(&late);
    sleep(A_WHILE).await;
    assert!(!late.has(&before[..1]).await);
    pc.has_no_problem();
}

#[tokio::test]
async fn pc_checks_rights_and_folders() {
    let (mut pc, _kim, mut alex) = hall().await;
    // Alex darf nur lesen.
    let refused = alex
        .create(Id::from_u128(31), Some(PLANS), content(1))
        .await;
    assert_eq!(alex.answered(refused[0]).await, Taken::MissingPermission);

    let mut zoe = Guest::new(Id::from_u128(0x30), &[PLANS], &WRITER).await;
    pc.connect(&zoe);
    let hidden = zoe
        .create(Id::from_u128(32), Some(SECRET), content(1))
        .await;
    let answers = [zoe.answered(hidden[0]).await, zoe.answered(hidden[2]).await];
    assert!(answers.contains(&Taken::NotShared), "{answers:?}");
    let unknown = zoe.write(SECRET, vec![Action::Delete]).await;
    assert_eq!(zoe.answered(unknown[0]).await, Taken::NotShared);
    let good = zoe.create(Id::from_u128(33), Some(PLANS), content(1)).await;
    assert_eq!(zoe.answered(good[2]).await, Taken::Saved);

    // Wer nur schreiben darf, hat keine Liste, und der PC nimmt nichts an.
    let mut blind = Guest::new(Id::from_u128(0x40), &[PLANS], &[Permission::WriteFiles]).await;
    blind.lists.send_replace(BTreeMap::new());
    pc.connect(&blind);
    let refused = blind
        .create(Id::from_u128(34), Some(PLANS), content(1))
        .await;
    assert_eq!(blind.answered(refused[0]).await, Taken::MissingPermission);
    pc.has_no_problem();
}

#[tokio::test]
async fn a_new_file_waits_until_the_pc_has_its_content() {
    let (mut pc, mut kim, alex) = hall().await;
    let new = content(1);
    kim.lan.store.add_new_content(new).await.unwrap();
    let waiting = kim.create(Id::from_u128(21), Some(PLANS), new).await;
    let free = kim.create(Id::from_u128(22), Some(PLANS), content(2)).await;
    eventually(&alex.lan.store, &free).await;
    sleep(A_WHILE).await;
    assert!(!has(&pc.lan.store, &waiting[..1]).await);
    // Auch nicht, wenn das Gerät gerade dabei ist, etwas anderes zu schicken.
    for number in 0..100 {
        let new = content(100 + number);
        kim.lan.store.add_new_content(new).await.unwrap();
        let file = Id::from_u128(1_000 + u128::from(number));
        let waiting = kim.create(file, Some(PLANS), new).await;
        let other = Id::from_u128(2_000 + u128::from(number));
        let free = kim.create(other, Some(PLANS), content(2)).await;
        eventually(&pc.lan.store, &free).await;
        assert!(!has(&pc.lan.store, &waiting[..1]).await);
    }
    kim.given.send_replace([new].into());
    eventually(&alex.lan.store, &waiting).await;

    let shows = async |guest: &Guest, new| {
        let file = file(Id::from_u128(21));
        let shows = pc.lan.shows_new_content(&guest.pass, file, new).await;
        shows.unwrap()
    };
    // Erst, wenn Kim den Inhalt nachweislich selbst gebracht hat.
    assert!(!shows(&alex, new).await);
    pc.lan.store.remember_brought(KIM, new).await.unwrap();
    assert!(shows(&alex, new).await);
    assert!(!shows(&alex, content(2)).await);
    let stranger = Guest::new(Id::from_u128(0x30), &[], &WRITER).await;
    assert!(!shows(&stranger, new).await);
    pc.has_no_problem();
}

#[tokio::test]
async fn a_list_that_comes_later_still_counts() {
    let mut kim = Guest::new(KIM, &[PLANS], &WRITER).await;
    let alex = Guest::new(ALEX, &[PLANS], &[Permission::ReadFiles]).await;
    let list = alex.lists.send_replace(BTreeMap::new());
    let mut pc = Pc::new().await;
    pc.connect(&kim);
    pc.connect(&alex);
    let new = kim.create(Id::from_u128(21), Some(PLANS), content(1)).await;
    eventually(&pc.lan.store, &new).await;
    sleep(A_WHILE).await;
    assert!(!alex.has(&new[..1]).await);
    alex.lists.send_replace(list);
    eventually(&alex.lan.store, &new).await;
    pc.has_no_problem();
}

/// Eine ältere App auf einer der beiden Seiten merkt von Dateien nichts.
#[tokio::test]
async fn older_devices_get_and_send_no_files() {
    let (mut pc, mut kim, _alex) = hall().await;
    let mut old = Guest::new(ALEX, &[PLANS], &WRITER).await;
    old.lan.files = None;
    let (here, there) = tokio::io::duplex(1024);
    let mut lan = pc.lan.clone();
    lan.files = None;
    let pass = old.pass.clone();
    pc.running.spawn(async move {
        let revision = watch::Sender::new(0);
        lan.serve(here, &pass, &revision, BridgeTalk::none()).await
    });
    let (lan, status) = (old.lan.clone(), old.status.clone());
    pc.running
        .spawn(async move { lan.follow(there, ALEX, &status, BridgeTalk::none()).await });
    let new = kim.create(Id::from_u128(21), Some(PLANS), content(1)).await;
    let own = old.create(Id::from_u128(22), Some(PLANS), content(2)).await;
    eventually(&pc.lan.store, &new).await;
    sleep(A_WHILE).await;
    assert!(!old.has(&new[..1]).await);
    assert!(!has(&pc.lan.store, &own[..1]).await);
    pc.has_no_problem();
}

fn gdtf(new: FileContent) -> ObjectRef {
    GdtfFile::object(new)
}

/// GDTF-Datei und neues Plugin mit einem Bild. Beide warten auf ihren Inhalt.
async fn fill_libraries(guest: &mut Guest, new: FileContent, plugin: Id) -> Vec<Id> {
    let details = GdtfDetails::new("", "Beispiel", "Spot", "", []).unwrap();
    let actions = GdtfFile::add(&History::default(), new, &details);
    let mut ids = guest.write_to(gdtf(new), actions).await;
    let page = PluginDraft {
        title: "Farbkreis".to_owned(),
        desk: "grandMA3".to_owned(),
        images: vec![PluginImage {
            content: new,
            format: ImageFormat::Png,
        }],
        ..PluginDraft::default()
    };
    let actions = page.check().unwrap().create();
    ids.extend(guest.write_to(Plugin::object(plugin), actions).await);
    ids
}

const LIBRARIES: [Permission; 4] = [
    Permission::ReadGdtf,
    Permission::WriteGdtf,
    Permission::ReadPlugins,
    Permission::WritePlugins,
];

#[tokio::test]
async fn libraries_pass_the_pc_and_open_only_with_the_right_to_read() {
    let plugin = Id::from_u128(31);
    let mut kim = Guest::new(KIM, &[], &LIBRARIES).await;
    let alex = Guest::new(ALEX, &[], &LIBRARIES[..1]).await;
    let mut pc = Pc::new().await;
    pc.connect(&kim);
    pc.connect(&alex);
    let new = content(1);
    kim.lan.store.add_new_content(new).await.unwrap();
    let ids = fill_libraries(&mut kim, new, plugin).await;
    sleep(A_WHILE).await;
    for id in &ids {
        assert!(!has(&pc.lan.store, &[*id]).await);
    }
    kim.given.send_replace([new].into());
    eventually(&pc.lan.store, &ids).await;
    // Alex liest nur die GDTF-Ablage.
    eventually(&alex.lan.store, &ids[..1]).await;
    sleep(A_WHILE).await;
    assert!(!alex.has(&ids[1..2]).await);

    let shown = async |lan: &Lan, guest: &Guest, object, new| {
        let shown = lan.shown_in_library(&guest.pass, object, new).await;
        shown.unwrap()
    };
    let nothing = LibraryContent::default();
    let (file, plugin) = (gdtf(new), Plugin::object(plugin));
    // Erst, wenn Kim den Inhalt nachweislich selbst gebracht hat.
    assert_eq!(shown(&pc.lan, &kim, file, new).await, nothing);
    pc.lan.store.remember_brought(KIM, new).await.unwrap();
    for guest in [&kim, &alex] {
        assert!(shown(&pc.lan, guest, file, new).await.is_file);
    }
    let image = Some(ImageFormat::Png);
    assert_eq!(shown(&pc.lan, &kim, plugin, new).await.image, image);
    assert_eq!(shown(&pc.lan, &alex, plugin, new).await, nothing);
    assert_eq!(shown(&pc.lan, &kim, file, content(2)).await, nothing);
    let mut empty = pc.lan.clone();
    empty.pc.projects.clear();
    assert_eq!(shown(&empty, &kim, file, new).await, nothing);
    pc.has_no_problem();
}

/// Beides läuft weiter, nur die Ablagen bleiben auf dem eigenen Gerät.
#[tokio::test]
async fn older_devices_get_and_send_nothing_from_the_libraries() {
    let rights = [&LIBRARIES[..], &WRITER].concat();
    let mut kim = Guest::new(KIM, &[PLANS], &rights).await;
    let mut old = Guest::new(ALEX, &[PLANS], &rights).await;
    old.lan.has_libraries = false;
    let mut pc = Pc::new().await;
    pc.connect(&kim);
    let here = pc.lan.clone();
    pc.lan.has_libraries = false;
    pc.connect(&old);
    pc.lan = here;
    let own = fill_libraries(&mut old, content(2), Id::from_u128(32)).await;
    let from_old = old.create(Id::from_u128(22), Some(PLANS), content(3)).await;
    let new = fill_libraries(&mut kim, content(1), Id::from_u128(31)).await;
    let file = kim.create(Id::from_u128(21), Some(PLANS), content(4)).await;
    eventually(&pc.lan.store, &new).await;
    eventually(&old.lan.store, &file).await;
    eventually(&kim.lan.store, &from_old).await;
    sleep(A_WHILE).await;
    for id in &new {
        assert!(!old.has(&[*id]).await);
    }
    for id in &own {
        assert!(!has(&pc.lan.store, &[*id]).await);
    }
    pc.has_no_problem();
}
