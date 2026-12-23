//! Prüft, was die beiden Hauptserver füreinander speichern.

use std::collections::BTreeSet;

use ep_core::{
    Account, AccountName, Action, Change, ChangeContent, Id, MainServer, Permission, PermissionSet,
    Person, Project, PublicKey, ServerList, Signature, SignedServerList, Term, Timestamp, WallTime,
};
use ep_store::{
    AppPassword, Cell, ContentHash, Delivery, FileLimits, FileStore, LocalLogin, OidcLogin,
    RefreshToken, Store, StoreError,
};
use tempfile::TempDir;

const KIM: Id = Id::from_u128(1);

async fn open(directory: &TempDir, name: &str) -> Store {
    Store::open(directory.path().join(name)).await.unwrap()
}

fn login(id: Id, name: &str) -> LocalLogin {
    LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: format!("Hash von {name}"),
        is_temporary: false,
    }
}

/// Schaltet ein Recht als Kim ein. Sie muss der lokale Admin sein.
async fn allow(store: &Store, target: Id, permission: Permission) {
    let setup = store.initial_setup().await.unwrap();
    let kim = Person::from_local_login(Account::new(KIM, PermissionSet::EMPTY), &setup);
    let now = WallTime::from_unix_millis(1);
    let changed = store.change_permission(kim, target, permission, true, now);
    assert_eq!(changed.await.unwrap(), Ok(true));
}

fn list(revision: u32, address: &str) -> SignedServerList {
    let first = MainServer {
        key: PublicKey([1; 32]),
        address: address.to_owned(),
    };
    let second = (revision > 0).then(|| MainServer {
        key: PublicKey([2; 32]),
        address: "https://s2.example.com".to_owned(),
    });
    let term = Term {
        promotions: 0,
        revision,
    };
    SignedServerList {
        list: ServerList::from_parts(term, first, second).unwrap(),
        signer: PublicKey([1; 32]),
        signature: Signature::from_bytes([revision as u8; 64]),
    }
}

#[tokio::test]
async fn copy_replaces_everything_that_was_there() {
    let directory = TempDir::new().unwrap();
    let one = open(&directory, "one.db").await;
    let two = open(&directory, "two.db").await;
    one.complete_setup(&login(KIM, "Kim"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        one.create_local_login(&login(Id::from_u128(2), "Alex"))
            .await
            .unwrap()
    );
    for permission in Permission::ALL {
        allow(&one, Id::from_u128(2), permission).await;
    }
    let password = AppPassword {
        user_name: "kalender-alex".to_owned(),
        label: "Handy".to_owned(),
        created_at: WallTime::from_unix_millis(1),
    };
    one.create_app_password(Id::from_u128(2), &password, &[7; 32])
        .await
        .unwrap();
    one.set_calendar_link(Id::from_u128(2), &[7; 32], password.created_at)
        .await
        .unwrap();
    let robin = OidcLogin {
        id: Id::from_u128(4),
        name: AccountName::new("Robin").unwrap(),
        issuer: "https://login.example.com".to_owned(),
        subject: "robin".to_owned(),
        access_role: Some("planner".to_owned()),
        admin_role: Some("planner-admin".to_owned()),
    };
    let token = RefreshToken("Token".to_owned());
    let (start, end) = (
        WallTime::from_unix_millis(1),
        WallTime::from_unix_millis(1_000),
    );
    one.start_oidc_session(&robin, &[8; 32], Some(&token), start, end)
        .await
        .unwrap();
    let later = WallTime::from_unix_millis(1_000);
    let now = WallTime::from_unix_millis(1);
    assert!(
        one.start_session(&login(KIM, "Kim"), &[5; 32], now, later)
            .await
            .unwrap()
    );
    one.remember_device(Id::from_u128(9), &[6; 32])
        .await
        .unwrap();
    assert!(
        two.create_local_login(&login(Id::from_u128(3), "Alt"))
            .await
            .unwrap()
    );

    let copy = one.server_copy().await.unwrap();
    // Zweimal, weil nach einem Abbruch dasselbe noch einmal kommt.
    for _ in 0..2 {
        two.replace_with_copy(&copy.tables).await.unwrap();
        assert!(two.server_copy().await.unwrap().tables == copy.tables);
    }
    assert_eq!(two.initial_setup().await.unwrap().local_admin(), Some(KIM));
    let old = AccountName::new("Alt").unwrap();
    assert!(two.local_login(&old).await.unwrap().is_none());
    assert!(two.session(&[5; 32], now, later).await.unwrap().is_some());
}

#[tokio::test]
async fn unusable_copy_changes_nothing() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "test.db").await;
    store
        .complete_setup(&login(KIM, "Kim"))
        .await
        .unwrap()
        .unwrap();
    let before = store.server_copy().await.unwrap();

    let mut missing = before.tables.clone();
    missing.pop();
    let mut other = before.tables.clone();
    other[0].table = "own_key".to_owned();
    let mut short = before.tables.clone();
    short[0].rows[0].pop();
    for tables in [vec![], missing, other, short] {
        let result = store.replace_with_copy(&tables).await;
        assert!(matches!(result, Err(StoreError::UnusableCopy)));
    }
    // Der Admin verweist auf ein Konto, das es nicht gibt.
    let mut dangling = before.tables.clone();
    dangling[0].rows.clear();
    let result = store.replace_with_copy(&dangling).await;
    assert!(matches!(result, Err(StoreError::Database(_))));
    let mut wrong_type = before.tables.clone();
    wrong_type[0].rows[0][0] = Cell::Text("kein Schlüssel".to_owned());
    let result = store.replace_with_copy(&wrong_type).await;
    assert!(matches!(result, Err(StoreError::Database(_))));

    assert!(store.server_copy().await.unwrap() == before);
}

