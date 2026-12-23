//! Owner, Rollen und Einträge für Personen in einem Projekt, auf dem Hauptserver.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

use ep_core::{
    Denied, Exceptions, Id, Permission, PermissionSet, Person, Project, ProjectAccess,
    ProjectAccesses, ProjectEntry, RoleName, WallTime,
};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::{read_account, read_id},
    encoding::{id_blob, permission_code},
    project_access_log::{State, Subject, log_change},
    user_management::read_permission,
};

/// Warum sich am Zugriff auf ein Projekt nichts ändert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectAccessError {
    Denied(Denied),
    UnknownProject,
    UnknownAccount,
    /// Die Rolle gibt es in diesem Projekt nicht oder nicht mehr.
    UnknownRole,
    RoleNameTaken,
    /// So viele Personen haben die Rolle noch.
    RoleInUse(u32),
}

impl fmt::Display for ProjectAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied(denied) => denied.fmt(f),
            Self::UnknownProject => f.write_str("Dieses Projekt gibt es nicht"),
            Self::UnknownAccount => f.write_str("Dieses Konto gibt es nicht"),
            Self::UnknownRole => f.write_str("Diese Rolle gibt es nicht mehr"),
            Self::RoleNameTaken => {
                f.write_str("Eine Rolle mit diesem Namen gibt es in diesem Projekt schon")
            }
            Self::RoleInUse(1) => f.write_str("Eine Person hat diese Rolle noch"),
            Self::RoleInUse(count) => write!(f, "{count} Personen haben diese Rolle noch"),
        }
    }
}

impl Error for ProjectAccessError {}

impl From<Denied> for ProjectAccessError {
    fn from(denied: Denied) -> Self {
        Self::Denied(denied)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRole {
    pub id: Id,
    pub name: RoleName,
    pub permissions: PermissionSet,
}

/// Was für eine Person in einem Projekt gespeichert ist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectMember {
    pub is_owner: bool,
    pub entry: Option<ProjectEntry>,
    /// Was daraus folgt.
    pub access: ProjectAccess,
}

/// Alles über den Zugriff auf ein Projekt, gelesen in einem Zug.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectAccessOverview {
    /// Nach Namen sortiert.
    pub roles: Vec<ProjectRole>,
    /// Nur Personen, für die etwas anderes gilt als ihre allgemeinen Rechte.
    pub members: BTreeMap<Id, ProjectMember>,
}

type Outcome = Result<Result<(), ProjectAccessError>, StoreError>;

