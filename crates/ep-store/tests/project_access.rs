//! Prüft Owner, Rollen und Einträge in Projekten mit einer echten Datenbank.

use ep_core::{
    Accepted, Account, AccountName, Action, ChangeContent, Denied, Entry, Field, FileName,
    FileNode, Id, InitialSetup, Known, ObjectRef, Permission, PermissionSet, Person, Place,
    Project, ProjectAccess, RoleName, Signature, Term, Timestamp, Value, WallTime,
};
use ep_store::{
    AccessChange, ChangedAccess, LocalLogin, LoggedEntry, LoggedMember, LoggedRole,
    ProjectAccessError, Store, StoreError,
};
use tempfile::TempDir;

const GALA: Id = Id::from_u128(0xa0);
const FAIR: Id = Id::from_u128(0xb0);
const ROLE: Id = Id::from_u128(0xc0);
const OTHER_ROLE: Id = Id::from_u128(0xc1);
/// Admin
const KIM: Id = Id::from_u128(1);
/// Darf allgemein Projekte lesen und schreiben.
const ALEX: Id = Id::from_u128(2);
const ROBIN: Id = Id::from_u128(3);
const NOW: WallTime = WallTime::from_unix_millis(1);

fn set(permissions: &[Permission]) -> PermissionSet {
    permissions.iter().copied().collect()
}

fn general() -> PermissionSet {
    set(&[
        Permission::ReadProjects,
        Permission::EditProjects,
        Permission::EditWiki,
    ])
}

fn name(text: &str) -> RoleName {
    RoleName::new(text).unwrap()
}

fn person_with(id: Id, permissions: PermissionSet) -> Person {
    let mut setup = InitialSetup::open();
    setup.complete(KIM).unwrap();
    Person::from_local_login(Account::new(id, permissions), &setup)
}

fn kim() -> Person {
    person_with(KIM, PermissionSet::EMPTY)
}

fn alex() -> Person {
    person_with(ALEX, general())
}

/// Mit dem Admin Kim, zwei Konten und zwei Projekten von Kim, noch ohne Owner.
async fn with_projects(directory: &TempDir) -> Store {
    let store = Store::open(directory.path().join("test.db")).await.unwrap();
    let login = |id, name| LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: "unbenutzt".to_owned(),
        is_temporary: false,
    };
    let kims = login(KIM, "Kim");
    store.complete_setup(&kims).await.unwrap().unwrap();
    for (id, name) in [(ALEX, "Alex"), (ROBIN, "Robin")] {
        assert!(store.create_local_login(&login(id, name)).await.unwrap());
    }
    for permission in general().iter() {
        let now = WallTime::from_unix_millis(1);
        let changed = store.change_permission(kim(), ALEX, permission, true, now);
        assert_eq!(changed.await.unwrap(), Ok(true));
    }
    write_project(&store, KIM, GALA, false).await;
    write_project(&store, KIM, FAIR, false).await;
    store
}

async fn write_project(store: &Store, author: Id, project: Id, owns: bool) {
    let name = Action::Set {
        field: Field::new("name"),
        value: Value::Text("Gala".to_owned()),
    };
    write(store, author, Project::object(project), name, owns).await;
}

/// Bestätigt eine Änderung, so wie der Abgleich.
async fn write(store: &Store, author: Id, object: ObjectRef, action: Action, owns: bool) {
    let number = store.last_number().await.unwrap() + 1;
    let change = Entry::Change(ChangeContent {
        timestamp: Timestamp::from_parts(WallTime::from_unix_millis(number), 0, KIM),
        id: Id::from_u128(number.into()),
        author,
        object,
        action,
        seen: [].into(),
        seen_decisions: [].into(),
    });
    let judge = |entry: Entry, _: Known<'_>| {
        Ok(Accepted {
            written_at: entry.timestamp(),
            entry,
            may_resolve: false,
        })
    };
    let sign = |_: &Accepted, _: &Signature, _: Place| Signature::from_bytes([2]);
    let entries = [(change, Signature::from_bytes([1]))];
    let owns = |_| owns;
    let outcomes = store.accept(&entries, Term::default(), &judge, &owns, &sign);
    assert!(outcomes.await.unwrap()[0].is_ok());
}

