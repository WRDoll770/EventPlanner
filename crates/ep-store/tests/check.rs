//! Prüft, dass der Test eines Backups unlesbare Werte in jeder Tabelle findet,
//! ohne die der Server nach dem Einspielen nicht richtig läuft.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use ep_core::{
    Accepted, Account, AccountName, Action, ChangeContent, ChatState, ChatTarget, Choice, Decision,
    Entry, FileContent, Id, Known, MainServer, Mutes, ObjectRef, Permission, PermissionSet, Person,
    Place, Project, PublicKey, ReadMarks, RoleName, Scope, ServerList, Signature, SignedServerList,
    Term, Timestamp, WallTime,
};
use ep_store::{
    AppPassword, LocalLogin, OidcLogin, OidcSettings, SavedOidcSettings, Store, StoreError,
};
use sqlx::{AssertSqlSafe, Connection, SqliteConnection, sqlite::SqliteConnectOptions};
use tempfile::TempDir;

const KIM: Id = Id::from_u128(1);
const ALEX: Id = Id::from_u128(2);
const NOW: WallTime = WallTime::from_unix_millis(1);
const TERM: Term = Term {
    promotions: 0,
    revision: 0,
};

/// Diese Tabellen prüft `check_everything` absichtlich nicht, siehe dort.
const NOT_CHECKED: &[&str] = &[
    "sessions",
    "devices",
    "refused_changes",
    "refused_decisions",
    "main_server",
    "device_pass",
    "app_devices",
    "lan_files_report",
    "hidden_bookings",
    "new_contents",
    "collected_changes",
    "brought_contents",
    "withheld_confirmations",
    "push_settings",
    "push_subscriptions",
    "message_keys",
    "message_key",
    "message_key_list",
    "envelopes",
    "envelope_contents",
    "sealed_contents",
];

