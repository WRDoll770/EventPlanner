//! Freigaben von Dateien und Ordnern für Personen, auf dem Hauptserver.

use std::{error::Error, fmt};

use ep_core::{
    ChangeContent, ConflictView, FileContent, FileField, FileNode, FileVersion, Id, NodeKind,
    ObjectRef, Person, ProjectFiles, SharingDenied,
};
use sqlx::SqliteConnection;

use crate::{
    Snapshot, Store, StoreError,
    accounts::read_id,
    encoding::{SET_TEXT, id_blob},
    project_access::access_to,
    sync::read_confirmed,
    uploaded_contents::{attached_contents, contents_of_plugins, gdtf_contents, model_contents},
};

/// Warum sich eine Freigabe nicht ändern lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareError {
    Denied(SharingDenied),
    /// Das Konto, für das freigegeben werden soll, gibt es nicht oder nicht mehr.
    UnknownAccount,
}

impl fmt::Display for ShareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied(error) => error.fmt(f),
            Self::UnknownAccount => f.write_str("Dieses Konto gibt es nicht"),
        }
    }
}

impl Error for ShareError {}

/// Die Fassungen einer Datei mit allem, was für die Prüfung des Zugriffs nötig
/// ist. Alles ist vom selben Stand.
#[derive(Clone, Debug)]
pub struct FileVersions {
    /// Der geltende Name der Datei, bei einer gelöschten der letzte.
    pub name: String,
    /// Die neueste zuerst.
    pub versions: Vec<FileVersion>,
    pub files: ProjectFiles,
}

impl Store {
    /// Alle bestätigten Dateien und Ordner eines Projekts. Der Baum enthält die
    /// Freigaben für Personen, aber noch keine Links.
    pub async fn project_files(&self, project: Id) -> Result<ProjectFiles, StoreError> {
        // Eine Transaktion, damit Dateien und Freigaben vom selben Stand sind.
        let mut transaction = self.pool.begin().await?;
        load_files(&mut transaction, project).await
    }

    /// Alle bestätigten Fassungen einer Datei, auch einer gelöschten. `None`,
    /// wenn es die Datei nie gab oder der Eintrag ein Ordner ist.
    ///
    /// Ob jemand sie sehen darf, sagt [`ProjectFiles::check_versions`].
    pub async fn file_versions(
        &self,
        project: Id,
        file: Id,
    ) -> Result<Option<FileVersions>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let snapshot = load_snapshot(&mut transaction, project).await?;
        let Some(mut found) = versions_of(&snapshot, FileNode::object(project, file)) else {
            return Ok(None);
        };
        add_shares(&mut transaction, project, &mut found.files).await?;
        Ok(Some(found))
    }

    /// Alle Inhalte, auf die Änderungen nach der Stelle `after` verweisen, auch
    /// frühere Fassungen, gelöschte Dateien, Anhänge im Chat, 3D-Modelle, die
    /// GDTF-Ablage und Plugins. Dazu die Stelle, ab der es beim nächsten Mal
    /// weitergeht. Am Anfang ist sie 0.
    pub async fn file_contents_after(
        &self,
        after: i64,
    ) -> Result<(Vec<FileContent>, i64), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let last: Option<i64> = sqlx::query_scalar("SELECT max(number) FROM changes")
            .fetch_one(&mut *transaction)
            .await?;
        let last = last.unwrap_or(0);
        // Fast immer gibt es nichts Neues.
        if last <= after {
            return Ok((Vec::new(), after));
        }
        let texts: Vec<String> = sqlx::query_scalar(
            "SELECT value FROM changes WHERE number > ? AND field = ? AND action = ?",
        )
        .bind(after)
        .bind(FileField::Content.of_file().as_str())
        .bind(SET_TEXT)
        .fetch_all(&mut *transaction)
        .await?;
        let mut contents: Vec<_> = texts.iter().filter_map(|text| text.parse().ok()).collect();
        contents.extend(attached_contents(&mut transaction, after).await?);
        contents.extend(gdtf_contents(&mut transaction, after).await?);
        contents.extend(contents_of_plugins(&mut transaction, after).await?);
        contents.extend(model_contents(&mut transaction, after).await?);
        Ok((contents, last))
    }

    /// Gibt eine Datei oder einen Ordner für ein Konto frei oder nimmt genau
    /// diese Freigabe zurück. Ist es schon so, bleibt alles, wie es ist.
    ///
    /// Ob `person` das darf, entscheidet [`ep_core::FileTree::check_sharing`].
    pub async fn change_share(
        &self,
        person: Person,
        project: Id,
        entry: Id,
        account: Id,
        enabled: bool,
    ) -> Result<Result<(), ShareError>, StoreError> {
        // Sperrt vor dem Lesen, damit sich der Zugriff der Person nicht zwischen
        // Prüfen und Speichern ändert.
        let mut transaction = self.write().await?;
        let files = load_files(&mut transaction, project).await?;
        let access = access_to(&mut transaction, project, person.account().id()).await?;
        let person = person.within(access);
        if let Err(denied) = files.tree.check_sharing(person, entry) {
            return Ok(Err(ShareError::Denied(denied)));
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ? AND deleted = 0)",
        )
        .bind(id_blob(account))
        .fetch_one(&mut *transaction)
        .await?;
        if !exists {
            return Ok(Err(ShareError::UnknownAccount));
        }
        let sql = if enabled {
            "INSERT OR IGNORE INTO file_shares (project, entry, account) VALUES (?, ?, ?)"
        } else {
            "DELETE FROM file_shares WHERE project = ? AND entry = ? AND account = ?"
        };
        sqlx::query(sql)
            .bind(id_blob(project))
            .bind(id_blob(entry))
            .bind(id_blob(account))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }
}

