//! Prüft Freigaben von Dateien mit einer echten Datenbank.

use ep_core::{
    Accepted, Account, AccountName, Action, ContentOrigin, Entry, Field, FileContent, FileName,
    FileNode, FilePlace, GdtfDetails, GdtfFile, Id, ImageFormat, InitialSetup, Known, ObjectRef,
    Permission, PermissionSet, Person, Place, Plugin, PluginDraft, PluginFile, PluginImage,
    PluginVersionDraft, ProjectAccess, ProjectField, ProjectModel, Signature, Term, Value,
    WallTime,
};
use ep_store::{ContentHash, FileAccess, LocalLogin, OidcLogin, ShareError, Store, snapshot};
use tempfile::TempDir;

const PROJECT: Id = Id::from_u128(0xa0);
const LIGHT: Id = Id::from_u128(0xa1);
const SOUND: Id = Id::from_u128(0xa2);
const PLAN: Id = Id::from_u128(0xa3);
const LATER: Id = Id::from_u128(0xa4);
const KIM: Id = Id::from_u128(1);
const ALEX: Id = Id::from_u128(2);

/// Mit dem Admin Kim, dem Konto Alex, zwei Ordnern und einem Plan in „Licht“.
async fn with_files(directory: &TempDir) -> Store {
    let store = Store::open(directory.path().join("test.db")).await.unwrap();
    let login = |id, name| LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: "unbenutzt".to_owned(),
        is_temporary: false,
    };
    store
        .complete_setup(&login(KIM, "Kim"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        store
            .create_local_login(&login(ALEX, "Alex"))
            .await
            .unwrap()
    );
    accept(&store, LIGHT, FileNode::create_folder(&name("Licht"), None)).await;
    accept(&store, SOUND, FileNode::create_folder(&name("Ton"), None)).await;
    add_file(&store, PLAN, LIGHT).await;
    store
}

fn name(text: &str) -> FileName {
    FileName::new(text).unwrap()
}

async fn add_file(store: &Store, id: Id, folder: Id) {
    let content = FileContent {
        hash: [1; 32],
        size: 1,
    };
    let actions = FileNode::create_file(&name("Plan.pdf"), Some(folder), content);
    accept(store, id, actions).await;
}

/// Bestätigt Änderungen des Admins Kim an einem Eintrag, so wie der Abgleich.
async fn accept(store: &Store, id: Id, actions: Vec<Action>) {
    accept_from(store, KIM, id, actions).await;
}

async fn accept_from(store: &Store, author: Id, id: Id, actions: Vec<Action>) {
    accept_at(store, author, FileNode::object(PROJECT, id), actions).await;
}

async fn accept_at(store: &Store, author: Id, object: ObjectRef, actions: Vec<Action>) {
    for action in actions {
        let history = store.load().await.unwrap();
        let number = history.iter().count() as u64 + 1;
        let content = history
            .next_change(
                Id::from_u128(number.into()),
                WallTime::from_unix_millis(number * 1000),
                Id::from_u128(1),
                author,
                object,
                action,
            )
            .unwrap();
        let judge = |entry: Entry, _: Known<'_>| {
            Ok(Accepted {
                written_at: entry.timestamp(),
                entry,
                may_resolve: false,
            })
        };
        let sign = |_: &Accepted, _: &Signature, _: Place| Signature::from_bytes([2]);
        let entries = [(Entry::Change(content), Signature::from_bytes([1]))];
        let outcomes = store
            .accept(&entries, Term::default(), &judge, &|_| false, &sign)
            .await;
        assert!(outcomes.unwrap()[0].is_ok());
    }
}

fn person(id: Id) -> Person {
    let mut setup = InitialSetup::open();
    setup.complete(KIM).unwrap();
    let permissions = PermissionSet::from_iter([
        Permission::ReadProjects,
        Permission::ReadMaterial,
        Permission::ReadWiki,
        Permission::ReadChat,
        Permission::ReadGdtf,
        Permission::ReadPlugins,
        Permission::ReadFiles,
        Permission::WriteFiles,
    ]);
    Person::from_local_login(Account::new(id, permissions), &setup)
}

async fn share(store: &Store, entry: Id, enabled: bool) {
    let changed = store.change_share(person(KIM), PROJECT, entry, ALEX, enabled);
    assert_eq!(changed.await.unwrap(), Ok(()));
}

async fn alex_sees(store: &Store, entry: Id) -> bool {
    let files = store.project_files(PROJECT).await.unwrap();
    files.tree.check_person(person(ALEX), entry).is_ok()
}