async fn add_folder(store: &Store, author: Id, object: ObjectRef, owns: bool) {
    for action in FileNode::create_folder(&FileName::new("Licht").unwrap(), None) {
        write(store, author, object, action, owns).await;
    }
}

/// Was das Konto in dem Projekt darf, wenn es allgemein `general` hat.
async fn rights(store: &Store, account: Id, project: Id, general: PermissionSet) -> PermissionSet {
    let accesses = store.project_accesses(account).await.unwrap();
    let access = accesses.get(project);
    // Beide Wege müssen dasselbe liefern.
    let person = person_with(account, general);
    let within = store.person_within(person, project).await.unwrap();
    assert_eq!(within, person.within(access));
    access.permissions(general)
}

async fn make_owner(store: &Store, account: Id, project: Id) {
    let changed = store.change_project_owner(kim(), project, account, true, NOW);
    assert_eq!(changed.await.unwrap(), Ok(()));
}

async fn create_role(
    store: &Store,
    person: Person,
    project: Id,
    role: Id,
    text: &str,
) -> Result<Result<(), ProjectAccessError>, StoreError> {
    let name = name(text);
    store
        .create_project_role(person, project, role, &name, NOW)
        .await
}

async fn allow_in_role(store: &Store, role: Id, permissions: &[Permission]) {
    for permission in permissions {
        let changed = store.change_role_permission(alex(), GALA, role, *permission, true, NOW);
        assert_eq!(changed.await.unwrap(), Ok(()));
    }
}

async fn change(store: &Store, permission: Permission, enabled: Option<bool>) {
    let changed = store.change_member_permission(alex(), GALA, ROBIN, permission, enabled, NOW);
    assert_eq!(changed.await.unwrap(), Ok(()));
}

async fn give(store: &Store, role: Option<Id>) {
    let changed = store.change_member_role(alex(), GALA, ROBIN, role, NOW);
    assert_eq!(changed.await.unwrap(), Ok(()));
}

#[tokio::test]
async fn existing_projects_have_neither_owners_nor_entries() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    let expected = set(&[Permission::ReadProjects, Permission::EditProjects]);
    for project in [GALA, FAIR] {
        assert_eq!(rights(&store, ALEX, project, general()).await, expected);
        let overview = store.project_access(kim(), project).await.unwrap().unwrap();
        assert!(overview.members.is_empty() && overview.roles.is_empty());
    }
}

#[tokio::test]
async fn whoever_creates_a_project_owns_only_that_one() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    let [new, foreign, blind] = [1, 2, 3].map(|n| Id::from_u128(0xd0 + n));
    write_project(&store, ALEX, new, true).await;
    // Wer später etwas daran ändert, wird es nicht, auch nicht nach dem Entziehen.
    write_project(&store, ROBIN, new, true).await;
    write_project(&store, KIM, foreign, true).await;
    write_project(&store, ALEX, foreign, true).await;
    write_project(&store, ALEX, blind, false).await;
    // Schon vor dem Update angelegt.
    write_project(&store, ALEX, GALA, true).await;
    // Ein Eintrag im Projekt legt es noch nicht an.
    let early = Id::from_u128(0xd9);
    add_folder(&store, ROBIN, FileNode::object(early, ROLE), true).await;
    write_project(&store, ALEX, early, true).await;

    let owned = async |account| {
        let accesses = store.project_accesses(account).await.unwrap();
        let owned = accesses.iter().filter(|(_, access)| access.is_owner);
        owned.map(|(project, _)| project).collect::<Vec<_>>()
    };
    assert_eq!(owned(ALEX).await, [new, early]);
    assert_eq!(owned(ROBIN).await, []);
    assert_eq!(owned(KIM).await, [foreign]);
}