impl Store {
    /// Alle Projekte, in denen für das Konto etwas anderes gilt als sonst.
    pub async fn project_accesses(&self, account: Id) -> Result<ProjectAccesses, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let mut all = load_accesses(&mut transaction, Some(account)).await?;
        Ok(all.remove(&account).unwrap_or_default())
    }

    /// Die Person mit den Rechten, die sie in dem Projekt hat.
    pub async fn person_within(&self, person: Person, project: Id) -> Result<Person, StoreError> {
        let mut connection = self.pool.acquire().await?;
        let access = access_to(&mut connection, project, person.account().id()).await?;
        Ok(person.within(access))
    }

    /// Rollen, Owner und Einträge eines Projekts. Das sehen nur, wer sie auch
    /// verwalten darf.
    pub async fn project_access(
        &self,
        person: Person,
        project: Id,
    ) -> Result<Result<ProjectAccessOverview, ProjectAccessError>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let allowed = check_manager(&mut transaction, person, project).await?;
        if let Err(error) = allowed {
            return Ok(Err(error));
        }
        load_overview(&mut transaction, project).await.map(Ok)
    }

    pub async fn create_project_role(
        &self,
        person: Person,
        project: Id,
        id: Id,
        name: &RoleName,
        now: WallTime,
    ) -> Outcome {
        let subject = Subject::Role(id);
        self.change_access(person, project, subject, now, async |connection| {
            if is_name_taken(connection, project, id, name).await? {
                return Ok(Err(ProjectAccessError::RoleNameTaken));
            }
            sqlx::query(
                "INSERT INTO project_roles (id, project, name, name_key) VALUES (?, ?, ?, ?)",
            )
            .bind(id_blob(id))
            .bind(id_blob(project))
            .bind(name.as_str())
            .bind(name.key())
            .execute(connection)
            .await?;
            Ok(Ok(()))
        })
        .await
    }

    pub async fn rename_project_role(
        &self,
        person: Person,
        project: Id,
        role: Id,
        name: &RoleName,
        now: WallTime,
    ) -> Outcome {
        let subject = Subject::Role(role);
        self.change_access(person, project, subject, now, async |connection| {
            if is_name_taken(connection, project, role, name).await? {
                return Ok(Err(ProjectAccessError::RoleNameTaken));
            }
            let sql =
                "UPDATE project_roles SET name = ?, name_key = ? WHERE id = ? AND project = ?";
            let updated = sqlx::query(sql)
                .bind(name.as_str())
                .bind(name.key())
                .bind(id_blob(role))
                .bind(id_blob(project))
                .execute(connection)
                .await?;
            Ok(match updated.rows_affected() {
                0 => Err(ProjectAccessError::UnknownRole),
                _ => Ok(()),
            })
        })
        .await
    }

    /// Löscht eine Rolle, die niemand mehr hat. Sonst verlöre oder behielte jemand
    /// Rechte, ohne dass es auffällt.
    pub async fn delete_project_role(
        &self,
        person: Person,
        project: Id,
        role: Id,
        now: WallTime,
    ) -> Outcome {
        let subject = Subject::Role(role);
        self.change_access(person, project, subject, now, async |connection| {
            let used: u32 =
                sqlx::query_scalar("SELECT count(*) FROM project_members WHERE role = ?")
                    .bind(id_blob(role))
                    .fetch_one(&mut *connection)
                    .await?;
            if used > 0 {
                return Ok(Err(ProjectAccessError::RoleInUse(used)));
            }
            let deleted = sqlx::query("DELETE FROM project_roles WHERE id = ? AND project = ?")
                .bind(id_blob(role))
                .bind(id_blob(project))
                .execute(connection)
                .await?;
            Ok(match deleted.rows_affected() {
                0 => Err(ProjectAccessError::UnknownRole),
                _ => Ok(()),
            })
        })
        .await
    }

    /// Schaltet ein Recht in einer Rolle. Es gilt sofort für alle, die sie haben.
    pub async fn change_role_permission(
        &self,
        person: Person,
        project: Id,
        role: Id,
        permission: Permission,
        enabled: bool,
        now: WallTime,
    ) -> Outcome {
        let subject = Subject::Role(role);
        self.change_access(person, project, subject, now, async |connection| {
            if !permission.is_for_projects() {
                return Ok(Err(Denied::NotInProject(permission).into()));
            }
            if !has_role(connection, project, role).await? {
                return Ok(Err(ProjectAccessError::UnknownRole));
            }
            let sql = if enabled {
                "INSERT OR IGNORE INTO project_role_permissions (role, permission) VALUES (?, ?)"
            } else {
                "DELETE FROM project_role_permissions WHERE role = ? AND permission = ?"
            };
            sqlx::query(sql)
                .bind(id_blob(role))
                .bind(permission_code(permission))
                .execute(connection)
                .await?;
            Ok(Ok(()))
        })
        .await
    }

    /// Gibt einer Person eine Rolle oder nur noch einzelne Rechte, siehe
    /// [`ProjectEntry::with_role`]. Hat sie noch keinen Eintrag, entsteht einer.
    pub async fn change_member_role(
        &self,
        person: Person,
        project: Id,
        account: Id,
        role: Option<Id>,
        now: WallTime,
    ) -> Outcome {
        self.change_entry(
            person,
            project,
            account,
            now,
            async |connection, before, current| {
                if let Some(role) = role
                    && !has_role(connection, project, role).await?
                {
                    return Ok(Err(ProjectAccessError::UnknownRole));
                }
                Ok(Ok(before.with_role(role, current)))
            },
        )
        .await
    }

    /// Schaltet ein Recht für eine Person, siehe [`ProjectEntry::with_permission`]. Hat
    /// sie noch keinen Eintrag, entsteht einer aus ihren allgemeinen Rechten.
    pub async fn change_member_permission(
        &self,
        person: Person,
        project: Id,
        account: Id,
        permission: Permission,
        enabled: Option<bool>,
        now: WallTime,
    ) -> Outcome {
        self.change_entry(person, project, account, now, async |_, before, _| {
            if !permission.is_for_projects() {
                return Ok(Err(Denied::NotInProject(permission).into()));
            }
            Ok(Ok(before.with_permission(permission, enabled)))
        })
        .await
    }

    /// Löscht den Eintrag einer Person. Danach gelten wieder ihre allgemeinen Rechte.
    pub async fn remove_project_member(
        &self,
        person: Person,
        project: Id,
        account: Id,
        now: WallTime,
    ) -> Outcome {
        let subject = Subject::Member(account);
        self.change_access(person, project, subject, now, async |connection| {
            sqlx::query("DELETE FROM project_members WHERE project = ? AND account = ?")
                .bind(id_blob(project))
                .bind(id_blob(account))
                .execute(connection)
                .await?;
            Ok(Ok(()))
        })
        .await
    }

    /// Macht jemanden zum Owner oder nimmt ihm das. Ein Eintrag bleibt dabei bestehen
    /// und zählt wieder, sobald die Person nicht mehr Owner ist.
    pub async fn change_project_owner(
        &self,
        person: Person,
        project: Id,
        account: Id,
        enabled: bool,
        now: WallTime,
    ) -> Outcome {
        let subject = Subject::Member(account);
        self.change_access(person, project, subject, now, async |connection| {
            if let Err(denied) = person.check_changing_owners() {
                return Ok(Err(denied.into()));
            }
            if !has_account(connection, account).await? {
                return Ok(Err(ProjectAccessError::UnknownAccount));
            }
            if enabled {
                add_owner(connection, project, account).await?;
            } else {
                sqlx::query("DELETE FROM project_owners WHERE project = ? AND account = ?")
                    .bind(id_blob(project))
                    .bind(id_blob(account))
                    .execute(connection)
                    .await?;
            }
            Ok(Ok(()))
        })
        .await
    }

    /// Ändert den Eintrag einer Person. `change` bekommt den Eintrag von vorher und
    /// was die Person damit darf.
    async fn change_entry(
        &self,
        person: Person,
        project: Id,
        account: Id,
        now: WallTime,
        change: impl AsyncFnOnce(
            &mut SqliteConnection,
            ProjectEntry,
            PermissionSet,
        )
            -> Result<Result<ProjectEntry, ProjectAccessError>, StoreError>,
    ) -> Outcome {
        let subject = Subject::Member(account);
        self.change_access(person, project, subject, now, async |connection| {
            if !has_account(connection, account).await? {
                return Ok(Err(ProjectAccessError::UnknownAccount));
            }
            let overview = load_overview(connection, project).await?;
            let member = overview.members.get(&account).copied().unwrap_or_default();
            let (before, current) = match (member.entry, member.access.entry) {
                (Some(entry), Some(current)) => (entry, current),
                _ => {
                    let general = read_account(connection, account).await?.permissions();
                    (ProjectEntry::without_role(general), general)
                }
            };
            Ok(match change(connection, before, current).await? {
                Ok(after) => {
                    save_entry(connection, project, account, after).await?;
                    Ok(())
                }
                Err(error) => Err(error),
            })
        })
        .await
    }

    /// Prüft, ob die Person den Zugriff verwalten darf, speichert dann `change` und
    /// schreibt ins Protokoll, was sich an `subject` geändert hat.
    async fn change_access(
        &self,
        person: Person,
        project: Id,
        subject: Subject,
        now: WallTime,
        change: impl AsyncFnOnce(
            &mut SqliteConnection,
        ) -> Result<Result<(), ProjectAccessError>, StoreError>,
    ) -> Outcome {
        // Sperrt vor dem Lesen. Sonst könnte jemand noch etwas ändern, während ein
        // Admin ihm das Projekt wegnimmt.
        let mut transaction = self.write().await?;
        let allowed = check_manager(&mut transaction, person, project).await?;
        if let Err(error) = allowed {
            return Ok(Err(error));
        }
        let before = State::load(&mut transaction, project, subject).await?;
        let result = change(&mut transaction).await?;
        if result.is_ok() {
            let author = person.account().id();
            log_change(&mut transaction, author, project, subject, &before, now).await?;
            transaction.commit().await?;
        }
        Ok(result)
    }

    /// Liest alles einmal, für die Prüfung einer Datenbank aus einem Backup.
    pub(crate) async fn check_project_access(&self) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await?;
        load_accesses(&mut transaction, None).await?;
        let projects = sqlx::query("SELECT DISTINCT project FROM project_roles")
            .fetch_all(&mut *transaction)
            .await?;
        for row in &projects {
            load_overview(&mut transaction, read_id(row, "project")?).await?;
        }
        Ok(())
    }
}