/// Tabelle, Schaden und ein Teil der erwarteten Meldung.
const DAMAGE: &[(&str, &str, &str)] = &[
    ("changes", "UPDATE changes SET action = 99", "Spalte action"),
    (
        "decisions",
        "UPDATE decisions SET keep = x'01'",
        "Spalte keep",
    ),
    (
        "confirmations",
        "UPDATE confirmations SET written_at = x'01'",
        "Tabelle confirmations, Zeile 1, Spalte written_at",
    ),
    (
        "former_confirmations",
        "UPDATE former_confirmations SET written_at = x'01'",
        "Spalte written_at",
    ),
    (
        "accounts",
        "UPDATE accounts SET name = '' WHERE deleted = 0",
        "Konto ist beschädigt (Spalte name)",
    ),
    (
        "accounts",
        "UPDATE accounts SET id = x'01' WHERE deleted = 1",
        "Konto ist beschädigt (Spalte id)",
    ),
    (
        "local_logins",
        "UPDATE local_logins SET name_key = 'falsch' WHERE name_key = 'kim'",
        "Spalte name_key",
    ),
    (
        "local_logins",
        "UPDATE local_logins SET password_hash = CAST(x'ff' AS TEXT)",
        "Datenbank meldet einen Fehler",
    ),
    (
        "oidc_logins",
        "UPDATE oidc_logins SET issuer = CAST(x'ff' AS TEXT)",
        "Datenbank meldet einen Fehler",
    ),
    (
        "initial_setup",
        "UPDATE initial_setup SET local_admin = x'01'",
        "In initial_setup fehlt ein Eintrag aus local_logins",
    ),
    (
        "permissions",
        "UPDATE permissions SET permission = 99",
        "Spalte permission",
    ),
    (
        "permission_log",
        "UPDATE permission_log SET permission = 99",
        "Spalte permission",
    ),
    (
        "app_passwords",
        "UPDATE app_passwords SET password_hash = x'01'",
        "Spalte password_hash",
    ),
    (
        "calendar_links",
        "UPDATE calendar_links SET token_hash = x'01'",
        "Spalte password_hash",
    ),
    (
        "file_shares",
        "UPDATE file_shares SET entry = x'01'",
        "Spalte entry",
    ),
    (
        "file_links",
        "UPDATE file_links SET secret = x'01'",
        "Spalte secret",
    ),
    (
        "uploaded_contents",
        "UPDATE uploaded_contents SET hash = x'01'",
        "Spalte hash",
    ),
    (
        "refusals",
        "UPDATE refusals SET reason = 99",
        "Spalte reason",
    ),
    (
        "chat_mutes",
        "UPDATE chat_mutes SET state = 'laut'",
        "Spalte state",
    ),
    (
        "chat_reads",
        "UPDATE chat_reads SET state = 'laut'",
        "Spalte state",
    ),
    (
        "oidc_settings",
        "UPDATE oidc_settings SET issuer = CAST(x'ff' AS TEXT)",
        "Datenbank meldet einen Fehler",
    ),
    (
        "local_address",
        "UPDATE local_address SET address = CAST(x'ff' AS TEXT)",
        "Datenbank meldet einen Fehler",
    ),
    (
        "server_lists",
        "UPDATE server_lists SET signer = x'01'",
        "Spalte signer",
    ),
    (
        "own_key",
        "UPDATE own_key SET secret = x'01'",
        "Spalte secret",
    ),
    (
        "lan_files_secret",
        "UPDATE lan_files_secret SET secret = x'01'",
        "Spalte secret",
    ),
    (
        "data_state",
        "UPDATE data_state SET id = x'01'",
        "Spalte id",
    ),
    (
        "temp_server",
        "UPDATE temp_server SET public_key = x'01'",
        "Spalte public_key",
    ),
    (
        "temp_server_projects",
        "UPDATE temp_server_projects SET project = x'01'",
        "Spalte project",
    ),
    (
        "project_owners",
        "UPDATE project_owners SET project = x'01'",
        "Spalte project",
    ),
    (
        "project_roles",
        "UPDATE project_roles SET name = ''",
        "Spalte name",
    ),
    (
        "project_role_permissions",
        "UPDATE project_role_permissions SET permission = 99",
        "Spalte permission",
    ),
    (
        "project_members",
        "UPDATE project_members SET project = x'01'",
        "In project_member_permissions fehlt ein Eintrag aus project_members",
    ),
    (
        "project_member_permissions",
        "UPDATE project_member_permissions SET permission = 99",
        "Spalte permission",
    ),
    (
        "project_access_log",
        "UPDATE project_access_log SET after_granted = 1",
        "Spalte after_granted",
    ),
    (
        "copy_revision",
        "DELETE FROM copy_revision",
        "Datenbank meldet einen Fehler",
    ),
];

fn login(id: Id, name: &str) -> LocalLogin {
    LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: "Hash".to_owned(),
        is_temporary: false,
    }
}

fn change(id: u128) -> Entry {
    Entry::Change(ChangeContent {
        timestamp: Timestamp::from_parts(NOW, id as u32, KIM),
        id: Id::from_u128(id),
        author: KIM,
        object: ObjectRef {
            project: Id::from_u128(5),
            object: Id::from_u128(6),
        },
        action: Action::Delete,
        seen: BTreeSet::new(),
        seen_decisions: BTreeSet::new(),
    })
}

fn decision() -> Entry {
    Entry::Decision(Decision {
        timestamp: Timestamp::from_parts(NOW, 2, KIM),
        author: KIM,
        choice: Choice {
            conflict: Id::from_u128(7),
            object: ObjectRef {
                project: Id::from_u128(5),
                object: Id::from_u128(6),
            },
            scope: Scope::Deletion,
            contenders: [Id::from_u128(1)].into(),
            keep: Id::from_u128(1),
        },
    })
}

fn project_change() -> Entry {
    let Entry::Change(mut content) = change(4) else {
        unreachable!()
    };
    content.object = Project::object(content.object.project);
    Entry::Change(content)
}