#[tokio::test]
async fn only_owners_and_admins_manage_a_project() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    make_owner(&store, ALEX, GALA).await;
    let read = Permission::ReadProjects;
    let robin = person_with(ROBIN, Permission::ALL.into_iter().collect());
    for (person, project, expected) in [
        (kim(), GALA, Ok(())),
        (kim(), FAIR, Ok(())),
        (alex(), GALA, Ok(())),
        (alex(), FAIR, Err(Denied::NotOwner.into())),
        (robin, GALA, Err(Denied::NotOwner.into())),
        (kim(), ROLE, Err(ProjectAccessError::UnknownProject)),
    ] {
        let shown = store.project_access(person, project).await.unwrap();
        assert_eq!(shown.map(|_| ()), expected);
        let role = Id::from_u128(0xe0);
        let changes = [
            store
                .create_project_role(person, project, role, &name("Ton"), NOW)
                .await,
            store
                .rename_project_role(person, project, role, &name("Licht"), NOW)
                .await,
            store
                .change_role_permission(person, project, role, read, true, NOW)
                .await,
            store
                .change_member_role(person, project, ROBIN, Some(role), NOW)
                .await,
            store
                .change_member_permission(person, project, ROBIN, read, Some(false), NOW)
                .await,
            store
                .remove_project_member(person, project, ROBIN, NOW)
                .await,
            store.delete_project_role(person, project, role, NOW).await,
        ];
        for changed in changes {
            assert_eq!(changed.unwrap(), expected);
        }
        let expected = match expected {
            Ok(()) if person != kim() => Err(Denied::NotAdmin.into()),
            expected => expected,
        };
        for enabled in [true, false] {
            let changed = store.change_project_owner(person, project, ROBIN, enabled, NOW);
            assert_eq!(changed.await.unwrap(), expected);
        }
    }
    // Gesperrt wird nach dem Entziehen sofort.
    let ended = store.change_project_owner(kim(), GALA, ALEX, false, NOW);
    assert_eq!(ended.await.unwrap(), Ok(()));
    let shown = store.project_access(alex(), GALA).await.unwrap();
    assert_eq!(shown, Err(Denied::NotOwner.into()));
}

#[tokio::test]
async fn server_wide_rights_cannot_be_given_in_a_project() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    make_owner(&store, ALEX, GALA).await;
    let created = create_role(&store, alex(), GALA, ROLE, "Alles");
    assert_eq!(created.await.unwrap(), Ok(()));
    for permission in Permission::ALL {
        let expected = if permission.is_for_projects() {
            Ok(())
        } else {
            Err(Denied::NotInProject(permission).into())
        };
        for person in [alex(), kim()] {
            let changed = store.change_role_permission(person, GALA, ROLE, permission, true, NOW);
            assert_eq!(changed.await.unwrap(), expected);
            let changed =
                store.change_member_permission(person, GALA, ROBIN, permission, Some(true), NOW);
            assert_eq!(changed.await.unwrap(), expected);
        }
    }
    let robin = person_with(ROBIN, PermissionSet::EMPTY);
    let robin = store.person_within(robin, GALA).await.unwrap();
    assert!(!robin.is_admin());
    let permissions = robin.account().permissions();
    assert_eq!(permissions, PermissionSet::ALL_IN_PROJECT);
}