#[tokio::test]
async fn folder_shares_follow_the_content() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    share(&store, LIGHT, true).await;
    assert!(alex_sees(&store, PLAN).await);
    add_file(&store, LATER, LIGHT).await;
    assert!(alex_sees(&store, LATER).await);

    let files = store.project_files(PROJECT).await.unwrap();
    accept(&store, PLAN, files.move_to(PLAN, Some(SOUND)).unwrap()).await;
    assert!(!alex_sees(&store, PLAN).await);
    assert!(alex_sees(&store, LATER).await);
}

#[tokio::test]
async fn repeating_a_change_is_harmless() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    for enabled in [false, true, true, false, false] {
        share(&store, PLAN, enabled).await;
        assert_eq!(alex_sees(&store, PLAN).await, enabled);
    }
}

#[tokio::test]
async fn deleted_files_are_hidden_until_they_come_back() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    share(&store, PLAN, true).await;
    accept(&store, PLAN, vec![Action::Delete]).await;
    assert!(!alex_sees(&store, PLAN).await);
    let denied = store.change_share(person(KIM), PROJECT, PLAN, ALEX, false);
    assert!(matches!(denied.await.unwrap(), Err(ShareError::Denied(_))));
    accept(&store, PLAN, vec![Action::Restore]).await;
    assert!(alex_sees(&store, PLAN).await);
}

#[tokio::test]
async fn shares_belong_to_one_project() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    share(&store, PLAN, true).await;
    let other = Id::from_u128(0xb0);
    let denied = store.change_share(person(KIM), other, PLAN, ALEX, true);
    assert!(matches!(denied.await.unwrap(), Err(ShareError::Denied(_))));
    assert!(store.project_files(other).await.unwrap().nodes.is_empty());
}

#[tokio::test]
async fn shares_survive_a_restart_and_are_part_of_every_copy() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let before = store.copy_revision().await.unwrap();
    share(&store, LIGHT, true).await;
    assert!(store.copy_revision().await.unwrap() > before);
    // Server 2 hat die Dateien aus dem Abgleich, die Freigaben aus der Kopie.
    let copy = store.server_copy().await.unwrap();
    let shares = copy
        .tables
        .iter()
        .find(|table| table.table == "file_shares");
    // Drei davon hat Kim durch das Anlegen, eine kommt von `share`.
    assert_eq!(shares.unwrap().rows.len(), 4);
    store.close().await;

    let database = directory.path().join("test.db");
    let backup = directory.path().join("backup.db");
    snapshot(&database, &backup).await.unwrap();
    for path in [database, backup] {
        let store = Store::open(path).await.unwrap();
        assert!(alex_sees(&store, PLAN).await);
        store.close().await;
    }
}

/// Über den Anbieter kommt dieselbe Kennung zurück, aber kein alter Zugriff.
#[tokio::test]
async fn deleted_accounts_lose_their_shares_for_good() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    share(&store, LIGHT, true).await;
    let robin = OidcLogin {
        id: Id::from_u128(3),
        name: AccountName::new("Robin").unwrap(),
        issuer: "https://login.example.com".to_owned(),
        subject: "robin".to_owned(),
        access_role: Some("planner".to_owned()),
        admin_role: None,
    };
    let start = WallTime::from_unix_millis(0);
    let end = WallTime::from_unix_millis(1000);
    let sign_in = async |token| {
        let started = store.start_oidc_session(&robin, token, None, start, end);
        started.await.unwrap();
    };
    let sees_plan = async || {
        let files = store.project_files(PROJECT).await.unwrap();
        files.tree.check_person(person(robin.id), PLAN).is_ok()
    };
    let share_plan = async || {
        let changed = store.change_share(person(KIM), PROJECT, PLAN, robin.id, true);
        changed.await.unwrap()
    };
    sign_in(&[1; 32]).await;
    assert_eq!(share_plan().await, Ok(()));
    assert!(sees_plan().await);

    assert!(
        store
            .delete_account(KIM, robin.id, WallTime::from_unix_millis(1))
            .await
            .unwrap()
    );
    assert!(!sees_plan().await);
    assert_eq!(share_plan().await, Err(ShareError::UnknownAccount));
    sign_in(&[2; 32]).await;
    assert!(!sees_plan().await);
    // Andere Freigaben bleiben, und Robin lässt sich neu etwas freigeben.
    assert!(alex_sees(&store, PLAN).await);
    assert_eq!(share_plan().await, Ok(()));
    assert!(sees_plan().await);
}

