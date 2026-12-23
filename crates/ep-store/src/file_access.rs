//! Wer welche Datei und welche Direktnachricht sieht. Damit weiß der Hauptserver
//! beim Abgleich, was er welchem Gerät vorenthalten muss.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ep_core::{ChatMessage, Id, Object, ObjectRef, Permission, Person, ProjectFiles};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::{id_blob, read_change},
    file_shares::{add_shares, current_files},
    sync::{from_sql, last_number, load_object, read_confirmed, to_sql},
};

/// Ein Stand aller Dateien mit ihren Freigaben und aller Direktnachrichten.
#[derive(Clone, Debug)]
pub struct FileAccess {
    /// Bis zu dieser Bestätigung ist alles enthalten.
    newest: u64,
    files: Arc<Files>,
    direct: Arc<BTreeMap<Id, DirectMessage>>,
}

#[derive(Clone, Debug)]
struct DirectMessage {
    only_for: [Id; 2],
    /// Die Nummern aller Bestätigungen dazu, auch die einer Löschung.
    numbers: Vec<u64>,
}

#[derive(Debug, Default)]
struct Files {
    projects: BTreeMap<Id, ProjectFiles>,
    /// Die Nummern aller Bestätigungen zu jeder Datei und jedem Ordner.
    numbers: BTreeMap<ObjectRef, Vec<u64>>,
}

impl FileAccess {
    pub const fn newest(&self) -> u64 {
        self.newest
    }

    /// Verbirgt der andere Stand dasselbe? Es können trotzdem andere Einträge
    /// dazugekommen sein.
    pub fn hides_the_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.files, &other.files) && Arc::ptr_eq(&self.direct, &other.direct)
    }

    /// Nummern aller Bestätigungen, deren Inhalt die Person nicht erfahren darf.
    ///
    /// Eine Datei ist immer ganz sichtbar oder gar nicht, auch mit allen
    /// früheren Fassungen. Direktnachrichten sehen nur die beiden, zwischen denen
    /// sie gewechselt wurden, auch kein Admin.
    pub fn hidden_from(&self, person: Person) -> BTreeSet<u64> {
        let account = person.account().id();
        let direct = self
            .direct
            .values()
            .filter(|message| !message.only_for.contains(&account))
            .flat_map(|message| &message.numbers);
        self.files
            .numbers
            .iter()
            .filter(|(object, _)| {
                let file = Object::File(object.object);
                let sees_all_files = person.check(Permission::ViewAllFiles, file).is_ok();
                let files = self.files.projects.get(&object.project);
                !sees_all_files
                    && files.is_none_or(|files| !files.is_shared_with(object.object, account))
            })
            .flat_map(|(_, numbers)| numbers)
            .chain(direct)
            .copied()
            .collect()
    }
}

impl Store {
    /// Liest den jetzigen Stand. `known` ist ein früherer, dessen Freigaben noch
    /// gelten. Kam seitdem zu keiner Datei etwas dazu, muss nichts neu gelesen
    /// werden.
    pub async fn file_access(&self, known: Option<&FileAccess>) -> Result<FileAccess, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let newest = last_number(&mut transaction).await?;
        let direct = load_direct(&mut transaction, known).await?;
        let files = match known {
            Some(known) if !has_new_files(&mut transaction, known.newest).await? => {
                known.files.clone()
            }
            _ => Arc::new(load_all(&mut transaction).await?),
        };
        Ok(FileAccess {
            newest,
            files,
            direct,
        })
    }
}

impl Store {
    /// Eine bestätigte Nachricht im Chat. `None`, wenn es sie nicht gibt oder sie
    /// gelöscht ist.
    pub async fn chat_message(&self, id: Id) -> Result<Option<ChatMessage>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let found = load_object(&mut transaction, ChatMessage::object(id)).await?;
        Ok(ChatMessage::find(&found.history, id))
    }
}

/// Ergänzt, was seit `known` an Direktnachrichten dazukam. Bestätigungen kommen
/// immer nur hinten dazu.
async fn load_direct(
    connection: &mut SqliteConnection,
    known: Option<&FileAccess>,
) -> Result<Arc<BTreeMap<Id, DirectMessage>>, StoreError> {
    let mut direct = known.map_or_else(Arc::default, |known| known.direct.clone());
    let rows = sqlx::query(
        "SELECT changes.*, confirmations.number AS place
         FROM confirmations JOIN changes ON change = changes.number
         WHERE confirmations.number > ? AND project = ?
         ORDER BY confirmations.number",
    )
    .bind(to_sql(known.map_or(0, |known| known.newest)))
    .bind(id_blob(ChatMessage::object(Id::from_u128(0)).project))
    .fetch_all(connection)
    .await?;
    for row in rows {
        let change = read_change(&row)?.content;
        let id = change.object.object;
        let place = from_sql(row.try_get("place")?);
        if let Some(only_for) = ChatMessage::from_change(&change).and_then(|new| new.only_for()) {
            let message = DirectMessage {
                only_for,
                numbers: vec![place],
            };
            Arc::make_mut(&mut direct).entry(id).or_insert(message);
        } else if direct.contains_key(&id)
            && let Some(message) = Arc::make_mut(&mut direct).get_mut(&id)
        {
            message.numbers.push(place);
        }
    }
    Ok(direct)
}

