//! Wer was lesen darf. Damit weiß der Hauptserver beim Abgleich, was er welchem
//! Gerät vorenthalten muss.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};

use ep_core::{
    Area, ChangeContent, ChatMessage, ConflictView, GdtfFile, HiddenBooking, Id, ObjectRef, Person,
    Plugin, PluginImage, PluginVersion, Project, ProjectAccesses, ProjectFiles, StockItem,
};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::{id_blob, read_change},
    file_shares::{add_shares, current_files},
    hidden_bookings::{load_needs, projects_with_new_needs},
    project_access::load_accesses,
    sync::{from_sql, last_number, load_object, read_confirmed, to_sql},
};

/// Ein Stand aller Dateien mit ihren Freigaben, aller übrigen Objekte, der Rechte
/// in einzelnen Projekten und des Materials, das sie brauchen.
#[derive(Clone, Debug)]
pub struct FileAccess {
    /// Bis zu dieser Bestätigung ist alles enthalten.
    newest: u64,
    files: Arc<Files>,
    objects: Arc<Objects>,
    /// Was für welches Konto in einzelnen Projekten gilt.
    accesses: Arc<BTreeMap<Id, ProjectAccesses>>,
    /// Welches Material jedes Projekt braucht.
    needs: Arc<BTreeMap<Id, Vec<HiddenBooking>>>,
}

/// Alle Objekte mit einer Bestätigung. Auch Dateien stehen hier, für sie gelten
/// aber die Regeln aus [`Files`].
#[derive(Clone, Debug, Default)]
struct Objects {
    direct: Arc<BTreeMap<ObjectRef, DirectMessage>>,
    others: BTreeMap<ObjectRef, Other>,
}

#[derive(Clone, Debug, Default)]
struct Other {
    /// Fehlt bei Material, Wiki, GDTF-Ablage, Plugins und ungültigen Nachrichten.
    project: Option<Id>,
    /// Die Nummern aller Bestätigungen dazu.
    numbers: Vec<u64>,
}

#[derive(Clone, Debug)]
struct DirectMessage {
    only_for: [Id; 2],
    /// Die Nummern aller Bestätigungen dazu, auch die einer Löschung.
    numbers: Vec<u64>,
}

impl DirectMessage {
    /// Direktnachrichten gehen nur die beiden etwas an, auch kein Admin liest
    /// fremde.
    fn is_visible_to(&self, person: Person, object: ObjectRef) -> bool {
        self.only_for.contains(&person.account().id())
            && person.check_reading(Area::DirectMessages, object).is_ok()
    }
}