fn hidden_from_alex(access: &FileAccess) -> Vec<u64> {
    access.hidden_from(person(ALEX)).into_iter().collect()
}

#[tokio::test]
async fn hidden_confirmations_follow_shares_and_new_files() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let access = store.file_access(None).await.unwrap();
    let newest = store.last_number().await.unwrap();
    assert_eq!(access.newest(), newest);
    // Ohne Freigabe fehlt Alex alles, dem Admin nichts.
    assert_eq!(hidden_from_alex(&access), (1..=newest).collect::<Vec<_>>());
    assert!(access.hidden_from(person(KIM)).is_empty());

    // Eine Aufgabe ändert an den Dateien nichts.
    let task = vec![Action::Set {
        field: Field::new("title"),
        value: Value::Empty,
    }];
    accept(&store, LATER, task).await;
    let later = store.file_access(Some(&access)).await.unwrap();
    assert!(later.hides_the_same(&access, person(ALEX)));
    assert_eq!(later.newest(), newest + 1);
    assert_eq!(hidden_from_alex(&later), hidden_from_alex(&access));

    // Auch das Löschen einer Datei betrifft sie.
    accept(&store, PLAN, vec![Action::Delete]).await;
    let deleted = store.file_access(Some(&later)).await.unwrap();
    assert!(!deleted.hides_the_same(&later, person(ALEX)));
    assert!(hidden_from_alex(&deleted).contains(&(newest + 2)));

    share(&store, LIGHT, true).await;
    let shared = store.file_access(None).await.unwrap();
    let hidden = store.confirmations_at(hidden_from_alex(&shared)).await;
    let hidden = hidden.unwrap();
    assert!(!hidden.is_empty());
    for confirmation in hidden {
        assert_eq!(confirmation.accepted.entry.object().object, SOUND);
    }
}

#[tokio::test]
async fn whoever_creates_a_file_may_see_it() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let actions = FileNode::create_folder(&name("Neu"), None);
    accept_from(&store, ALEX, LATER, actions).await;
    assert!(alex_sees(&store, LATER).await);
    assert!(!alex_sees(&store, SOUND).await);
}

fn content(number: u8) -> FileContent {
    FileContent {
        hash: [number; 32],
        size: number.into(),
    }
}

/// `add_file` verwendet Inhalt 1.
#[tokio::test]
async fn origin_of_content_follows_uploads_and_shares() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let origin = async |account, content| store.content_origin(account, content).await.unwrap();
    let in_project = |is_shared| ContentOrigin::InProjects {
        files: vec![FilePlace {
            project: PROJECT,
            access: ProjectAccess::GENERAL,
            is_shared,
        }],
        models: Vec::new(),
    };
    let hidden = in_project(false);
    assert_eq!(origin(KIM, content(1)).await, in_project(true));
    assert_eq!(origin(ALEX, content(1)).await, hidden);
    assert_eq!(origin(ALEX, content(2)).await, ContentOrigin::Unknown);

    // Auch über einen Ordner, und danach wieder nicht mehr.
    share(&store, LIGHT, true).await;
    assert_eq!(origin(ALEX, content(1)).await, in_project(true));
    share(&store, LIGHT, false).await;
    assert_eq!(origin(ALEX, content(1)).await, hidden);

    let now = WallTime::from_unix_millis(5);
    for content in [content(1), content(2)] {
        store.remember_upload(ALEX, content, now).await.unwrap();
        assert_eq!(origin(ALEX, content).await, ContentOrigin::Own);
    }
    assert_eq!(origin(KIM, content(2)).await, ContentOrigin::Unknown);
    // Die Größe gehört dazu.
    let other_size = FileContent {
        size: 9,
        ..content(2)
    };
    assert_eq!(origin(ALEX, other_size).await, ContentOrigin::Unknown);
}

