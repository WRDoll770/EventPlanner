//! Prüft Freigaben von Dateien mit einer echten Datenbank.

use ep_core::{
    Accepted, Account, AccountName, Action, Entry, FileContent, FileName, FileNode, Id,
    InitialSetup, Known, Permission, PermissionSet, Person, Place, Signature, Term, WallTime,
};
use ep_store::{LocalLogin, OidcLogin, ShareError, Store, snapshot};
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

/// Bestätigt Änderungen an einem Eintrag, so wie der Abgleich.
async fn accept(store: &Store, id: Id, actions: Vec<Action>) {
    for action in actions {
        let history = store.load().await.unwrap();
        let number = history.iter().count() as u64 + 1;
        let content = history
            .next_change(
                Id::from_u128(number.into()),
                WallTime::from_unix_millis(number * 1000),
                Id::from_u128(1),
                Id::from_u128(2),
                FileNode::object(PROJECT, id),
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
        let outcomes = store.accept(&entries, Term::default(), &judge, &sign).await;
        assert!(outcomes.unwrap()[0].is_ok());
    }
}

fn person(id: Id) -> Person {
    let mut setup = InitialSetup::open();
    setup.complete(KIM).unwrap();
    let permissions = PermissionSet::from_iter([Permission::EditProjects]);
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
    assert_eq!(shares.unwrap().rows.len(), 1);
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

    assert!(store.delete_account(robin.id).await.unwrap());
    assert!(!sees_plan().await);
    assert_eq!(share_plan().await, Err(ShareError::UnknownAccount));
    sign_in(&[2; 32]).await;
    assert!(!sees_plan().await);
    // Andere Freigaben bleiben, und Robin lässt sich neu etwas freigeben.
    assert!(alex_sees(&store, PLAN).await);
    assert_eq!(share_plan().await, Ok(()));
    assert!(sees_plan().await);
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
