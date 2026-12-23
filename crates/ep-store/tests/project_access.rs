//! Prüft Owner, Rollen und Einträge in Projekten mit einer echten Datenbank.

use ep_core::{
    Accepted, Account, AccountName, Action, ChangeContent, Denied, Entry, Field, FileName,
    FileNode, Id, InitialSetup, Known, ObjectRef, Permission, PermissionSet, Person, Place,
    Project, ProjectAccess, RoleName, Signature, Term, Timestamp, Value, WallTime,
};
use ep_store::{LocalLogin, ProjectAccessError, Store, StoreError};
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
    let changed = store.change_project_owner(kim(), project, account, true);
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
        .create_project_role(person, project, role, &name)
        .await
}

async fn allow_in_role(store: &Store, role: Id, permissions: &[Permission]) {
    for permission in permissions {
        let changed = store.change_role_permission(alex(), GALA, role, *permission, true);
        assert_eq!(changed.await.unwrap(), Ok(()));
    }
}

async fn change(store: &Store, permission: Permission, enabled: Option<bool>) {
    let changed = store.change_member_permission(alex(), GALA, ROBIN, permission, enabled);
    assert_eq!(changed.await.unwrap(), Ok(()));
}

async fn give(store: &Store, role: Option<Id>) {
    let changed = store.change_member_role(alex(), GALA, ROBIN, role);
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
                .create_project_role(person, project, role, &name("Ton"))
                .await,
            store
                .rename_project_role(person, project, role, &name("Licht"))
                .await,
            store
                .change_role_permission(person, project, role, read, true)
                .await,
            store
                .change_member_role(person, project, ROBIN, Some(role))
                .await,
            store
                .change_member_permission(person, project, ROBIN, read, Some(false))
                .await,
            store.remove_project_member(person, project, ROBIN).await,
            store.delete_project_role(person, project, role).await,
        ];
        for changed in changes {
            assert_eq!(changed.unwrap(), expected);
        }
        let expected = match expected {
            Ok(()) if person != kim() => Err(Denied::NotAdmin.into()),
            expected => expected,
        };
        for enabled in [true, false] {
            let changed = store.change_project_owner(person, project, ROBIN, enabled);
            assert_eq!(changed.await.unwrap(), expected);
        }
    }
    // Gesperrt wird nach dem Entziehen sofort.
    let ended = store.change_project_owner(kim(), GALA, ALEX, false);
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
            let changed = store.change_role_permission(person, GALA, ROLE, permission, true);
            assert_eq!(changed.await.unwrap(), expected);
            let changed =
                store.change_member_permission(person, GALA, ROBIN, permission, Some(true));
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
    // Ohne Rolle bleibt genau das übrig, was die Person gerade darf.
    give(&store, None).await;
    assert_eq!(robin().await, set(&[read, edit]));
    let changed = store.change_role_permission(alex(), GALA, OTHER_ROLE, read, false);
    assert_eq!(changed.await.unwrap(), Ok(()));
    assert_eq!(robin().await, set(&[read, edit]));
    // Im anderen Projekt hat sich nie etwas geändert.
    let elsewhere = rights(&store, ROBIN, FAIR, PermissionSet::EMPTY).await;
    assert_eq!(elsewhere, PermissionSet::EMPTY);

    let removed = store.remove_project_member(alex(), GALA, ROBIN);
    assert_eq!(removed.await.unwrap(), Ok(()));
    assert_eq!(robin().await, PermissionSet::EMPTY);
}

/// Entzieht man jemandem das erste Recht, bleiben alle anderen.
#[tokio::test]
async fn first_change_starts_from_the_general_rights() {
    let directory = TempDir::new().unwrap();
    let store = with_projects(&directory).await;
    let (read, edit) = (Permission::ReadProjects, Permission::EditProjects);
    let changed = store.change_member_permission(kim(), GALA, ALEX, edit, Some(false));
    assert_eq!(changed.await.unwrap(), Ok(()));
    assert_eq!(rights(&store, ALEX, GALA, general()).await, set(&[read]));
    let unchanged = rights(&store, ALEX, FAIR, general()).await;
    assert_eq!(unchanged, set(&[read, edit]));
    // Rechte für den ganzen Server bleiben auch in diesem Projekt.
    let person = store.person_within(alex(), GALA).await.unwrap();
    let permissions = person.account().permissions();
    assert!(permissions.contains(Permission::EditWiki));

    // Als Owner darf Alex alles. Danach zählt der Eintrag wieder.
    make_owner(&store, ALEX, GALA).await;
    let all = PermissionSet::ALL_IN_PROJECT;
    assert_eq!(rights(&store, ALEX, GALA, general()).await, all);
    let ended = store.change_project_owner(kim(), GALA, ALEX, false);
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
    let renamed = store.rename_project_role(alex(), GALA, ROLE, &new_name);
    assert_eq!(renamed.await.unwrap(), Ok(()));

    let unknown = Err(ProjectAccessError::UnknownRole);
    let read = Permission::ReadProjects;
    let attempts = [
        store
            .rename_project_role(alex(), GALA, OTHER_ROLE, &name("Ton"))
            .await,
        store
            .change_role_permission(alex(), GALA, OTHER_ROLE, read, true)
            .await,
        store
            .change_member_role(alex(), GALA, ROBIN, Some(OTHER_ROLE))
            .await,
        store.delete_project_role(alex(), GALA, OTHER_ROLE).await,
    ];
    for attempt in attempts {
        assert_eq!(attempt.unwrap(), unknown);
    }
    let nobody = store.change_member_role(alex(), GALA, ROLE, Some(ROLE));
    let expected = Err(ProjectAccessError::UnknownAccount);
    assert_eq!(nobody.await.unwrap(), expected);

    give(&store, Some(ROLE)).await;
    let deleted = store.delete_project_role(alex(), GALA, ROLE);
    let expected = Err(ProjectAccessError::RoleInUse(1));
    assert_eq!(deleted.await.unwrap(), expected);
    give(&store, None).await;
    let deleted = store.delete_project_role(alex(), GALA, ROLE);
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
    assert!(store.delete_account(ROBIN).await.unwrap());
    let overview = store.project_access(kim(), GALA).await.unwrap().unwrap();
    assert_eq!(overview.members.keys().collect::<Vec<_>>(), [&ALEX]);
    // Eine späte Änderung macht das gelöschte Konto nicht wieder zum Owner.
    let new = Id::from_u128(0xd1);
    write_project(&store, ROBIN, new, true).await;
    let overview = store.project_access(kim(), new).await.unwrap().unwrap();
    assert!(overview.members.is_empty());
    let changed = store.change_project_owner(kim(), GALA, ROBIN, true);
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
    let copy = store.server_copy().await.unwrap();
    for _ in 0..2 {
        second.replace_with_copy(&copy.tables).await.unwrap();
    }
    for account in [KIM, ALEX, ROBIN] {
        let expected = store.project_accesses(account).await.unwrap();
        assert_eq!(second.project_accesses(account).await.unwrap(), expected);
    }
    let robin = second.project_accesses(ROBIN).await.unwrap().get(GALA);
    let expected = ProjectAccess {
        is_owner: false,
        entry: Some(set(&[Permission::ReadProjects, Permission::ReadChat])),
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