/// Liest die Person alles außer Dateien und Direktnachrichten? Dann muss dafür
/// niemand einzelne Objekte ansehen.
fn reads_every_area(person: Person, accesses: &ProjectAccesses) -> bool {
    let areas = [
        Area::Projects,
        Area::Material,
        Area::Wiki,
        Area::ProjectChat,
        Area::Gdtf,
        Area::Plugins,
    ];
    let reads_all = |person: Person| {
        let permissions = person.account().permissions();
        areas.iter().all(|area| permissions.contains(area.read()))
    };
    let mut within = accesses.iter().map(|(_, access)| person.within(access));
    person.is_admin() || (reads_all(person) && within.all(reads_all))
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

    /// Verbirgt der andere Stand dasselbe vor dieser Person? Es können trotzdem
    /// andere Einträge dazugekommen sein.
    pub fn hides_the_same(&self, other: &Self, person: Person) -> bool {
        let accesses = self.accesses_of(person);
        if accesses != other.accesses_of(person) {
            return false;
        }
        let same_objects = if reads_every_area(person, accesses) {
            Arc::ptr_eq(&self.objects.direct, &other.objects.direct)
        } else {
            Arc::ptr_eq(&self.objects, &other.objects)
        };
        Arc::ptr_eq(&self.files, &other.files) && same_objects
    }

    fn accesses_of(&self, person: Person) -> &ProjectAccesses {
        static NONE: LazyLock<ProjectAccesses> = LazyLock::new(ProjectAccesses::default);
        self.accesses.get(&person.account().id()).unwrap_or(&NONE)
    }

    /// Alle bestätigten Dateien und Ordner eines Projekts mit ihren Freigaben. `None`,
    /// solange es darin noch nie welche gab.
    pub fn project_files(&self, project: Id) -> Option<&ProjectFiles> {
        self.files.projects.get(&project)
    }

    /// Wie viel Platz die geltenden Fassungen jedes Projekts brauchen. Gleiche Inhalte
    /// zählen in einem Projekt nur einmal.
    pub fn file_sizes(&self) -> BTreeMap<Id, u64> {
        let size = |files: &ProjectFiles| {
            let contents: BTreeSet<_> = files.contents().collect();
            contents.iter().map(|content| content.size).sum()
        };
        let projects = self.files.projects.iter();
        projects.map(|(id, files)| (*id, size(files))).collect()
    }

    /// Die Person mit den Rechten, die sie in diesem Projekt hat.
    pub fn person_within(&self, person: Person, project: Id) -> Person {
        self.accesses_of(person).person(person, Some(project))
    }

    /// Was Projekte brauchen, die die Person nicht lesen darf, sortiert nach Inhalt.
    /// Ohne „Material lesen“ erfährt sie davon nichts.
    ///
    /// Das gibt weiter, was [`Self::hidden_from`] verbirgt. Welches Projekt es ist,
    /// darf deshalb auch die Reihenfolge nicht zeigen.
    pub fn hidden_bookings(&self, person: Person) -> Vec<HiddenBooking> {
        let reads = |person: Person, area: Area, object| person.check_reading(area, object).is_ok();
        if !reads(person, Area::Material, StockItem::object(Id::from_u128(0))) {
            return Vec::new();
        }
        let accesses = self.accesses_of(person);
        let mut hidden: Vec<_> = self
            .needs
            .iter()
            .filter(|(project, _)| {
                let person = accesses.person(person, Some(**project));
                !reads(person, Area::Projects, Project::object(**project))
            })
            .flat_map(|(_, needs)| needs)
            .copied()
            .collect();
        hidden.sort_unstable();
        hidden
    }

    /// Nummern aller Bestätigungen, deren Inhalt die Person nicht erfahren darf.
    ///
    /// Ein Objekt ist immer ganz sichtbar oder gar nicht, auch mit allen früheren
    /// Fassungen. Ohne das Leserecht eines Bereichs bleibt dort alles verborgen,
    /// auch was die Person selbst geschrieben hat.
    pub fn hidden_from(&self, person: Person) -> BTreeSet<u64> {
        let accesses = self.accesses_of(person);
        let account = person.account().id();
        let direct = self
            .objects
            .direct
            .iter()
            .filter(|(object, message)| !message.is_visible_to(person, **object))
            .flat_map(|(_, message)| &message.numbers);
        let others = (!reads_every_area(person, accesses))
            .then_some(&self.objects.others)
            .into_iter()
            .flatten()
            .filter(|(object, _)| !self.files.numbers.contains_key(object))
            .filter(|(object, other)| {
                let person = accesses.person(person, other.project);
                person.check_reading(Area::of(**object), **object).is_err()
            })
            .flat_map(|(_, other)| &other.numbers);
        self.files
            .numbers
            .iter()
            .filter(|(object, _)| {
                let files = self.files.projects.get(&object.project);
                let is_shared =
                    files.is_some_and(|files| files.is_shared_with(object.object, account));
                let person = accesses.person(person, Some(object.project));
                !person.reads_file(object.object, is_shared)
            })
            .flat_map(|(_, numbers)| numbers)
            .chain(direct)
            .chain(others)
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
        let objects = load_objects(&mut transaction, known).await?;
        let files = match known {
            Some(known) if !has_new_files(&mut transaction, known.newest).await? => {
                known.files.clone()
            }
            _ => Arc::new(load_all(&mut transaction).await?),
        };
        // Wer ein Projekt anlegt, wird dabei Owner. Alles andere ändert niemand, ohne
        // dass `known` verworfen wird.
        let accesses = match known {
            Some(known) if known.newest == newest => known.accesses.clone(),
            _ => Arc::new(load_accesses(&mut transaction, None).await?),
        };
        let changed = projects_with_new_needs(&mut transaction, known.map_or(0, |one| one.newest));
        let changed = changed.await?;
        let mut needs = known.map_or_else(Arc::default, |known| known.needs.clone());
        for project in changed {
            let new = load_needs(&mut transaction, project).await?;
            Arc::make_mut(&mut needs).insert(project, new);
        }
        Ok(FileAccess {
            newest,
            files,
            objects,
            accesses,
            needs,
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

    /// Eine bestätigte Datei der GDTF-Ablage. `None`, wenn es sie nicht gibt oder
    /// sie gelöscht ist.
    pub async fn gdtf_file(&self, id: Id) -> Result<Option<GdtfFile>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let found = load_object(&mut transaction, GdtfFile::object_with_id(id)).await?;
        Ok(GdtfFile::find(&found.history, id))
    }

    /// Ein bestätigtes Plugin mit allen Versionen, auch gelöschten. `None`, wenn es
    /// das Plugin nicht gibt oder es gelöscht ist.
    pub async fn plugin(&self, id: Id) -> Result<Option<(Plugin, Vec<PluginVersion>)>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let found = load_object(&mut transaction, Plugin::object(id)).await?;
        let may_resolve = |change: &ChangeContent| found.may_resolve.contains(&change.id);
        let view = ConflictView::new(&found.history, &found.decisions, &may_resolve);
        let plugin = Plugin::find(&view.current(), id);
        Ok(plugin.map(|plugin| (plugin, PluginVersion::all(&view, id))))
    }

    /// Alle Bilder, die je auf der Seite dieses Plugins standen.
    pub async fn plugin_images(&self, id: Id) -> Result<BTreeSet<PluginImage>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let object = Plugin::object(id);
        let found = load_object(&mut transaction, object).await?;
        let changes = found.history.object_changes(object);
        Ok(changes.flat_map(PluginImage::of_change).collect())
    }
}