pub(crate) async fn check_manager(
    connection: &mut SqliteConnection,
    person: Person,
    project: Id,
) -> Result<Result<(), ProjectAccessError>, StoreError> {
    let access = access_to(connection, project, person.account().id()).await?;
    if let Err(denied) = person.check_managing_project(access) {
        return Ok(Err(denied.into()));
    }
    let object = Project::object(project);
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM changes WHERE project = ? AND object = ? AND confirmed = 1)",
    )
    .bind(id_blob(object.project))
    .bind(id_blob(object.object))
    .fetch_one(connection)
    .await?;
    Ok(if exists {
        Ok(())
    } else {
        Err(ProjectAccessError::UnknownProject)
    })
}

async fn has_account(connection: &mut SqliteConnection, account: Id) -> Result<bool, StoreError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ? AND deleted = 0)")
            .bind(id_blob(account))
            .fetch_one(connection)
            .await?,
    )
}

async fn is_name_taken(
    connection: &mut SqliteConnection,
    project: Id,
    role: Id,
    name: &RoleName,
) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM project_roles WHERE project = ? AND name_key = ? AND id <> ?)",
    )
    .bind(id_blob(project))
    .bind(name.key())
    .bind(id_blob(role))
    .fetch_one(connection)
    .await?)
}

async fn has_role(
    connection: &mut SqliteConnection,
    project: Id,
    role: Id,
) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project_roles WHERE id = ? AND project = ?)",
    )
    .bind(id_blob(role))
    .bind(id_blob(project))
    .fetch_one(connection)
    .await?)
}

