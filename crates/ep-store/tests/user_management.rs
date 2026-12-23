//! Prüft Rechte, ihr Protokoll, Sperren und Löschen mit einer echten Datei.

use ep_core::{
    Account, AccountName, Denied, Id, InitialSetup, Permission, PermissionSet, Person, WallTime,
};
use ep_store::{AppPassword, LocalLogin, Store, TokenHash};
use tempfile::TempDir;

const TOKEN: TokenHash = [1; 32];
const START: WallTime = WallTime::from_unix_millis(1_000);
const END: WallTime = WallTime::from_unix_millis(2_000);

fn login(id: u128, name: &str) -> LocalLogin {
    LocalLogin {
        id: Id::from_u128(id),
        name: AccountName::new(name).unwrap(),
        password_hash: format!("hash {id}"),
        is_temporary: false,
    }
}

/// Mit dem Admin „kim“ und den Konten „Alex“ und „Zoe“.
async fn with_accounts(directory: &TempDir) -> (Store, Person, [LocalLogin; 2]) {
    let store = Store::open(directory.path().join("test.db")).await.unwrap();
    let kim = login(1, "kim");
    store.complete_setup(&kim).await.unwrap().unwrap();
    let others = [login(3, "Zoe"), login(2, "Alex")];
    for other in &others {
        assert!(store.create_local_login(other).await.unwrap());
    }
    let setup = store.initial_setup().await.unwrap();
    let kim = Person::from_local_login(Account::new(kim.id, PermissionSet::EMPTY), &setup);
    let [zoe, alex] = others;
    (store, kim, [alex, zoe])
}

#[tokio::test]
async fn permissions_are_loaded_with_the_session_and_the_list() {
    let directory = TempDir::new().unwrap();
    let (store, kim, [alex, _]) = with_accounts(&directory).await;
    let started = store.start_session(&alex, &TOKEN, START, END).await;
    assert!(started.unwrap());
    let mut expected: Vec<Permission> = Vec::new();
    for enabled in [true, false] {
        for permission in Permission::ALL {
            let changed = store
                .change_permission(kim, alex.id, permission, enabled, START)
                .await;
            assert_eq!(changed.unwrap(), Ok(true));
            expected.retain(|other| *other != permission);
            expected.extend(enabled.then_some(permission));

            let account = Account::new(alex.id, expected.iter().copied().collect());
            let owner = store.session(&TOKEN, START, START).await.unwrap();
            assert_eq!(owner.unwrap().account, account);
            let list = store.accounts().await.unwrap();
            assert_eq!(list[0].account, account);
            assert_eq!(list[1].account.permissions(), PermissionSet::EMPTY);
        }
    }
    let names: Vec<_> = store.accounts().await.unwrap();
    let names: Vec<_> = names.iter().map(|account| account.name.as_str()).collect();
    assert_eq!(names, ["Alex", "kim", "Zoe"]);
}

#[tokio::test]
async fn refused_and_repeated_changes_leave_no_trace() {
    let directory = TempDir::new().unwrap();
    let (store, kim, [alex, zoe]) = with_accounts(&directory).await;
    let user = Person::from_local_login(
        Account::new(zoe.id, Permission::ALL.into_iter().collect()),
        &InitialSetup::open(),
    );
    let edit = Permission::EditProjects;
    for target in [alex.id, Id::from_u128(9)] {
        let changed = store.change_permission(user, target, edit, true, START);
        assert_eq!(changed.await.unwrap(), Err(Denied::NotAdmin));
    }
    let unknown = store.change_permission(kim, Id::from_u128(9), edit, true, START);
    assert_eq!(unknown.await.unwrap(), Ok(false));
    let same = store.change_permission(kim, alex.id, edit, false, START);
    assert_eq!(same.await.unwrap(), Ok(true));
    assert_eq!(store.permission_changes(None, 10).await.unwrap(), []);
    let list = store.accounts().await.unwrap();
    assert!(
        list.iter()
            .all(|account| account.account.permissions() == PermissionSet::EMPTY)
    );
}

/// Zwei Admins schalten gleichzeitig verschiedene Rechte. Keine Änderung darf
/// die andere überschreiben.
#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_changes_are_all_kept() {
    let directory = TempDir::new().unwrap();
    let (store, kim, [alex, _]) = with_accounts(&directory).await;
    let changes = Permission::ALL.map(|permission| {
        let store = store.clone();
        let target = alex.id;
        tokio::spawn(async move {
            store
                .change_permission(kim, target, permission, true, START)
                .await
        })
    });
    for change in changes {
        assert_eq!(change.await.unwrap().unwrap(), Ok(true));
    }
    let list = store.accounts().await.unwrap();
    assert_eq!(
        list[0].account.permissions(),
        Permission::ALL.into_iter().collect()
    );
    let log = store.permission_changes(None, 100).await.unwrap();
    assert_eq!(log.len(), Permission::ALL.len());
}

#[tokio::test]
async fn log_survives_reopening_and_can_be_read_in_pages() {
    let directory = TempDir::new().unwrap();
    let (store, kim, [alex, zoe]) = with_accounts(&directory).await;
    let material = Permission::EditMaterial;
    for (target, enabled, time) in [(&alex, true, 5), (&zoe, true, 6), (&alex, false, 7)] {
        let time = WallTime::from_unix_millis(time);
        let changed = store.change_permission(kim, target.id, material, enabled, time);
        assert_eq!(changed.await.unwrap(), Ok(true));
    }
    store.close().await;

    let store = Store::open(directory.path().join("test.db")).await.unwrap();
    let first = store.permission_changes(None, 2).await.unwrap();
    let rest = store
        .permission_changes(Some(first[1].number), 2)
        .await
        .unwrap();
    let all: Vec<_> = first
        .iter()
        .chain(&rest)
        .map(|change| {
            assert_eq!(change.author.0, kim.account().id());
            assert_eq!(change.author.1.as_str(), "kim");
            assert_eq!(change.permission, material);
            let name = change.account.1.as_str();
            (name, change.enabled, change.at.as_unix_millis())
        })
        .collect();
    assert_eq!(
        all,
        [("Alex", false, 7), ("Zoe", true, 6), ("Alex", true, 5)]
    );
}