/// Ergänzt, was seit `known` dazukam. Bestätigungen kommen immer nur hinten dazu.
async fn load_objects(
    connection: &mut SqliteConnection,
    known: Option<&FileAccess>,
) -> Result<Arc<Objects>, StoreError> {
    let after = to_sql(known.map_or(0, |known| known.newest));
    // Den Inhalt braucht nur der Chat, um Direktnachrichten zu erkennen.
    let messages = sqlx::query(
        "SELECT changes.*, confirmations.number AS place
         FROM confirmations JOIN changes ON change = changes.number
         WHERE confirmations.number > ? AND project = ?
         ORDER BY confirmations.number",
    )
    .bind(after)
    .bind(id_blob(ChatMessage::object(Id::from_u128(0)).project))
    .fetch_all(&mut *connection)
    .await?;
    let rows = sqlx::query(
        "SELECT confirmations.number AS place,
                coalesce(changes.project, decisions.project) AS project,
                coalesce(changes.object, decisions.object) AS object
         FROM confirmations
             LEFT JOIN changes ON change = changes.number
             LEFT JOIN decisions ON decision = decisions.number
         WHERE confirmations.number > ?
         ORDER BY confirmations.number",
    )
    .bind(after)
    .fetch_all(connection)
    .await?;

    let mut objects = known.map_or_else(Arc::default, |known| known.objects.clone());
    if rows.is_empty() {
        return Ok(objects);
    }
    let Objects { direct, others } = Arc::make_mut(&mut objects);
    let mut new_direct = BTreeMap::new();
    let mut chat_projects = BTreeMap::new();
    for row in messages {
        let change = read_change(&row)?.content;
        let Some(message) = ChatMessage::from_change(&change) else {
            continue;
        };
        if let Some(only_for) = message.only_for() {
            let message = DirectMessage {
                only_for,
                numbers: Vec::new(),
            };
            new_direct.entry(change.object).or_insert(message);
        } else if let Some(project) = message.project() {
            chat_projects.entry(change.object).or_insert(project);
        }
    }
    for row in rows {
        let place = from_sql(row.try_get("place")?);
        let object = ObjectRef {
            project: read_id(&row, "project")?,
            object: read_id(&row, "object")?,
        };
        if direct.contains_key(&object) || new_direct.contains_key(&object) {
            let direct = Arc::make_mut(direct);
            if let Some(message) = new_direct.remove(&object) {
                direct.entry(object).or_insert(message);
            }
            if let Some(message) = direct.get_mut(&object) {
                message.numbers.push(place);
            }
            continue;
        }
        let other = others.entry(object).or_insert_with(|| Other {
            project: match Area::of(object) {
                Area::Projects => Some(object.project),
                _ => chat_projects.get(&object).copied(),
            },
            numbers: Vec::new(),
        });
        other.numbers.push(place);
    }
    Ok(objects)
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