async fn add_project_access(store: &Store) {
    let setup = store.initial_setup().await.unwrap();
    let kim = Person::from_local_login(Account::new(KIM, PermissionSet::EMPTY), &setup);
    let (project, role) = (Id::from_u128(5), Id::from_u128(8));
    let (read, edit) = (Permission::ReadProjects, Permission::EditProjects);
    let name = RoleName::new("Licht").unwrap();
    for changed in [
        store
            .create_project_role(kim, project, role, &name, NOW)
            .await,
        store
            .change_role_permission(kim, project, role, read, true, NOW)
            .await,
        store
            .change_member_role(kim, project, ALEX, Some(role), NOW)
            .await,
        store
            .change_member_permission(kim, project, ALEX, edit, Some(true), NOW)
            .await,
        store
            .change_project_owner(kim, project, ALEX, true, NOW)
            .await,
    ] {
        assert_eq!(changed.unwrap(), Ok(()));
    }
}

async fn accept(store: &Store, entries: &[Entry]) {
    let entries: Vec<_> = entries
        .iter()
        .map(|entry| (entry.clone(), Signature::from_bytes([1])))
        .collect();
    let judge = |entry: Entry, _: Known<'_>| {
        Ok(Accepted {
            written_at: entry.timestamp(),
            may_resolve: false,
            entry,
        })
    };
    let sign = |_: &Accepted, _: &Signature, place: Place| {
        Signature::from_bytes(place.number.to_be_bytes())
    };
    for outcome in store
        .accept(&entries, TERM, &judge, &|_| false, &sign)
        .await
        .unwrap()
    {
        outcome.unwrap();
    }
}

async fn add_accounts(store: &Store) {
    let kim = login(KIM, "Kim");
    store.complete_setup(&kim).await.unwrap().unwrap();
    for (id, name) in [(ALEX, "Alex"), (Id::from_u128(3), "Gelöscht")] {
        assert!(store.create_local_login(&login(id, name)).await.unwrap());
    }
    assert!(
        store
            .delete_account(KIM, Id::from_u128(3), NOW)
            .await
            .unwrap()
    );
    let robin = OidcLogin {
        id: Id::from_u128(4),
        name: AccountName::new("Robin").unwrap(),
        issuer: "https://login.example.com".to_owned(),
        subject: "robin".to_owned(),
        access_role: Some("planner".to_owned()),
        admin_role: None,
    };
    let end = WallTime::from_unix_millis(1_000);
    store
        .start_oidc_session(&robin, &[8; 32], None, NOW, end)
        .await
        .unwrap();
    let setup = store.initial_setup().await.unwrap();
    let admin = Person::from_local_login(Account::new(KIM, PermissionSet::EMPTY), &setup);
    let changed = store.change_permission(admin, ALEX, Permission::EditProjects, true, NOW);
    assert_eq!(changed.await.unwrap(), Ok(true));
    let password = AppPassword {
        user_name: "kalender-alex".to_owned(),
        label: "Handy".to_owned(),
        created_at: NOW,
    };
    store
        .create_app_password(ALEX, &password, &[7; 32])
        .await
        .unwrap();
    store.set_calendar_link(ALEX, &[7; 32], NOW).await.unwrap();
}