#[tokio::test]
async fn role_and_exceptions_decide_together() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    make_owner(&store, ALEX, GALA).await;
    for (id, text) in [(ROLE, "Licht"), (OTHER_ROLE, "Ton")] {
        let created = create_role(&store, alex(), GALA, id, text);
        assert_eq!(created.await.unwrap(), Ok(()));
    }
    let (read, chat) = (Permission::ReadProjects, Permission::ReadChat);
    let (files, edit) = (Permission::ReadFiles, Permission::EditProjects);
    allow_in_role(&store, ROLE, &[read, chat]).await;
    allow_in_role(&store, OTHER_ROLE, &[read, edit]).await;
    let robin = async || rights(&store, ROBIN, GALA, PermissionSet::EMPTY).await;

    assert_eq!(robin().await, PermissionSet::EMPTY);
    give(&store, Some(ROLE)).await;
    assert_eq!(robin().await, set(&[read, chat]));
    // Mit dieser und ohne jene Berechtigung.
    change(&store, files, Some(true)).await;
    change(&store, chat, Some(false)).await;
    assert_eq!(robin().await, set(&[read, files]));
    // Eine Änderung der Rolle wirkt sofort, die Ausnahmen bleiben.
    allow_in_role(&store, ROLE, &[edit]).await;
    assert_eq!(robin().await, set(&[read, files, edit]));
    give(&store, Some(OTHER_ROLE)).await;
    assert_eq!(robin().await, set(&[read, edit, files]));
    change(&store, files, None).await;
    assert_eq!(robin().await, set(&[read, edit]));
    // Ohne Rolle bleibt, was einzeln eingestellt ist: Lesen im Chat ist verboten.
    change(&store, files, Some(true)).await;
    give(&store, None).await;
    assert_eq!(robin().await, set(&[files]));
    let with_general = rights(&store, ROBIN, GALA, set(&[read, chat])).await;
    assert_eq!(with_general, set(&[read, files]));
    // Im anderen Projekt hat sich nie etwas geändert.
    let elsewhere = rights(&store, ROBIN, FAIR, PermissionSet::EMPTY).await;
    assert_eq!(elsewhere, PermissionSet::EMPTY);

    // Ist nichts mehr eingestellt, gibt es auch keinen Eintrag mehr.
    change(&store, files, None).await;
    let has_entry = async || {
        let overview = store.project_access(kim(), GALA).await.unwrap().unwrap();
        overview.members.contains_key(&ROBIN)
    };
    assert!(has_entry().await);
    change(&store, chat, None).await;
    assert!(!has_entry().await);

    give(&store, Some(ROLE)).await;
    let removed = store.remove_project_member(alex(), GALA, ROBIN, NOW);
    assert_eq!(removed.await.unwrap(), Ok(()));
    assert_eq!(robin().await, PermissionSet::EMPTY);
}

/// Verboten ist nur, was ausdrücklich verboten wurde. Alles andere folgt den
/// allgemeinen Rechten, auch wenn die sich später ändern.
#[tokio::test]
async fn general_rights_count_unless_the_project_bans_them() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    let (read, edit) = (Permission::ReadProjects, Permission::EditProjects);
    let changed = store.change_member_permission(kim(), GALA, ALEX, edit, Some(false), NOW);
    assert_eq!(changed.await.unwrap(), Ok(()));
    assert_eq!(rights(&store, ALEX, GALA, general()).await, set(&[read]));
    let unchanged = rights(&store, ALEX, FAIR, general()).await;
    assert_eq!(unchanged, set(&[read, edit]));
    let more = set(&[read, edit, Permission::ReadFiles]);
    let expected = set(&[read, Permission::ReadFiles]);
    assert_eq!(rights(&store, ALEX, GALA, more).await, expected);
    let nothing = rights(&store, ALEX, GALA, PermissionSet::EMPTY).await;
    assert_eq!(nothing, PermissionSet::EMPTY);
    // Rechte für den ganzen Server bleiben auch in diesem Projekt.
    let person = store.person_within(alex(), GALA).await.unwrap();
    let permissions = person.account().permissions();
    assert!(permissions.contains(Permission::EditWiki));

    // Als Owner darf Alex alles. Danach gilt das Verbot wieder.
    make_owner(&store, ALEX, GALA).await;
    let all = PermissionSet::ALL_IN_PROJECT;
    assert_eq!(rights(&store, ALEX, GALA, general()).await, all);
    let ended = store.change_project_owner(kim(), GALA, ALEX, false, NOW);
    assert_eq!(ended.await.unwrap(), Ok(()));
    assert_eq!(rights(&store, ALEX, GALA, general()).await, set(&[read]));
}