async fn save_entry(
    connection: &mut SqliteConnection,
    project: Id,
    account: Id,
    entry: ProjectEntry,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO project_members (project, account, role) VALUES (?, ?, ?)
         ON CONFLICT DO UPDATE SET role = excluded.role",
    )
    .bind(id_blob(project))
    .bind(id_blob(account))
    .bind(entry.role.map(id_blob))
    .execute(&mut *connection)
    .await?;
    sqlx::query("DELETE FROM project_member_permissions WHERE project = ? AND account = ?")
        .bind(id_blob(project))
        .bind(id_blob(account))
        .execute(&mut *connection)
        .await?;
    let granted = entry.exceptions.granted().iter().map(|one| (one, true));
    let revoked = entry.exceptions.revoked().iter().map(|one| (one, false));
    for (permission, enabled) in granted.chain(revoked) {
        sqlx::query(
            "INSERT INTO project_member_permissions (project, account, permission, enabled)
             VALUES (?, ?, ?, ?)",
        )
        .bind(id_blob(project))
        .bind(id_blob(account))
        .bind(permission_code(permission))
        .bind(enabled)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// Wer ein Projekt anlegt, wird mit einem Eintrag im Protokoll sein Owner.
pub(crate) async fn add_creator(
    connection: &mut SqliteConnection,
    project: Id,
    account: Id,
    now: WallTime,
) -> Result<(), StoreError> {
    let subject = Subject::Member(account);
    let before = State::load(connection, project, subject).await?;
    add_owner(connection, project, account).await?;
    log_change(connection, account, project, subject, &before, now).await
}

/// Nimmt einem Konto, das gelöscht wird, in allen Projekten den Zugriff.
pub(crate) async fn remove_everywhere(
    connection: &mut SqliteConnection,
    author: Id,
    account: Id,
    now: WallTime,
) -> Result<(), StoreError> {
    let subject = Subject::Member(account);
    let projects = sqlx::query(
        "SELECT project FROM project_owners WHERE account = ?1
         UNION SELECT project FROM project_members WHERE account = ?1",
    )
    .bind(id_blob(account))
    .fetch_all(&mut *connection)
    .await?;
    for row in &projects {
        let project = read_id(row, "project")?;
        let before = State::load(connection, project, subject).await?;
        for delete in [
            "DELETE FROM project_owners WHERE project = ? AND account = ?",
            // Die einzelnen Rechte dazu löscht die Datenbank mit.
            "DELETE FROM project_members WHERE project = ? AND account = ?",
        ] {
            sqlx::query(delete)
                .bind(id_blob(project))
                .bind(id_blob(account))
                .execute(&mut *connection)
                .await?;
        }
        log_change(connection, author, project, subject, &before, now).await?;
    }
    Ok(())
}

/// Ein gelöschtes Konto wird nie Owner. Nach dem Einspielen eines Backups kann es auch
/// ganz fehlen.
async fn add_owner(
    connection: &mut SqliteConnection,
    project: Id,
    account: Id,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT OR IGNORE INTO project_owners (project, account)
         SELECT ?, id FROM accounts WHERE id = ? AND deleted = 0",
    )
    .bind(id_blob(project))
    .bind(id_blob(account))
    .execute(connection)
    .await?;
    Ok(())
}