#[tokio::test]
async fn blocking_ends_sessions_and_prevents_new_ones() {
    let directory = TempDir::new().unwrap();
    let (store, _, [alex, zoe]) = with_accounts(&directory).await;
    let is_signed_in = async |token| store.session(&token, START, START).await.unwrap().is_some();
    assert!(
        store
            .start_session(&alex, &TOKEN, START, END)
            .await
            .unwrap()
    );
    assert!(
        store
            .start_session(&zoe, &[2; 32], START, END)
            .await
            .unwrap()
    );

    // `alex` ist schon geladen, wie bei einer Anmeldung, die gerade läuft.
    assert!(store.set_blocked(alex.id, true).await.unwrap());
    assert!(store.is_blocked(alex.id).await.unwrap());
    assert!(!is_signed_in(TOKEN).await);
    assert!(is_signed_in([2; 32]).await);
    assert!(
        !store
            .start_session(&alex, &TOKEN, START, END)
            .await
            .unwrap()
    );
    let blocked: Vec<_> = store.accounts().await.unwrap();
    let blocked: Vec<_> = blocked.iter().map(|account| account.is_blocked).collect();
    assert_eq!(blocked, [true, false, false]);

    assert!(store.set_blocked(alex.id, false).await.unwrap());
    assert!(!is_signed_in(TOKEN).await);
    assert!(
        store
            .start_session(&alex, &TOKEN, START, END)
            .await
            .unwrap()
    );
    assert!(!store.set_blocked(Id::from_u128(9), true).await.unwrap());
}

#[tokio::test]
async fn deleting_removes_access_and_keeps_the_name() {
    let directory = TempDir::new().unwrap();
    let (store, kim, [alex, zoe]) = with_accounts(&directory).await;
    for (login, token, user) in [(&alex, &TOKEN, "alex-app"), (&zoe, &[8; 32], "zoe-app")] {
        assert!(store.start_session(login, token, START, END).await.unwrap());
        let edit = Permission::EditProjects;
        let changed = store.change_permission(kim, login.id, edit, true, START);
        assert_eq!(changed.await.unwrap(), Ok(true));
        let password = AppPassword {
            user_name: user.to_owned(),
            label: "Test".to_owned(),
            created_at: START,
        };
        let created = store.create_app_password(login.id, &password, &[7; 32]);
        created.await.unwrap();
        let linked = store.set_calendar_link(login.id, token, START);
        linked.await.unwrap();
    }

    assert!(
        store
            .delete_account(kim.account().id(), alex.id, START)
            .await
            .unwrap()
    );
    assert!(
        !store
            .delete_account(kim.account().id(), alex.id, START)
            .await
            .unwrap()
    );
    assert!(
        !store
            .delete_account(kim.account().id(), Id::from_u128(9), START)
            .await
            .unwrap()
    );
    assert!(store.session(&TOKEN, START, START).await.unwrap().is_none());
    assert!(store.local_login(&alex.name).await.unwrap().is_none());
    assert_eq!(store.calendar_link(alex.id).await.unwrap(), None);
    assert_eq!(store.calendar_link(zoe.id).await.unwrap(), Some(START));
    assert!(
        store
            .app_password_owner("alex-app", WallTime::from_unix_millis(0))
            .await
            .unwrap()
            .is_none()
    );
    // `alex` wurde vorher geladen, wie bei einer gleichzeitigen Anmeldung.
    assert!(
        !store
            .start_session(&alex, &TOKEN, START, END)
            .await
            .unwrap()
    );

    // Zoe merkt davon nichts.
    let owner = store
        .session(&[8; 32], START, START)
        .await
        .unwrap()
        .unwrap();
    assert!(
        owner
            .account
            .permissions()
            .contains(Permission::EditProjects)
    );
    assert!(
        store
            .app_password_owner("zoe-app", WallTime::from_unix_millis(0))
            .await
            .unwrap()
            .is_some()
    );

    let names = store.account_names().await.unwrap();
    let names: Vec<_> = names
        .iter()
        .map(|one| (one.name.as_str(), one.is_blocked, one.is_deleted))
        .collect();
    let there = |name| (name, false, false);
    assert_eq!(names, [("Alex", false, true), there("kim"), there("Zoe")]);
    assert_eq!(store.accounts().await.unwrap().len(), 2);
    assert_eq!(store.permission_changes(None, 10).await.unwrap().len(), 2);
}

/// Die Regel prüft vorher `Person::check_deletion`. Selbst ohne sie bliebe alles.
#[tokio::test]
async fn deleting_the_local_admin_changes_nothing() {
    let directory = TempDir::new().unwrap();
    let (store, kim, _) = with_accounts(&directory).await;
    assert!(
        store
            .delete_account(kim.account().id(), kim.account().id(), START)
            .await
            .is_err()
    );
    assert!(store.local_admin().await.unwrap().is_some());
    assert_eq!(store.accounts().await.unwrap().len(), 3);
}