#[tokio::test]
async fn roles_belong_to_one_project_and_stay_while_in_use() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    make_owner(&store, ALEX, GALA).await;
    let created = create_role(&store, alex(), GALA, ROLE, "Licht");
    assert_eq!(created.await.unwrap(), Ok(()));
    let again = create_role(&store, alex(), GALA, OTHER_ROLE, "LICHT");
    assert_eq!(again.await.unwrap(), Err(ProjectAccessError::RoleNameTaken));
    let elsewhere = create_role(&store, kim(), FAIR, OTHER_ROLE, "Licht");
    assert_eq!(elsewhere.await.unwrap(), Ok(()));
    // Die eigene Schreibweise darf man ändern.
    let new_name = name("licht");
    let renamed = store.rename_project_role(alex(), GALA, ROLE, &new_name, NOW);
    assert_eq!(renamed.await.unwrap(), Ok(()));

    let unknown = Err(ProjectAccessError::UnknownRole);
    let read = Permission::ReadProjects;
    let attempts = [
        store
            .rename_project_role(alex(), GALA, OTHER_ROLE, &name("Ton"), NOW)
            .await,
        store
            .change_role_permission(alex(), GALA, OTHER_ROLE, read, true, NOW)
            .await,
        store
            .change_member_role(alex(), GALA, ROBIN, Some(OTHER_ROLE), NOW)
            .await,
        store
            .delete_project_role(alex(), GALA, OTHER_ROLE, NOW)
            .await,
    ];
    for attempt in attempts {
        assert_eq!(attempt.unwrap(), unknown);
    }
    let nobody = store.change_member_role(alex(), GALA, ROLE, Some(ROLE), NOW);
    let expected = Err(ProjectAccessError::UnknownAccount);
    assert_eq!(nobody.await.unwrap(), expected);

    give(&store, Some(ROLE)).await;
    let deleted = store.delete_project_role(alex(), GALA, ROLE, NOW);
    let expected = Err(ProjectAccessError::RoleInUse(1));
    assert_eq!(deleted.await.unwrap(), expected);
    give(&store, None).await;
    let deleted = store.delete_project_role(alex(), GALA, ROLE, NOW);
    assert_eq!(deleted.await.unwrap(), Ok(()));
    let overview = store.project_access(kim(), GALA).await.unwrap().unwrap();
    assert!(overview.roles.is_empty());
}

#[tokio::test]
async fn deleted_accounts_leave_nothing_behind() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    make_owner(&store, ALEX, GALA).await;
    make_owner(&store, ROBIN, GALA).await;
    change(&store, Permission::ReadChat, Some(true)).await;
    assert!(store.delete_account(KIM, ROBIN, NOW).await.unwrap());
    let overview = store.project_access(kim(), GALA).await.unwrap().unwrap();
    assert_eq!(overview.members.keys().collect::<Vec<_>>(), [&ALEX]);
    // Eine späte Änderung macht das gelöschte Konto nicht wieder zum Owner.
    let new = Id::from_u128(0xd1);
    write_project(&store, ROBIN, new, true).await;
    let overview = store.project_access(kim(), new).await.unwrap().unwrap();
    assert!(overview.members.is_empty());
    let changed = store.change_project_owner(kim(), GALA, ROBIN, true, NOW);
    let expected = Err(ProjectAccessError::UnknownAccount);
    assert_eq!(changed.await.unwrap(), expected);
}

#[tokio::test]
async fn second_server_gets_every_change() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    let mut last = store.copy_revision().await.unwrap();
    let mut grew = async |what: &str| {
        let revision = store.copy_revision().await.unwrap();
        assert!(revision > last, "{what}");
        last = revision;
    };
    make_owner(&store, ALEX, GALA).await;
    grew("Owner").await;
    let created = create_role(&store, alex(), GALA, ROLE, "Licht");
    created.await.unwrap().unwrap();
    grew("Rolle").await;
    allow_in_role(&store, ROLE, &[Permission::ReadProjects]).await;
    grew("Recht der Rolle").await;
    give(&store, Some(ROLE)).await;
    grew("Rolle einer Person").await;
    change(&store, Permission::ReadChat, Some(true)).await;
    grew("Ausnahme").await;

    let second = Store::open(directory.path().join("two.db")).await.unwrap();
    // Änderungen kommen dort einzeln an und nicht mit dieser Kopie.
    write_project(&second, KIM, GALA, false).await;
    let copy = store.server_copy().await.unwrap();
    for _ in 0..2 {
        second.replace_with_copy(&copy.tables).await.unwrap();
    }
    for account in [KIM, ALEX, ROBIN] {
        let expected = store.project_accesses(account).await.unwrap();
        assert_eq!(second.project_accesses(account).await.unwrap(), expected);
    }
    let changes = log(&store, GALA).await;
    assert_eq!(changes.len(), 5);
    assert_eq!(log(&second, GALA).await, changes);
    let robin = second.project_accesses(ROBIN).await.unwrap().get(GALA);
    let expected = ProjectAccess {
        granted: set(&[Permission::ReadProjects, Permission::ReadChat]),
        ..ProjectAccess::GENERAL
    };
    assert_eq!(robin, expected);
}

