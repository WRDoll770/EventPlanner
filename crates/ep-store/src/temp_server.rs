//! Der festgelegte PC für den temporären Server und die Ausweise der Geräte.

use std::{collections::BTreeSet, error::Error, fmt, time::Duration};

use ep_core::{AccountName, Id, PublicKey, Signature, TempServerPc, WallTime};
use sqlx::Row;

use crate::{
    Store, StoreError,
    accounts::{read_id, read_name},
    encoding::id_blob,
    sync::read_key,
};

/// So genau merkt sich der Server, wann eine App da war. Sonst schriebe jede
/// Nachfrage in die Datenbank.
const SEEN_EVERY: Duration = Duration::from_secs(60 * 60);

/// Eine Desktop-App, die sich schon ausgewiesen hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDevice {
    pub id: Id,
    pub account: Id,
    pub name: AccountName,
    /// Auf etwa eine Stunde genau.
    pub last_seen: WallTime,
}

/// Der PC, den ein Admin festgelegt hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenPc {
    pub device: Id,
    pub pc: TempServerPc,
    /// Ist sein Konto noch angemeldet? Nach einer Sperre, dem Löschen oder 14 Tagen
    /// ohne Verbindung ist es das nicht. Dann darf er nicht einspringen.
    pub is_signed_in: bool,
}

/// Warum sich der PC nicht festlegen lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotChosen {
    UnknownDevice,
    UnknownProject,
    NoProjects,
}

impl fmt::Display for NotChosen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownDevice => {
                "Diesen PC kennt der Server nicht. Bitte melde dich dort zuerst \
                 mit der Desktop-App an"
            }
            Self::UnknownProject => "Eines dieser Projekte gibt es auf dem Server nicht",
            Self::NoProjects => "Bitte wähle mindestens ein Projekt aus",
        })
    }
}

impl Error for NotChosen {}

/// Für den Hauptserver.
impl Store {
    /// Merkt sich eine App, die ihren Schlüssel bewiesen hat.
    ///
    /// Liefert `false`, wenn der Schlüssel schon zu einem anderen Konto gehört.
    /// Jedes Konto hat auf jedem Rechner seinen eigenen.
    pub async fn remember_app(
        &self,
        id: Id,
        key: PublicKey,
        account: Id,
        now: WallTime,
    ) -> Result<bool, StoreError> {
        let known = sqlx::query("SELECT account, last_seen FROM app_devices WHERE id = ?")
            .bind(id_blob(id))
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        if let Some(row) = known {
            if read_id(&row, "account")? != account {
                return Ok(false);
            }
            let last_seen = row.try_get::<i64, _>("last_seen")?.cast_unsigned();
            // Auch eine zurückgestellte Uhr zählt als Abstand.
            let passed = now.as_unix_millis().abs_diff(last_seen);
            if u128::from(passed) < SEEN_EVERY.as_millis() {
                return Ok(true);
            }
        }
        let mut write = self.write().await?;
        let written = sqlx::query(
            "INSERT INTO app_devices (id, public_key, account, last_seen) VALUES (?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET last_seen = excluded.last_seen
             WHERE account = excluded.account",
        )
        .bind(id_blob(id))
        .bind(key.0.as_slice())
        .bind(id_blob(account))
        .bind(now.as_unix_millis().cast_signed())
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(written.rows_affected() > 0)
    }

    /// Alle Apps, deren Konto es noch gibt, die zuletzt gesehenen zuerst.
    pub async fn apps(&self) -> Result<Vec<AppDevice>, StoreError> {
        sqlx::query(
            "SELECT app_devices.id AS device, account, name, last_seen
             FROM app_devices JOIN accounts ON accounts.id = account
             WHERE deleted = 0
             ORDER BY last_seen DESC, device",
        )
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?
        .iter()
        .map(|row| {
            Ok(AppDevice {
                id: read_id(row, "device")?,
                account: read_id(row, "account")?,
                name: read_name(row, "name")?,
                last_seen: WallTime::from_unix_millis(
                    row.try_get::<i64, _>("last_seen")?.cast_unsigned(),
                ),
            })
        })
        .collect()
    }