/// Gibt es Bestätigungen nach `number`, die eine Datei oder einen Ordner
/// betreffen?
async fn has_new_files(connection: &mut SqliteConnection, number: u64) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM confirmations
                 LEFT JOIN changes ON change = changes.number
                 LEFT JOIN decisions ON decision = decisions.number
             WHERE confirmations.number > ? AND EXISTS (
                 SELECT 1 FROM changes AS file
                 WHERE file.project = coalesce(changes.project, decisions.project)
                     AND file.object = coalesce(changes.object, decisions.object)
                     AND file.object <> file.project
                     AND (file.field GLOB 'file.*' OR file.field GLOB 'folder.*')))",
    )
    .bind(to_sql(number))
    .fetch_one(connection)
    .await?)
}

async fn load_all(connection: &mut SqliteConnection) -> Result<Files, StoreError> {
    let changes = sqlx::query(
        "SELECT changes.*, may_resolve, confirmations.number AS place
         FROM changes JOIN confirmations ON change = changes.number
         WHERE (project, object) IN (
             SELECT project, object FROM changes
             WHERE (field GLOB 'file.*' OR field GLOB 'folder.*') AND object <> project)",
    )
    .fetch_all(&mut *connection)
    .await?;
    let decisions = sqlx::query(
        "SELECT decisions.*, confirmations.number AS place
         FROM decisions JOIN confirmations ON decision = decisions.number
         WHERE (project, object) IN (
             SELECT project, object FROM changes
             WHERE (field GLOB 'file.*' OR field GLOB 'folder.*') AND object <> project)",
    )
    .fetch_all(&mut *connection)
    .await?;

    let mut numbers: BTreeMap<ObjectRef, Vec<u64>> = BTreeMap::new();
    for row in changes.iter().chain(&decisions) {
        let object = ObjectRef {
            project: read_id(row, "project")?,
            object: read_id(row, "object")?,
        };
        let place = from_sql(row.try_get("place")?);
        numbers.entry(object).or_default().push(place);
    }
    let changes = by_project(changes)?;
    let mut decisions = by_project(decisions)?;
    let mut projects = BTreeMap::new();
    for (project, changes) in changes {
        let decisions = decisions.remove(&project).unwrap_or_default();
        let mut files = current_files(&read_confirmed(&changes, &decisions)?, project);
        add_shares(connection, project, &mut files).await?;
        projects.insert(project, files);
    }
    Ok(Files { projects, numbers })
}

fn by_project(rows: Vec<SqliteRow>) -> Result<BTreeMap<Id, Vec<SqliteRow>>, StoreError> {
    let mut sorted: BTreeMap<Id, Vec<SqliteRow>> = BTreeMap::new();
    for row in rows {
        sorted
            .entry(read_id(&row, "project")?)
            .or_default()
            .push(row);
    }
    Ok(sorted)
}

/// Ist die Datei oder der Ordner für das Konto freigegeben?
pub(crate) async fn is_shared_with(
    connection: &mut SqliteConnection,
    object: ObjectRef,
    account: Id,
) -> Result<bool, StoreError> {
    // Wer etwas selbst angelegt hat, hat die Freigabe direkt am Eintrag. Beim
    // Hochladen vieler Dateien erspart das, jedes Mal alle zu lesen.
    let is_direct: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM file_shares WHERE project = ? AND entry = ? AND account = ?)",
    )
    .bind(id_blob(object.project))
    .bind(id_blob(object.object))
    .bind(id_blob(account))
    .fetch_one(&mut *connection)
    .await?;
    if is_direct {
        return Ok(true);
    }
    let files = crate::file_shares::load_files(connection, object.project).await?;
    Ok(files.is_shared_with(object.object, account))
}

/// Gibt einen neuen Eintrag für die Person frei, die ihn angelegt hat.
pub(crate) async fn share_with_author(
    connection: &mut SqliteConnection,
    object: ObjectRef,
    author: Id,
) -> Result<(), StoreError> {
    // Nach dem Einspielen eines Backups kann das Konto fehlen.
    sqlx::query(
        "INSERT OR IGNORE INTO file_shares (project, entry, account)
         SELECT ?, ?, id FROM accounts WHERE id = ? AND deleted = 0",
    )
    .bind(id_blob(object.project))
    .bind(id_blob(object.object))
    .bind(id_blob(author))
    .execute(connection)
    .await?;
    Ok(())
}