/// Mit den Rechten aus einem Projekt kommt niemand an Dateien aus einem anderen.
#[tokio::test]
async fn file_shares_follow_the_rights_in_the_project() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    const FILE: Id = Id::from_u128(0xf00);
    for project in [GALA, FAIR] {
        let file = Id::from_u128(FILE.as_u128() + project.as_u128());
        add_folder(&store, KIM, FileNode::object(project, file), false).await;
    }
    make_owner(&store, ALEX, GALA).await;
    let in_gala = Id::from_u128(FILE.as_u128() + GALA.as_u128());
    let allowed = store.change_share(alex(), GALA, in_gala, ROBIN, true);
    assert_eq!(allowed.await.unwrap(), Ok(()));
    let in_fair = Id::from_u128(FILE.as_u128() + FAIR.as_u128());
    let denied = store.change_share(alex(), FAIR, in_fair, ROBIN, true);
    assert!(denied.await.unwrap().is_err());
}

/// Das ganze Protokoll des Projekts, das Neueste zuerst.
async fn log(store: &Store, project: Id) -> Vec<AccessChange> {
    let changes = store.project_access_changes(kim(), project, None, u32::MAX);
    changes.await.unwrap().unwrap()
}

/// Führt eine Änderung aus und liefert, was dadurch ins Protokoll gekommen ist.
async fn logged(
    store: &Store,
    changed: impl Future<Output = Result<Result<(), ProjectAccessError>, StoreError>>,
) -> Vec<AccessChange> {
    let before = log(store, GALA).await.len();
    let _ = changed.await.unwrap();
    let mut changes = log(store, GALA).await;
    changes.truncate(changes.len() - before);
    changes
}

fn role(text: &str, permissions: &[Permission]) -> Option<LoggedRole> {
    Some(LoggedRole {
        name: name(text),
        permissions: set(permissions),
    })
}

fn member(role: Option<&str>, granted: &[Permission], revoked: &[Permission]) -> LoggedMember {
    LoggedMember {
        is_owner: false,
        entry: Some(LoggedEntry {
            role: role.map(name),
            granted: set(granted),
            revoked: set(revoked),
        }),
    }
}