/// Eine Datenbank mit mindestens einer Zeile in jeder geprüften Tabelle.
async fn healthy(path: &Path) {
    let store = Store::open(path).await.unwrap();
    add_accounts(&store).await;

    accept(&store, &[change(1), decision()]).await;
    store.start_over(Some(Id::from_u128(9))).await.unwrap();
    accept(&store, &[change(3), project_change()]).await;
    add_project_access(&store).await;

    let settings = OidcSettings {
        issuer: "https://login.example.com".to_owned(),
        client_id: "planner".to_owned(),
        encrypted_client_secret: None,
        redirect_urls: vec!["https://planner.example.com".to_owned()],
        access_role: Some("planner".to_owned()),
        admin_role: None,
        roles_claim: "roles".to_owned(),
    };
    let saved = SavedOidcSettings {
        active: Some(settings),
        draft: None,
    };
    store.save_oidc_settings(&saved, false).await.unwrap();
    let address = Some("https://lan.example.com");
    store.set_local_address(address).await.unwrap();
    let key = PublicKey([1; 32]);
    let first = MainServer {
        key,
        address: "https://planner.example.com".to_owned(),
    };
    let list = SignedServerList {
        list: ServerList::from_parts(TERM, first, None).unwrap(),
        signer: key,
        signature: Signature::from_bytes([1; 64]),
    };
    assert!(store.add_server_lists(None, &[list]).await.unwrap());
    store.own_secret([3; 32]).await.unwrap();
    store.lan_secret([4; 32]).await.unwrap();
    let content = FileContent {
        hash: [1; 32],
        size: 1,
    };
    store.remember_upload(ALEX, content, NOW).await.unwrap();
    let refusal = ([1; 32], ep_core::Refusal::Outdated);
    store.remember_refusals(&[refusal]).await.unwrap();
    let mut chats = ChatState {
        read: ReadMarks::new(NOW),
        muted: Mutes::default(),
    };
    chats.muted.set(ChatTarget::Person(KIM), true, NOW);
    let merged = store.merge_chat_state(ALEX, &chats, NOW).await;
    assert_eq!(merged.unwrap(), chats);
    store.close().await;

    execute(
        path,
        "INSERT INTO file_shares SELECT zeroblob(16), zeroblob(16), id
         FROM accounts WHERE name = 'Alex';
         INSERT INTO file_links
         SELECT zeroblob(16), zeroblob(16), zeroblob(16), zeroblob(16), NULL, 0, NULL, id, 0
         FROM accounts WHERE name = 'Alex';
         INSERT INTO temp_server SELECT 1, zeroblob(16), zeroblob(32), id
         FROM accounts WHERE name = 'Alex';
         INSERT INTO temp_server_projects VALUES (zeroblob(16))",
    )
    .await;
}

/// Führt SQL am Speicher vorbei aus, auch wenn danach Verweise nicht stimmen.
/// Liefert die Zahl der betroffenen Zeilen.
async fn execute(path: &Path, sql: &str) -> u64 {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .foreign_keys(false);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    let result = sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
    result.rows_affected()
}

async fn check(path: &Path) -> Result<(), StoreError> {
    let store = Store::open(path).await.unwrap();
    let result = store.check_everything().await;
    store.close().await;
    result
}

/// Eine Kopie von `original`, in der `sql` gelaufen ist.
async fn damaged_copy(directory: &TempDir, original: &Path, sql: &str) -> PathBuf {
    let copy = directory.path().join("copy.db");
    std::fs::copy(original, &copy).unwrap();
    assert!(execute(&copy, sql).await > 0, "{sql} ändert nichts");
    copy
}

#[tokio::test]
async fn full_check_accepts_healthy_data_and_finds_damage_in_each_table() {
    let directory = TempDir::new().unwrap();
    let original = directory.path().join("original.db");
    healthy(&original).await;
    check(&original).await.unwrap();

    for (_, sql, expected) in DAMAGE {
        let copy = damaged_copy(&directory, &original, sql).await;
        let message = check(&copy).await.expect_err(sql).to_string();
        assert!(message.contains(expected), "{sql}: {message}");
    }
}

/// Nach dem Einspielen melden sich ohnehin alle neu an.
#[tokio::test]
async fn unreadable_session_does_not_fail_the_check() {
    let directory = TempDir::new().unwrap();
    let original = directory.path().join("original.db");
    healthy(&original).await;
    let sql = "UPDATE sessions SET token_hash = x'01'";
    let copy = damaged_copy(&directory, &original, sql).await;
    check(&copy).await.unwrap();
}

/// Schlägt bei jeder neuen Tabelle an. Dann muss jemand entscheiden, ob der
/// Server nach dem Einspielen eines Backups ohne sie auskommt.
#[tokio::test]
async fn every_table_is_either_checked_or_listed_as_not_checked() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("test.db");
    Store::open(&path).await.unwrap().close().await;
    let options = SqliteConnectOptions::new().filename(&path);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    let found: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    let checked = DAMAGE.iter().map(|(table, ..)| *table);
    let known: BTreeSet<&str> = checked.chain(NOT_CHECKED.iter().copied()).collect();
    assert_eq!(found, known, "Bitte in DAMAGE oder NOT_CHECKED eintragen");
}