    /// Legt den PC und seine Projekte fest. Vorher Festgelegtes gilt nicht mehr.
    ///
    /// Ob das jemand darf, prüft vorher der Aufrufer.
    pub async fn choose_temp_server(
        &self,
        device: Id,
        projects: &BTreeSet<Id>,
    ) -> Result<Result<(), NotChosen>, StoreError> {
        if projects.is_empty() {
            return Ok(Err(NotChosen::NoProjects));
        }
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM temp_server")
            .execute(&mut *transaction)
            .await?;
        let chosen = sqlx::query(
            "INSERT INTO temp_server (only_row, device, public_key, account)
             SELECT 1, app_devices.id, public_key, account
             FROM app_devices JOIN accounts ON accounts.id = account
             WHERE app_devices.id = ? AND deleted = 0",
        )
        .bind(id_blob(device))
        .execute(&mut *transaction)
        .await?;
        if chosen.rows_affected() == 0 {
            return Ok(Err(NotChosen::UnknownDevice));
        }
        sqlx::query("DELETE FROM temp_server_projects")
            .execute(&mut *transaction)
            .await?;
        for project in projects {
            // Ein Projekt ist das Objekt, das zweimal seine eigene Kennung trägt.
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM changes WHERE project = ?1 AND object = ?1)",
            )
            .bind(id_blob(*project))
            .fetch_one(&mut *transaction)
            .await?;
            if !exists {
                return Ok(Err(NotChosen::UnknownProject));
            }
            sqlx::query("INSERT INTO temp_server_projects (project) VALUES (?)")
                .bind(id_blob(*project))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Ab jetzt springt kein PC mehr ein.
    pub async fn remove_temp_server(&self) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        for sql in [
            "DELETE FROM temp_server",
            "DELETE FROM temp_server_projects",
        ] {
            sqlx::query(sql).execute(&mut *write).await?;
        }
        write.commit().await?;
        Ok(())
    }

    pub async fn temp_server(&self, now: WallTime) -> Result<Option<ChosenPc>, StoreError> {
        // Eine Transaktion, damit PC und Projekte zusammenpassen.
        let mut transaction = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT device, public_key, EXISTS (
                 SELECT 1 FROM sessions
                 WHERE sessions.account = temp_server.account AND expires_at > ?
             ) AS is_signed_in
             FROM temp_server",
        )
        .bind(now.as_unix_millis().cast_signed())
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(row) = row else { return Ok(None) };
        let projects = sqlx::query("SELECT project FROM temp_server_projects")
            .fetch_all(&mut *transaction)
            .await?
            .iter()
            .map(|row| read_id(row, "project"))
            .collect::<Result<_, _>>()?;
        Ok(Some(ChosenPc {
            device: read_id(&row, "device")?,
            pc: TempServerPc {
                key: PublicKey(read_key(&row, "public_key")?),
                projects,
            },
            is_signed_in: row.try_get("is_signed_in")?,
        }))
    }
}

/// Für die Geräte.
impl Store {
    /// Der gespeicherte Ausweis mit der Unterschrift des Hauptservers. Beides ist
    /// vor jeder Benutzung zu prüfen.
    pub async fn device_pass(&self) -> Result<Option<(String, Signature)>, StoreError> {
        let row = sqlx::query("SELECT content, signature FROM device_pass")
            .fetch_optional(&mut *self.pool.acquire().await?)
            .await?;
        row.map(|row| {
            let signature: Vec<u8> = row.try_get("signature")?;
            Ok((row.try_get("content")?, Signature::from_bytes(signature)))
        })
        .transpose()
    }

    pub async fn save_device_pass(
        &self,
        content: &str,
        signature: &Signature,
    ) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query(
            "INSERT OR REPLACE INTO device_pass (only_row, content, signature) VALUES (1, ?, ?)",
        )
        .bind(content)
        .bind(signature.as_bytes())
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(())
    }
}
