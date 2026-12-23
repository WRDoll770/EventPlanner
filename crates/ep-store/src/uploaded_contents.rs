//! Woher hat eine Person den Inhalt einer Datei, und welche Inhalte braucht der
//! Server noch?

use std::collections::HashSet;

use ep_core::{
    Account, ChangeContent, ChatMessage, ContentOrigin, FileContent, GdtfFile, Id, ModelField,
    Object, ObjectRef, Permission, PermissionSet, Person, Plugin, Project, ProjectAccess,
    ProjectModel, Reach, WallTime, plugin_contents,
};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    ContentHash, Store, StoreError,
    accounts::read_id,
    encoding::{DELETE, SET_TEXT, id_blob, read_change},
    file_access::is_shared_with,
    project_access::access_to,
    sync::{from_sql, load_object, read_key, to_sql},
};

impl Store {
    /// Merkt sich, dass das Konto diesen Inhalt selbst hochgeladen hat.
    ///
    /// Der Inhalt muss vollständig in der Dateiablage liegen, und der Aufrufer
    /// muss ihn dort bis nach diesem Aufruf festhalten.
    pub async fn remember_upload(
        &self,
        account: Id,
        content: FileContent,
        now: WallTime,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query(
            "INSERT INTO uploaded_contents (account, hash, size, uploaded_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT DO UPDATE SET uploaded_at = excluded.uploaded_at",
        )
        .bind(id_blob(account))
        .bind(content.hash.as_slice())
        .bind(to_sql(content.size))
        .bind(to_sql(now.as_unix_millis()))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Woher das Konto den Inhalt hat, wenn es ihn jetzt verwenden will.
    pub async fn content_origin(
        &self,
        account: Id,
        content: FileContent,
    ) -> Result<ContentOrigin, StoreError> {
        content_origin(&mut *self.pool.begin().await?, account, content).await
    }

    /// Das 3D-Modell eines Projekts mit dieser Prüfsumme, auch wenn es inzwischen ein
    /// anderes gibt. `None`, wenn das Projekt nie so eines hatte oder gelöscht ist.
    pub async fn project_model(
        &self,
        project: Id,
        hash: ContentHash,
    ) -> Result<Option<ProjectModel>, StoreError> {
        let object = Project::object(project);
        let found = load_object(&mut *self.pool.begin().await?, object).await?;
        if Project::find(&found.history, project).is_none() {
            return Ok(None);
        }
        let mut models = found
            .history
            .object_changes(object)
            .filter_map(ProjectModel::of_change);
        Ok(models.find(|model| model.content.hash == *hash.as_bytes()))
    }

    /// Alle Inhalte, die nicht entfernt werden dürfen: jede Fassung jeder Datei
    /// im Verlauf, jedes 3D-Modell, jede Datei der GDTF-Ablage und der Plugins samt
    /// Bildern, auch gelöschte, die Anhänge aller Nachrichten, die nicht gelöscht
    /// sind, und alles, was seit `cutoff` jemand hochgeladen hat.
    ///
    /// Was vorher hochgeladen und nie verwendet wurde, lässt sich danach auch
    /// nicht mehr verwenden. Wer noch etwas anderes in die
    /// Ablage legt, muss es hier ergänzen.
    pub async fn needed_contents(
        &self,
        cutoff: WallTime,
    ) -> Result<HashSet<ContentHash>, StoreError> {
        // Sperrt vor dem Lesen. Sonst käme eine Datei dazwischen, deren Inhalt
        // gerade noch als hochgeladen galt.
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM uploaded_contents WHERE uploaded_at < ?")
            .bind(to_sql(cutoff.as_unix_millis()))
            .execute(&mut *transaction)
            .await?;
        let used: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT value FROM changes
             WHERE field = 'file.content' AND typeof(value) = 'text'",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let attached = attached_contents(&mut transaction, 0).await?;
        let gdtf = gdtf_contents(&mut transaction, 0).await?;
        let plugins = contents_of_plugins(&mut transaction, 0).await?;
        let models = model_contents(&mut transaction, 0).await?;
        let uploaded = sqlx::query("SELECT * FROM uploaded_contents")
            .fetch_all(&mut *transaction)
            .await?;
        transaction.commit().await?;

        let used = used
            .iter()
            .filter_map(|text| text.parse::<FileContent>().ok());
        let mut needed: HashSet<_> = used
            .chain(attached)
            .chain(gdtf)
            .chain(plugins)
            .chain(models)
            .map(|content| ContentHash::from_bytes(content.hash))
            .collect();
        for row in &uploaded {
            needed.insert(ContentHash::from_bytes(read_upload(row)?.1.hash));
        }
        Ok(needed)
    }
}

/// Die Inhalte, die eine Änderung verwendet: höchstens einer bei einer Datei, auch
/// in der GDTF-Ablage, oder einem 3D-Modell, bei einer Nachricht im Chat alle Anhänge
/// und bei einem Plugin alle Dateien oder Bilder.
pub(crate) fn contents_of(change: &ChangeContent) -> Vec<FileContent> {
    let attached = ChatMessage::from_change(change)
        .into_iter()
        .flat_map(|message| message.attachments)
        .map(|attachment| attachment.content);
    let gdtf = GdtfFile::from_change(change).map(|file| file.content);
    FileContent::of_change(change)
        .into_iter()
        .chain(gdtf)
        .chain(ProjectModel::of_change(change).map(|model| model.content))
        .chain(attached)
        .chain(plugin_contents(change))
        .collect()
}

/// Die 3D-Modelle aller Projekte ab der Änderung nach `after`, auch ersetzte und
/// entfernte. Sie lassen sich über den Verlauf zurückholen.
pub(crate) async fn model_contents(
    connection: &mut SqliteConnection,
    after: i64,
) -> Result<Vec<FileContent>, StoreError> {
    let rows = sqlx::query(
        "SELECT * FROM changes
         WHERE project = object AND number > ? AND field = ? AND action = ?",
    )
    .bind(after)
    .bind(ModelField::Model.to_field().as_str())
    .bind(SET_TEXT)
    .fetch_all(connection)
    .await?;
    let mut contents = Vec::new();
    for row in &rows {
        contents.extend(contents_of(&read_change(row)?.content));
    }
    Ok(contents)
}

/// Die Anhänge aller Nachrichten im Chat, die nicht gelöscht sind, ab der Änderung
/// nach `after`.
pub(crate) async fn attached_contents(
    connection: &mut SqliteConnection,
    after: i64,
) -> Result<Vec<FileContent>, StoreError> {
    // Nur Nachrichten mit Anhang haben in der ersten Zeile ein zweites Leerzeichen.
    let rows = sqlx::query(
        "SELECT * FROM changes AS message
         WHERE number > ? AND project = ? AND field = ?
             AND substr(value, 1, instr(value, char(10))) GLOB '* * *'
             AND NOT EXISTS (
                 SELECT 1 FROM changes AS deletion
                 WHERE deletion.project = message.project
                     AND deletion.object = message.object AND deletion.action = ?)",
    )
    .bind(after)
    .bind(id_blob(ChatMessage::object(Id::from_u128(0)).project))
    .bind(ChatMessage::field().as_str())
    .bind(DELETE)
    .fetch_all(connection)
    .await?;
    let mut contents = Vec::new();
    for row in &rows {
        contents.extend(contents_of(&read_change(row)?.content));
    }
    Ok(contents)
}

/// Die Inhalte der GDTF-Ablage ab der Änderung nach `after`. Auch gelöschte, denn
/// sie lassen sich wiederherstellen.
///
/// Gelesen wird nur die erste Zeile. So bleibt eine Datei auch dann erhalten, wenn
/// eine spätere Version die Angaben dahinter nicht mehr versteht.
pub(crate) async fn gdtf_contents(
    connection: &mut SqliteConnection,
    after: i64,
) -> Result<Vec<FileContent>, StoreError> {
    let lines: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT substr(value, 1, instr(value, char(10)) - 1) FROM changes
         WHERE number > ? AND field = ? AND typeof(value) = 'text'
             AND instr(value, char(10)) > 0",
    )
    .bind(after)
    .bind(GdtfFile::field().as_str())
    .fetch_all(connection)
    .await?;
    Ok(lines.iter().filter_map(|line| line.parse().ok()).collect())
}