#[tokio::test]
async fn every_change_to_accounts_counts_as_a_new_revision() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "test.db").await;
    let mut last = store.copy_revision().await.unwrap();
    let mut grew = async |what: &str| {
        let revision = store.copy_revision().await.unwrap();
        assert!(revision > last, "{what}");
        last = revision;
    };
    let kim = login(KIM, "Kim");
    let now = WallTime::from_unix_millis(1);
    let later = WallTime::from_unix_millis(1_000);
    store.complete_setup(&kim).await.unwrap().unwrap();
    grew("Einrichtung").await;
    store
        .start_session(&kim, &[1; 32], now, later)
        .await
        .unwrap();
    grew("Anmelden").await;
    allow(&store, KIM, Permission::EditProjects).await;
    grew("Rechte").await;
    store.change_password(&kim, "neu", &[1; 32]).await.unwrap();
    grew("Passwort").await;
    store.end_session(&[1; 32]).await.unwrap();
    grew("Abmelden").await;
    store.remember_device(KIM, &[1; 32]).await.unwrap();
    grew("Gerät").await;

    let mut saved = store.saved();
    saved.mark_unchanged();
    let revision = store.copy_revision().await.unwrap();
    store.own_secret([1; 32]).await.unwrap();
    assert!(saved.has_changed().unwrap());
    assert_eq!(store.copy_revision().await.unwrap(), revision);
}

#[tokio::test]
async fn second_server_has_no_setup_of_its_own() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "test.db").await;
    let lists = [
        list(0, "https://s1.example.com"),
        list(1, "https://s1.example.com"),
    ];
    assert!(store.become_second(&lists).await.unwrap());
    assert!(
        store
            .complete_setup(&login(KIM, "Kim"))
            .await
            .unwrap()
            .is_err()
    );

    // Ein neuer Versuch ersetzt die Listen des alten.
    let retry = [
        list(0, "https://neu.example.com"),
        list(1, "https://neu.example.com"),
    ];
    assert!(store.become_second(&retry).await.unwrap());
    assert_eq!(store.server_lists().await.unwrap(), retry);

    let set_up = open(&directory, "set-up.db").await;
    set_up
        .complete_setup(&login(KIM, "Kim"))
        .await
        .unwrap()
        .unwrap();
    assert!(!set_up.become_second(&lists).await.unwrap());
    assert_eq!(set_up.server_list().await.unwrap(), None);
}

#[tokio::test]
async fn lists_are_kept_and_only_build_on_the_current_one() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory, "test.db").await;
    assert_eq!(store.server_list().await.unwrap(), None);
    let all = [
        list(0, "https://s1.example.com"),
        list(1, "https://s1.example.com"),
        list(2, "https://s1.example.com"),
    ];
    assert!(store.add_server_lists(None, &all[..2]).await.unwrap());
    // Jemand anderes hat gleichzeitig dasselbe versucht.
    assert!(!store.add_server_lists(None, &all[..2]).await.unwrap());
    let known = Some(all[1].list.term());
    assert!(store.add_server_lists(known, &all[2..]).await.unwrap());

    store.close().await;
    let store = open(&directory, "test.db").await;
    assert_eq!(store.server_lists().await.unwrap(), all);
    assert_eq!(
        store.server_list().await.unwrap().as_ref(),
        Some(&all[2].list)
    );
}

#[test]
fn complete_files_are_listed_and_announced() {
    let directory = TempDir::new().unwrap();
    let limits = FileLimits {
        max_file: 100,
        max_total: 100,
    };
    let files = FileStore::open(directory.path(), limits).unwrap();
    let mut added = files.added();
    let hash = ContentHash::of(b"Rider");
    let mut upload = files.upload(KIM, hash, 5).unwrap();
    upload.write_part(0, b"Rider", hash).unwrap();
    assert!(!added.has_changed().unwrap());
    assert_eq!(files.list().unwrap(), []);
    upload.finish().unwrap();
    assert!(added.has_changed().unwrap());
    added.mark_unchanged();
    assert_eq!(files.list().unwrap(), [(hash, 5)]);
}

#[tokio::test]
async fn second_server_knows_the_chosen_pc() {
    let directory = TempDir::new().unwrap();
    let one = open(&directory, "one.db").await;
    let two = open(&directory, "two.db").await;
    one.complete_setup(&login(KIM, "Kim"))
        .await
        .unwrap()
        .unwrap();
    let (pc, project, now) = (
        Id::from_u128(8),
        Id::from_u128(10),
        WallTime::from_unix_millis(1),
    );
    let known = one.remember_app(pc, PublicKey([8; 32]), KIM, now).await;
    assert!(known.unwrap());
    let project_exists = Change {
        content: ChangeContent {
            timestamp: Timestamp::from_parts(now, 0, pc),
            id: Id::from_u128(1),
            author: KIM,
            object: Project::object(project),
            action: Action::Delete,
            seen: BTreeSet::new(),
            seen_decisions: BTreeSet::new(),
        },
        signature: None,
    };
    one.save(&[project_exists], Delivery::Pending)
        .await
        .unwrap();
    let chosen = one.choose_temp_server(pc, &[project].into()).await;
    assert_eq!(chosen.unwrap(), Ok(()));

    // Zweimal, denn die Kopie muss sich auch ersetzen lassen.
    for _ in 0..2 {
        let copy = one.server_copy().await.unwrap();
        two.replace_with_copy(&copy.tables).await.unwrap();
        let expected = one.temp_server(now).await.unwrap();
        assert!(expected.is_some());
        assert_eq!(two.temp_server(now).await.unwrap(), expected);
    }
}