#[tokio::test]
async fn every_change_is_logged_once_with_before_and_after() {
    let directory = TempDir::new().unwrap();
    let store = &with_projects(&directory).await;
    make_owner(store, ALEX, GALA).await;
    let (read, chat) = (Permission::ReadProjects, Permission::ReadChat);
    let at = WallTime::from_unix_millis;
    let (light, sound) = (name("Licht"), name("Ton"));
    let one = |changes: Vec<AccessChange>, time: u64| {
        let [change] = <[_; 1]>::try_from(changes).unwrap();
        assert_eq!((change.at, change.author.id), (at(time), ALEX));
        change.what
    };
    let of_role = |before, after| ChangedAccess::Role { before, after };

    let created = store.create_project_role(alex(), GALA, ROLE, &light, at(10));
    let expected = of_role(None, role("Licht", &[]));
    assert_eq!(one(logged(store, created).await, 10), expected);
    let allowed = store.change_role_permission(alex(), GALA, ROLE, read, true, at(11));
    let expected = of_role(role("Licht", &[]), role("Licht", &[read]));
    assert_eq!(one(logged(store, allowed).await, 11), expected);

    let robins = |what: ChangedAccess| {
        let ChangedAccess::Member {
            person,
            before,
            after,
            replaced_general: false,
        } = what
        else {
            panic!("{what:?}");
        };
        assert_eq!((person.id, person.name.as_str()), (ROBIN, "Robin"));
        (before, after)
    };
    let nothing = LoggedMember::default();
    let given = store.change_member_role(alex(), GALA, ROBIN, Some(ROLE), at(12));
    let with_role = member(Some("Licht"), &[], &[]);
    let what = robins(one(logged(store, given).await, 12));
    assert_eq!(what, (nothing.clone(), with_role.clone()));
    // Ein festes Recht ist etwas anderes als eins aus der Rolle, auch wenn die Person
    // damit gerade nicht mehr darf.
    let fixed = store.change_member_permission(alex(), GALA, ROBIN, read, Some(true), at(13));
    let with_fixed = member(Some("Licht"), &[read], &[]);
    let what = robins(one(logged(store, fixed).await, 13));
    assert_eq!(what, (with_role, with_fixed.clone()));
    let revoked = store.change_member_permission(alex(), GALA, ROBIN, read, Some(false), at(14));
    let without = member(Some("Licht"), &[], &[read]);
    let what = robins(one(logged(store, revoked).await, 14));
    assert_eq!(what, (with_fixed, without.clone()));

    let renamed = store.rename_project_role(alex(), GALA, ROLE, &sound, at(15));
    let expected = of_role(role("Licht", &[read]), role("Ton", &[read]));
    assert_eq!(one(logged(store, renamed).await, 15), expected);
    let removed = store.remove_project_member(alex(), GALA, ROBIN, at(16));
    let what = robins(one(logged(store, removed).await, 16));
    assert_eq!(what, (member(Some("Ton"), &[], &[read]), nothing));
    let deleted = store.delete_project_role(alex(), GALA, ROLE, at(17));
    let expected = of_role(role("Ton", &[read]), None);
    assert_eq!(one(logged(store, deleted).await, 17), expected);

    // Die alten Einträge nennen weiter den Namen von damals.
    let ChangedAccess::Member { after, .. } = &log(store, GALA).await[3].what else {
        panic!("Eintrag 14 betrifft Robin");
    };
    assert_eq!(*after, without);
    assert_eq!(log(store, FAIR).await, []);

    let single = store.change_member_permission(alex(), GALA, ALEX, chat, Some(true), at(18));
    let ChangedAccess::Member { before, after, .. } = one(logged(store, single).await, 18) else {
        panic!("es geht um Alex");
    };
    assert!(before.is_owner && after.is_owner && before.entry.is_none());
}

#[tokio::test]
async fn refused_and_useless_changes_are_not_logged() {
    let directory = TempDir::new().unwrap();
    let store = &with_projects(&directory).await;
    make_owner(store, ALEX, GALA).await;
    let created = create_role(store, alex(), GALA, ROLE, "Licht").await;
    assert_eq!(created.unwrap(), Ok(()));
    let (read, wiki) = (Permission::ReadProjects, Permission::EditWiki);
    allow_in_role(store, ROLE, &[read]).await;
    give(store, Some(ROLE)).await;
    let before = log(store, GALA).await;
    let light = name("Licht");
    let robin = person_with(ROBIN, general());

    for changed in [
        // Bewirkt nichts.
        store
            .change_project_owner(kim(), GALA, ALEX, true, NOW)
            .await,
        store
            .change_project_owner(kim(), GALA, ROBIN, false, NOW)
            .await,
        store
            .rename_project_role(alex(), GALA, ROLE, &light, NOW)
            .await,
        store
            .change_role_permission(alex(), GALA, ROLE, read, true, NOW)
            .await,
        store
            .change_member_role(alex(), GALA, ROBIN, Some(ROLE), NOW)
            .await,
        store
            .change_member_permission(alex(), GALA, ROBIN, read, None, NOW)
            .await,
        store.remove_project_member(alex(), GALA, KIM, NOW).await,
    ] {
        assert_eq!(changed.unwrap(), Ok(()));
    }
    for changed in [
        // Lehnt der Server ab.
        store
            .change_project_owner(alex(), GALA, ROBIN, true, NOW)
            .await,
        store
            .create_project_role(alex(), GALA, OTHER_ROLE, &light, NOW)
            .await,
        store.delete_project_role(alex(), GALA, ROLE, NOW).await,
        store
            .change_role_permission(alex(), GALA, ROLE, wiki, true, NOW)
            .await,
        store
            .change_member_permission(alex(), GALA, ROBIN, wiki, Some(true), NOW)
            .await,
        store
            .change_member_role(alex(), GALA, ROBIN, Some(OTHER_ROLE), NOW)
            .await,
        store.remove_project_member(robin, GALA, ROBIN, NOW).await,
    ] {
        assert!(changed.unwrap().is_err());
    }
    assert_eq!(log(store, GALA).await, before);
}

