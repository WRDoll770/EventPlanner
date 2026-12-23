//! Links nach außen zu Dateien und Ordnern, auf dem Hauptserver.

use std::{error::Error, fmt};

use ep_core::{Id, LinkProtection, Person, ProjectFiles, ShareLink, SharingDenied, WallTime};
use sqlx::{Row, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::id_blob,
    file_shares::load_files,
    project_access::access_to,
    sync::{from_sql, to_sql},
};

/// Ein gespeicherter Link.
///
/// Hat bewusst kein `Debug`, damit das Geheimnis in keinem Protokoll landet.
#[derive(Clone, PartialEq, Eq)]
pub struct FileLink {
    /// Zum Verwalten. Öffnet nichts und ist kein Geheimnis.
    pub id: Id,
    pub project: Id,
    /// Die Datei oder der Ordner, den der Link öffnet.
    pub entry: Id,
    /// Steht in der Adresse und muss zufällig sein.
    pub secret: Id,
    pub lock: LinkLock,
    pub expires_at: Option<WallTime>,
    pub created_by: Id,
    pub created_at: WallTime,
}

/// Was ein Link außer seiner Adresse verlangt.
#[derive(Clone, PartialEq, Eq)]
pub enum LinkLock {
    Open,
    /// Mit dem Passwort-Hash.
    Password(String),
    SignIn,
}

impl LinkLock {
    pub const fn protection(&self) -> LinkProtection {
        match self {
            Self::Open => LinkProtection::Open,
            Self::Password(_) => LinkProtection::Password,
            Self::SignIn => LinkProtection::SignIn,
        }
    }
}

impl FileLink {
    /// Der Link für die Regeln in `ep-core`.
    pub fn rule(&self) -> ShareLink {
        let link = ShareLink::new(self.entry, self.lock.protection());
        match self.expires_at {
            Some(end) => link.expiring_at(end),
            None => link,
        }
    }
}

/// Warum sich ein Link nicht zurücknehmen lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevokeError {
    UnknownLink,
    Denied(SharingDenied),
}

impl fmt::Display for RevokeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownLink => f.write_str("Diesen Link gibt es nicht"),
            Self::Denied(error) => error.fmt(f),
        }
    }
}

impl Error for RevokeError {}

impl Store {
    /// Speichert einen neuen Link.
    ///
    /// Ob `person` das darf, entscheidet [`ep_core::FileTree::check_link_sharing`].
    pub async fn add_file_link(
        &self,
        person: Person,
        link: &FileLink,
    ) -> Result<Result<(), SharingDenied>, StoreError> {
        // Sperrt vor dem Lesen, damit sich der Zugriff der Person nicht zwischen
        // Prüfen und Speichern ändert.
        let mut transaction = self.write().await?;
        let files = load_files(&mut transaction, link.project).await?;
        let account = person.account().id();
        let access = access_to(&mut transaction, link.project, account).await?;
        let person = person.within(access);
        if let Err(denied) = files.tree.check_link_sharing(person, link.entry) {
            return Ok(Err(denied));
        }
        let password_hash = match &link.lock {
            LinkLock::Password(hash) => Some(hash),
            LinkLock::Open | LinkLock::SignIn => None,
        };
        sqlx::query(
            "INSERT INTO file_links (id, project, entry, secret, password_hash, needs_sign_in,
                                     expires_at, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id_blob(link.id))
        .bind(id_blob(link.project))
        .bind(id_blob(link.entry))
        .bind(id_blob(link.secret))
        .bind(password_hash)
        .bind(link.lock == LinkLock::SignIn)
        .bind(link.expires_at.map(|end| to_sql(end.as_unix_millis())))
        .bind(id_blob(link.created_by))
        .bind(to_sql(link.created_at.as_unix_millis()))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Alle Dateien eines Projekts und die Links dorthin, auch abgelaufene, die
    /// ältesten zuerst.
    pub async fn project_links(
        &self,
        project: Id,
    ) -> Result<(ProjectFiles, Vec<FileLink>), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let files = load_files(&mut transaction, project).await?;
        let rows =
            sqlx::query("SELECT * FROM file_links WHERE project = ? ORDER BY created_at, id")
                .bind(id_blob(project))
                .fetch_all(&mut *transaction)
                .await?;
        let links = rows.iter().map(read_link).collect::<Result<_, _>>()?;
        Ok((files, links))
    }

    /// Der Link mit diesem Geheimnis und die Dateien seines Projekts. Im Baum
    /// steht er unter seiner Kennung.
    ///
    /// `None` auch, wenn es das Ziel nicht mehr gibt. Ablauf, Passwort und
    /// Anmeldung prüft der Aufrufer mit [`ep_core::FileTree::check_link`].
    pub async fn open_file_link(
        &self,
        secret: Id,
    ) -> Result<Option<(FileLink, ProjectFiles)>, StoreError> {
        // Eine Transaktion, damit Link und Dateien vom selben Stand sind.
        let mut transaction = self.pool.begin().await?;
        let row = sqlx::query("SELECT * FROM file_links WHERE secret = ?")
            .bind(id_blob(secret))
            .fetch_optional(&mut *transaction)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let link = read_link(&row)?;
        let mut files = load_files(&mut transaction, link.project).await?;
        let has_target = files.tree.add_link(link.id, link.rule()).is_ok();
        Ok(has_target.then_some((link, files)))
    }

    /// Nimmt einen Link zurück. Er gilt danach nie wieder.
    pub async fn revoke_file_link(
        &self,
        person: Person,
        id: Id,
    ) -> Result<Result<(), RevokeError>, StoreError> {
        let mut transaction = self.write().await?;
        let row = sqlx::query("SELECT * FROM file_links WHERE id = ?")
            .bind(id_blob(id))
            .fetch_optional(&mut *transaction)
            .await?;
        let Some(row) = row else {
            return Ok(Err(RevokeError::UnknownLink));
        };
        let FileLink { project, entry, .. } = read_link(&row)?;
        let files = load_files(&mut transaction, project).await?;
        let access = access_to(&mut transaction, project, person.account().id()).await?;
        let person = person.within(access);
        if let Err(denied) = files.tree.check_link_sharing(person, entry) {
            return Ok(Err(RevokeError::Denied(denied)));
        }
        sqlx::query("DELETE FROM file_links WHERE id = ?")
            .bind(id_blob(id))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }
}

pub(crate) fn read_link(row: &SqliteRow) -> Result<FileLink, StoreError> {
    let password_hash: Option<String> = row.try_get("password_hash")?;
    let needs_sign_in: bool = row.try_get("needs_sign_in")?;
    let expires_at: Option<i64> = row.try_get("expires_at")?;
    let time = |millis| WallTime::from_unix_millis(from_sql(millis));
    Ok(FileLink {
        id: read_id(row, "id")?,
        project: read_id(row, "project")?,
        entry: read_id(row, "entry")?,
        secret: read_id(row, "secret")?,
        lock: match password_hash {
            Some(hash) => LinkLock::Password(hash),
            None if needs_sign_in => LinkLock::SignIn,
            None => LinkLock::Open,
        },
        expires_at: expires_at.map(time),
        created_by: read_id(row, "created_by")?,
        created_at: time(row.try_get("created_at")?),
    })
}