pub(crate) async fn load_overview(
    connection: &mut SqliteConnection,
    project: Id,
) -> Result<ProjectAccessOverview, StoreError> {
    let rows = Rows::load(connection, Some(project), None).await?;
    let mut roles = Vec::new();
    for row in sqlx::query("SELECT id, name FROM project_roles WHERE project = ?")
        .bind(id_blob(project))
        .fetch_all(connection)
        .await?
    {
        let id = read_id(&row, "id")?;
        let name = read_role_name(row.try_get("name")?)?;
        roles.push(ProjectRole {
            id,
            name,
            permissions: rows.role(id),
        });
    }
    roles.sort_by_cached_key(|role| (role.name.key(), role.id));
    let members = rows.members()?.into_iter();
    Ok(ProjectAccessOverview {
        roles,
        members: members
            .map(|((_, account), member)| (account, member))
            .collect(),
    })
}

pub(crate) fn read_role_name(name: &str) -> Result<RoleName, StoreError> {
    RoleName::new(name).map_err(|_| StoreError::DamagedAccount { column: "name" })
}

/// Was für ein Konto in einem Projekt gilt.
pub(crate) async fn access_to(
    connection: &mut SqliteConnection,
    project: Id,
    account: Id,
) -> Result<ProjectAccess, StoreError> {
    let rows = Rows::load(connection, Some(project), Some(account)).await?;
    let member = rows.members()?.remove(&(project, account));
    Ok(member.unwrap_or_default().access)
}

/// Nach Konten sortiert. Ohne `account` sind es alle.
pub(crate) async fn load_accesses(
    connection: &mut SqliteConnection,
    account: Option<Id>,
) -> Result<BTreeMap<Id, ProjectAccesses>, StoreError> {
    let rows = Rows::load(connection, None, account).await?;
    let mut sorted: BTreeMap<Id, Vec<(Id, ProjectAccess)>> = BTreeMap::new();
    for ((project, account), member) in rows.members()? {
        let accesses = sorted.entry(account).or_default();
        accesses.push((project, member.access));
    }
    Ok(sorted
        .into_iter()
        .map(|(account, accesses)| (account, accesses.into_iter().collect()))
        .collect())
}

/// Alles Nötige aus der Datenbank, noch nicht zusammengesetzt.
struct Rows {
    owners: Vec<SqliteRow>,
    members: Vec<SqliteRow>,
    exceptions: Vec<SqliteRow>,
    roles: BTreeMap<Id, PermissionSet>,
}