pub(crate) async fn load_files(
    connection: &mut SqliteConnection,
    project: Id,
) -> Result<ProjectFiles, StoreError> {
    let mut files = current_files(&load_snapshot(connection, project).await?, project);
    add_shares(connection, project, &mut files).await?;
    Ok(files)
}

/// Der bestätigte Verlauf aller Dateien und Ordner eines Projekts.
async fn load_snapshot(
    connection: &mut SqliteConnection,
    project: Id,
) -> Result<Snapshot, StoreError> {
    let project_blob = id_blob(project);
    // Ein Objekt gehört zu den Dateien, sobald eines seiner Felder dazugehört.
    // Gebraucht wird es dann ganz, auch Löschen und Wiederherstellen.
    let changes = sqlx::query(
        "SELECT changes.*, may_resolve
         FROM changes JOIN confirmations ON change = changes.number
         WHERE project = ?1 AND object IN (
             SELECT object FROM changes
             WHERE project = ?1 AND (field GLOB 'file.*' OR field GLOB 'folder.*'))",
    )
    .bind(&project_blob)
    .fetch_all(&mut *connection)
    .await?;
    let decisions = sqlx::query("SELECT * FROM decisions WHERE project = ? AND confirmed = 1")
        .bind(&project_blob)
        .fetch_all(&mut *connection)
        .await?;
    read_confirmed(&changes, &decisions)
}

pub(crate) async fn add_shares(
    connection: &mut SqliteConnection,
    project: Id,
    files: &mut ProjectFiles,
) -> Result<(), StoreError> {
    for row in sqlx::query("SELECT entry, account FROM file_shares WHERE project = ?")
        .bind(id_blob(project))
        .fetch_all(connection)
        .await?
    {
        files.add_share(read_id(&row, "entry")?, read_id(&row, "account")?);
    }
    Ok(())
}

/// Noch ohne Freigaben.
fn versions_of(snapshot: &Snapshot, object: ObjectRef) -> Option<FileVersions> {
    let may_resolve = |change: &ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    let current = view.current();
    let node = FileNode::find_with_deleted(&current, object)?;
    matches!(node.kind, NodeKind::File(_)).then(|| FileVersions {
        name: node.name,
        versions: FileVersion::all(&view, object),
        files: ProjectFiles::from_history(&current, object.project),
    })
}

pub(crate) fn current_files(snapshot: &Snapshot, project: Id) -> ProjectFiles {
    let may_resolve = |change: &ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    ProjectFiles::from_history(&view.current(), project)
}