#[tokio::test]
async fn every_version_and_recent_uploads_are_needed() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let needed = async |cutoff| {
        let needed = store.needed_contents(WallTime::from_unix_millis(cutoff));
        let mut hashes: Vec<u8> = needed
            .await
            .unwrap()
            .iter()
            .map(|hash| hash.as_bytes()[0])
            .collect();
        hashes.sort_unstable();
        hashes
    };
    let files = store.project_files(PROJECT).await.unwrap();
    let plan = &files.nodes[&PLAN];
    let replace = plan.replace_content(Some(plan), content(2)).unwrap();
    accept(&store, PLAN, replace).await;
    accept(&store, PLAN, vec![Action::Delete]).await;
    for (number, time) in [(3, 100), (4, 200), (5, 100)] {
        let time = WallTime::from_unix_millis(time);
        let saved = store.remember_upload(ALEX, content(number), time);
        saved.await.unwrap();
    }
    // Erneutes Hochladen verlängert die Frist.
    let later = WallTime::from_unix_millis(300);
    let saved = store.remember_upload(ALEX, content(5), later);
    saved.await.unwrap();

    assert_eq!(needed(100).await, [1, 2, 3, 4, 5]);
    assert_eq!(needed(101).await, [1, 2, 4, 5]);
    // Was nicht mehr geschützt ist, lässt sich auch nicht mehr verwenden.
    let origin = store.content_origin(ALEX, content(3)).await.unwrap();
    assert_eq!(origin, ContentOrigin::Unknown);
    assert_eq!(needed(1000).await, [1, 2]);
}

/// Daran erkennt Server 1, welche Dateien ihm nach einem Backup fehlen.
#[tokio::test]
async fn every_content_in_the_history_counts_as_used() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let first = FileContent {
        hash: [1; 32],
        size: 1,
    };
    let (contents, seen) = store.file_contents_after(0).await.unwrap();
    assert_eq!(contents, [first]);

    // Umbenennen und Löschen bringen keinen neuen Inhalt.
    let node = store.project_files(PROJECT).await.unwrap().nodes[&PLAN].clone();
    let renamed = node.rename(Some(&node), &name("Licht.pdf")).unwrap();
    accept(&store, PLAN, renamed).await;
    let second = FileContent {
        hash: [2; 32],
        size: 2,
    };
    let replaced = node.replace_content(Some(&node), second).unwrap();
    accept(&store, PLAN, replaced).await;
    accept(&store, PLAN, vec![Action::Delete]).await;
    let (contents, newest) = store.file_contents_after(seen).await.unwrap();
    assert_eq!(contents, [second]);
    let nothing_new = store.file_contents_after(newest).await.unwrap();
    assert_eq!(nothing_new, (Vec::new(), newest));
    let (contents, _) = store.file_contents_after(0).await.unwrap();
    assert_eq!(contents, [first, second]);
}

/// Eine Datei in der GDTF-Ablage, einmal hochgeladen und danach gelöscht.
#[tokio::test]
async fn gdtf_files_stay_needed_even_when_deleted() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let (_, seen) = store.file_contents_after(0).await.unwrap();
    let details = GdtfDetails::new("", "Beispiel", "Spot 1", "", []).unwrap();
    let spot = content(6);
    let object = GdtfFile::object(spot);
    let add = GdtfFile::add(&store.load().await.unwrap(), spot, &details);
    assert_eq!(store.gdtf_file(object.object).await.unwrap(), None);
    accept_at(&store, KIM, object, add).await;
    let found = store.gdtf_file(object.object).await.unwrap().unwrap();
    assert_eq!((found.content, found.details), (spot, details));
    // Wer die Datei nur in der Ablage sieht, muss sie selbst hochladen.
    let origin = store.content_origin(ALEX, spot).await.unwrap();
    assert_ne!(origin, ContentOrigin::Own);

    accept_at(&store, KIM, object, vec![Action::Delete]).await;
    assert_eq!(store.gdtf_file(object.object).await.unwrap(), None);
    let needed = store.needed_contents(WallTime::from_unix_millis(u64::MAX / 4));
    let needed = needed.await.unwrap();
    assert!(needed.iter().any(|hash| hash.as_bytes() == &spot.hash));
    let (contents, _) = store.file_contents_after(seen).await.unwrap();
    assert_eq!(contents, [spot]);
}