impl Rows {
    /// Ohne `project` oder `account` sind es alle.
    async fn load(
        connection: &mut SqliteConnection,
        project: Option<Id>,
        account: Option<Id>,
    ) -> Result<Self, StoreError> {
        let mut select = async |sql: &'static str| {
            sqlx::query(sql)
                .bind(project.map(id_blob))
                .bind(account.map(id_blob))
                .fetch_all(&mut *connection)
                .await
        };
        // Je nachdem, was gesucht ist, hilft ein anderer Index.
        let (owners, members, exceptions) = match (project, account) {
            (Some(_), Some(_)) => (
                "SELECT * FROM project_owners WHERE project = ?1 AND account = ?2",
                "SELECT * FROM project_members WHERE project = ?1 AND account = ?2",
                "SELECT * FROM project_member_permissions WHERE project = ?1 AND account = ?2",
            ),
            (Some(_), None) => (
                "SELECT * FROM project_owners WHERE project = ?1 AND ?2 IS NULL",
                "SELECT * FROM project_members WHERE project = ?1 AND ?2 IS NULL",
                "SELECT * FROM project_member_permissions WHERE project = ?1 AND ?2 IS NULL",
            ),
            (None, Some(_)) => (
                "SELECT * FROM project_owners WHERE ?1 IS NULL AND account = ?2",
                "SELECT * FROM project_members WHERE ?1 IS NULL AND account = ?2",
                "SELECT * FROM project_member_permissions
                 WHERE ?1 IS NULL AND (project, account) IN (
                     SELECT project, account FROM project_members WHERE account = ?2)",
            ),
            (None, None) => (
                "SELECT * FROM project_owners WHERE ?1 IS ?2",
                "SELECT * FROM project_members WHERE ?1 IS ?2",
                "SELECT * FROM project_member_permissions WHERE ?1 IS ?2",
            ),
        };
        let owners = select(owners).await?;
        let members = select(members).await?;
        let exceptions = select(exceptions).await?;
        // Meistens gibt es keine Einträge.
        let mut roles: BTreeMap<Id, Vec<Permission>> = BTreeMap::new();
        if project.is_some() || !members.is_empty() {
            for row in sqlx::query("SELECT * FROM project_role_permissions")
                .fetch_all(connection)
                .await?
            {
                let permissions = roles.entry(read_id(&row, "role")?).or_default();
                permissions.push(read_permission(&row)?);
            }
        }
        Ok(Self {
            owners,
            members,
            exceptions,
            roles: roles
                .into_iter()
                .map(|(role, permissions)| (role, permissions.into_iter().collect()))
                .collect(),
        })
    }

    fn role(&self, role: Id) -> PermissionSet {
        self.roles.get(&role).copied().unwrap_or_default()
    }

    /// Nach Projekt und Konto sortiert.
    fn members(&self) -> Result<BTreeMap<(Id, Id), ProjectMember>, StoreError> {
        let key = |row| Ok::<_, StoreError>((read_id(row, "project")?, read_id(row, "account")?));
        let mut exceptions: BTreeMap<(Id, Id), Exceptions> = BTreeMap::new();
        for row in &self.exceptions {
            let one = exceptions.entry(key(row)?).or_default();
            *one = one.with(read_permission(row)?, Some(row.try_get("enabled")?));
        }
        let owners: BTreeSet<_> = self.owners.iter().map(key).collect::<Result<_, _>>()?;
        let mut entries = BTreeMap::new();
        for row in &self.members {
            let role: Option<&[u8]> = row.try_get("role")?;
            let role = role.map(|_| read_id(row, "role")).transpose()?;
            let key = key(row)?;
            let exceptions = exceptions.remove(&key).unwrap_or_default();
            entries.insert(key, ProjectEntry { role, exceptions });
        }
        let keys: BTreeSet<_> = owners.iter().chain(entries.keys()).copied().collect();
        Ok(keys
            .into_iter()
            .map(|key| {
                let is_owner = owners.contains(&key);
                let entry = entries.get(&key).copied();
                let member = ProjectMember {
                    is_owner,
                    entry,
                    access: ProjectAccess {
                        is_owner,
                        entry: entry.map(|entry: ProjectEntry| {
                            let role = entry.role.map(|role| self.role(role));
                            entry.exceptions.apply(role.unwrap_or_default())
                        }),
                    },
                };
                (key, member)
            })
            .collect())
    }
}