#[tokio::test]
async fn log_is_only_for_owners_and_admins_and_comes_in_pages() {
    let directory = TempDir::new().unwrap();
    let store = &with_projects(&directory).await;
    make_owner(store, ALEX, GALA).await;
    make_owner(store, ROBIN, FAIR).await;
    let created = create_role(store, alex(), GALA, ROLE, "Licht").await;
    assert_eq!(created.unwrap(), Ok(()));
    allow_in_role(store, ROLE, &[Permission::ReadProjects]).await;

    let everything = person_with(ROBIN, Permission::ALL.into_iter().collect());
    for (person, project, expected) in [
        (alex(), FAIR, Denied::NotOwner.into()),
        (everything, GALA, Denied::NotOwner.into()),
        (kim(), ROLE, ProjectAccessError::UnknownProject),
    ] {
        let changes = store.project_access_changes(person, project, None, 10);
        assert_eq!(changes.await.unwrap(), Err(expected));
    }

    let all = log(store, GALA).await;
    assert_eq!(all.len(), 3);
    assert!(all.is_sorted_by(|newer, older| newer.number > older.number));
    let page = async |before, limit| {
        let changes = store.project_access_changes(alex(), GALA, before, limit);
        changes.await.unwrap().unwrap()
    };
    assert_eq!(page(None, 2).await, all[..2]);
    assert_eq!(page(Some(all[1].number), 2).await, all[2..]);
    assert_eq!(page(Some(all[2].number), 2).await, []);
}

/// Auch hier erfährt ein Owner, warum jemand Zugriff hat oder nicht mehr hat.
#[tokio::test]
async fn new_projects_and_deleted_accounts_are_logged_too() {
    let directory = TempDir::new().unwrap();
    let store = &with_projects(&directory).await;
    let new = Id::from_u128(0xd1);
    write_project(store, ALEX, new, true).await;
    let changes = log(store, new).await;
    let [created] = &changes[..] else {
        panic!("{changes:?}");
    };
    assert_eq!(created.author.id, ALEX);
    assert!(matches!(
        &created.what,
        ChangedAccess::Member { person, before, after, .. }
            if person.id == ALEX && !before.is_owner && after.is_owner
    ));

    make_owner(store, ALEX, GALA).await;
    change(store, Permission::ReadChat, Some(true)).await;
    make_owner(store, ROBIN, GALA).await;
    let before = log(store, GALA).await.len();
    let later = WallTime::from_unix_millis(20);
    assert!(store.delete_account(KIM, ROBIN, later).await.unwrap());
    let changes = log(store, GALA).await;
    // Owner und Eintrag enden zusammen.
    assert_eq!(changes.len(), before + 1);
    assert_eq!((changes[0].at, changes[0].author.id), (later, KIM));
    let ChangedAccess::Member {
        person,
        before,
        after,
        ..
    } = &changes[0].what
    else {
        panic!("{changes:?}");
    };
    assert_eq!(person.name.as_str(), "Robin");
    assert!(person.is_deleted && before.is_owner && before.entry.is_some());
    assert_eq!(*after, LoggedMember::default());
    assert_eq!(log(store, FAIR).await, []);
}