/// Ersetzte Bilder und gelöschte Versionen eingeschlossen, denn beides lässt sich
/// zurückholen.
#[tokio::test]
async fn contents_of_plugins_stay_needed() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let (_, seen) = store.file_contents_after(0).await.unwrap();
    let id = Id::from_u128(77);
    let object = Plugin::object(id);
    let image = |content| PluginImage {
        content,
        format: ImageFormat::Png,
    };
    let page = |images| PluginDraft {
        title: "Farbkreis".into(),
        desk: "grandMA3".into(),
        images,
        ..PluginDraft::default()
    };
    let old = page(vec![image(content(6))]).check().unwrap();
    accept_at(&store, KIM, object, old.create()).await;
    let (before, _) = store.plugin(id).await.unwrap().unwrap();
    let new = page(vec![image(content(7))]).check().unwrap();
    let replaced = new.update(&before, Some(&before)).unwrap();
    accept_at(&store, KIM, object, replaced).await;
    let file = |name: &str, content| PluginFile {
        name: FileName::new(name).unwrap(),
        content,
    };
    let version = PluginVersionDraft {
        number: "1.0".into(),
        software: "2.1".into(),
        notes: String::new(),
        files: vec![file("a.lua", content(8)), file("a.xml", content(9))],
    };
    let add = version.check().unwrap();
    let add = add.add(&store.load().await.unwrap(), id).unwrap();
    accept_at(&store, KIM, object, vec![add]).await;

    let (plugin, versions) = store.plugin(id).await.unwrap().unwrap();
    assert_eq!(plugin.images, [image(content(7))]);
    accept_at(&store, KIM, object, vec![versions[0].delete()]).await;
    let (_, versions) = store.plugin(id).await.unwrap().unwrap();
    assert!(versions[0].is_deleted);
    accept_at(&store, KIM, object, vec![Action::Delete]).await;
    assert_eq!(store.plugin(id).await.unwrap(), None);

    let needed = store.needed_contents(WallTime::from_unix_millis(u64::MAX / 4));
    let needed = needed.await.unwrap();
    let all = [6, 7, 8, 9].map(content);
    for content in all {
        assert!(needed.iter().any(|hash| hash.as_bytes() == &content.hash));
    }
    let (contents, _) = store.file_contents_after(seen).await.unwrap();
    assert_eq!(contents, all);
    let images = store.plugin_images(id).await.unwrap();
    assert!(
        images
            .into_iter()
            .eq([image(content(6)), image(content(7))])
    );
}

async fn give_model(store: &Store, name: &str, number: u8) -> ProjectModel {
    let model = ProjectModel {
        name: FileName::new(name).unwrap(),
        content: content(number),
    };
    let history = store.load().await.unwrap();
    let seen = ProjectModel::find(&history, PROJECT);
    let changes = ProjectModel::replace(&history, PROJECT, seen.as_ref(), Some(&model)).unwrap();
    accept(
        store,
        PROJECT,
        changes.into_iter().map(|(_, action)| action).collect(),
    )
    .await;
    model
}

#[tokio::test]
async fn models_stay_and_belong_to_everyone() {
    let directory = TempDir::new().unwrap();
    let store = with_files(&directory).await;
    let named = Action::Set {
        field: ProjectField::Name.to_field(),
        value: Value::Text("Gala".to_owned()),
    };
    accept(&store, PROJECT, vec![named]).await;
    let (_, seen) = store.file_contents_after(0).await.unwrap();
    let hall = give_model(&store, "Halle.glb", 6).await;
    let tent = give_model(&store, "Zelt 100%.glb", 7).await;

    // Auch das ersetzte bleibt, denn über den Verlauf kommt es zurück.
    let (contents, _) = store.file_contents_after(seen).await.unwrap();
    assert_eq!(contents, [content(6), content(7)]);
    let needed = store.needed_contents(WallTime::from_unix_millis(u64::MAX >> 1));
    let needed = needed.await.unwrap();
    for model in [&hall, &tent] {
        let hash = ContentHash::from_bytes(model.content.hash);
        assert!(needed.contains(&hash));
        let found = store.project_model(PROJECT, hash).await.unwrap();
        assert_eq!(found.as_ref(), Some(model));
        let elsewhere = store.project_model(Id::from_u128(77), hash).await.unwrap();
        assert_eq!(elsewhere, None);
        let origin = store.content_origin(ALEX, model.content).await.unwrap();
        let expected = ContentOrigin::InProjects {
            files: Vec::new(),
            models: vec![ProjectAccess::GENERAL],
        };
        assert_eq!(origin, expected);
    }
    let other_size = FileContent {
        size: 60,
        ..content(6)
    };
    let origin = store.content_origin(ALEX, other_size).await.unwrap();
    assert_eq!(origin, ContentOrigin::Unknown);
    // Eine Datei ist kein Modell.
    let plan = ContentHash::from_bytes(content(1).hash);
    assert_eq!(store.project_model(PROJECT, plan).await.unwrap(), None);

    accept(&store, PROJECT, vec![Action::Delete]).await;
    let hash = ContentHash::from_bytes(hall.content.hash);
    assert_eq!(store.project_model(PROJECT, hash).await.unwrap(), None);
}