/// Alle Dateien und Bilder der Plugins ab der Änderung nach `after`. Auch gelöschte
/// und ersetzte, denn sie lassen sich wiederherstellen.
pub(crate) async fn contents_of_plugins(
    connection: &mut SqliteConnection,
    after: i64,
) -> Result<Vec<FileContent>, StoreError> {
    let rows = sqlx::query(
        "SELECT * FROM changes WHERE number > ? AND project = ? AND typeof(value) = 'text'",
    )
    .bind(after)
    .bind(id_blob(Plugin::object(Id::from_u128(0)).project))
    .fetch_all(connection)
    .await?;
    let mut contents = Vec::new();
    for row in &rows {
        contents.extend(plugin_contents(&read_change(row)?.content));
    }
    Ok(contents)
}

/// Liest eine Zeile aus `uploaded_contents`: das Konto und den Inhalt.
pub(crate) fn read_upload(row: &SqliteRow) -> Result<(Id, FileContent), StoreError> {
    let content = FileContent {
        hash: read_key(row, "hash")?,
        size: from_sql(row.try_get("size")?),
    };
    Ok((read_id(row, "account")?, content))
}

pub(crate) async fn content_origin(
    connection: &mut SqliteConnection,
    account: Id,
    content: FileContent,
) -> Result<ContentOrigin, StoreError> {
    let is_uploaded: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM uploaded_contents WHERE account = ? AND hash = ? AND size = ?)",
    )
    .bind(id_blob(account))
    .bind(content.hash.as_slice())
    .bind(to_sql(content.size))
    .fetch_one(&mut *connection)
    .await?;
    if is_uploaded {
        return Ok(ContentOrigin::Own);
    }
    let files = sqlx::query(
        "SELECT DISTINCT project, object FROM changes
         WHERE field = 'file.content' AND value = ? AND confirmed = 1",
    )
    .bind(content.to_string())
    .fetch_all(&mut *connection)
    .await?;
    // Ohne die allgemeinen Rechte bleibt nur, was im Projekt gilt.
    let nobody = Person::from_keycloak_login(Account::new(account, PermissionSet::EMPTY), None);
    let mut in_files = Reach::default();
    for row in &files {
        let file = ObjectRef {
            project: read_id(row, "project")?,
            object: read_id(row, "object")?,
        };
        if is_shared_with(connection, file, account).await? {
            return Ok(ContentOrigin::Own);
        }
        let access = access_to(connection, file.project, account).await?;
        add_project(&mut in_files, access, || {
            nobody.within(access).reads_file(file.object, false)
        });
    }
    let models = sqlx::query(
        "SELECT DISTINCT project FROM changes
         WHERE project = object AND field = ?1 AND confirmed = 1
             AND substr(value, 1, length(?2)) = ?2",
    )
    .bind(ModelField::Model.to_field().as_str())
    .bind(format!("{content} "))
    .fetch_all(&mut *connection)
    .await?;
    let mut in_models = Reach::default();
    for row in &models {
        let project = read_id(row, "project")?;
        let access = access_to(connection, project, account).await?;
        add_project(&mut in_models, access, || {
            let person = nobody.within(access);
            let seen = person.check(Permission::ReadProjects, Object::Project(project));
            seen.is_ok()
        });
    }
    Ok(if files.is_empty() && models.is_empty() {
        ContentOrigin::Unknown
    } else {
        ContentOrigin::InProjects {
            files: in_files,
            models: in_models,
        }
    })
}

/// Merkt sich ein Projekt, in dem der Inhalt liegt. `sees_there` sagt, ob die Person
/// ihn dort auch ohne ihre allgemeinen Rechte sieht.
fn add_project(reach: &mut Reach, access: ProjectAccess, sees_there: impl Fn() -> bool) {
    reach.is_somewhere = true;
    reach.is_under_general_rights |= access == ProjectAccess::GENERAL;
    reach.is_visible_there |= sees_there();
}
