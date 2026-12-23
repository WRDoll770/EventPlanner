//! Der Zwischenstand von Server 2, solange er für Server 1 einspringt.
//!
//! Er ist eine eigene Datenbank und beginnt als Kopie der normalen. In der
//! normalen steht dadurch weiter nur, was Server 1 bestätigt hat. Was
//! dazugekommen ist, geht nach seiner Rückkehr an ihn, danach wird der
//! Zwischenstand gelöscht.

use std::path::{Path, PathBuf};

use ep_core::{Confirmation, Id, Term, WallTime};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    ContentHash, Store, StoreError, TokenHash,
    accounts::{delete_expired_sessions, millis, read_id},
    encoding::id_blob,
    store::create_private,
    sync::{check_term, from_sql, last_number, read_confirmation, to_sql},
};

/// Was sich beim Einspringen an Sitzungen und Sperren geändert hat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InterimAccounts {
    /// Neue Sitzungen lokaler Konten.
    pub started: Vec<StartedSession>,
    /// Sitzungen, die durch Benutzung länger gelten.
    pub extended: Vec<(TokenHash, WallTime)>,
    /// Abgemeldete Sitzungen.
    pub ended: Vec<TokenHash>,
    /// Gesperrte lokale Konten.
    pub blocked: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedSession {
    pub token: TokenHash,
    pub account: Id,
    pub expires_at: WallTime,
    /// Prüfsumme des Passwort-Hashs, mit dem sich die Person angemeldet hat.
    pub password: ContentHash,
}

/// Für Server 2.
impl Store {
    /// Der Platz für den Zwischenstand, neben der normalen Datenbank.
    pub fn interim_path(&self) -> PathBuf {
        let options = self.pool.connect_options();
        options.get_filename().with_file_name(INTERIM)
    }

    /// Gehört eine Datei mit diesem Namen zu einem Zwischenstand?
    pub fn is_interim(name: &str) -> bool {
        name.starts_with("interim.")
    }

    /// Öffnet den Zwischenstand, falls es einen gibt.
    pub async fn open_interim(&self) -> Result<Option<Store>, StoreError> {
        let path = self.interim_path();
        if !path.try_exists().map_err(sqlx::Error::from)? {
            return Ok(None);
        }
        Store::open(path).await.map(Some)
    }

    /// Beginnt einen Zwischenstand mit allem, was hier gespeichert ist.
    ///
    /// Es darf noch keinen geben. Nach einem Absturz mittendrin gibt es keinen,
    /// und der nächste Versuch beginnt von vorn.
    pub async fn begin_interim(&self) -> Result<Store, StoreError> {
        let path = self.interim_path();
        let partial = path.with_extension("partial");
        remove(&partial)?;
        // Enthält Passwort-Hashes. SQLite schreibt auch in eine leere Datei.
        create_private(&partial).map_err(sqlx::Error::from)?;
        let target = partial.to_str().ok_or_else(|| {
            sqlx::Error::Configuration("Der Pfad enthält ungültige Zeichen".into())
        })?;
        sqlx::query("VACUUM INTO ?")
            .bind(target)
            .execute(&self.pool)
            .await?;
        let store = Store::open(&partial).await?;
        let mut transaction = store.write().await?;
        for sql in [
            // Diese Tabellen gibt es nur hier. Deshalb stehen sie nicht in den
            // Migrationen.
            "CREATE TABLE interim_start (number INTEGER NOT NULL) STRICT",
            "INSERT INTO interim_start SELECT coalesce(max(number), 0) FROM confirmations",
            "CREATE TABLE interim_sessions (token_hash BLOB PRIMARY KEY, expires_at INTEGER NOT NULL)
             STRICT, WITHOUT ROWID",
            "INSERT INTO interim_sessions SELECT token_hash, expires_at FROM sessions",
            "CREATE TABLE interim_blocked (account BLOB PRIMARY KEY) STRICT, WITHOUT ROWID",
            "INSERT INTO interim_blocked SELECT account FROM local_logins WHERE blocked = 1",
        ] {
            sqlx::query(sql).execute(&mut *transaction).await?;
        }
        transaction.commit().await?;
        store.close().await;
        // Erst mit diesem Namen gilt er.
        std::fs::rename(&partial, &path).map_err(sqlx::Error::from)?;
        Store::open(path).await
    }

    /// Löscht den Zwischenstand. Vorher muss er geschlossen und alles daraus an
    /// anderer Stelle gespeichert sein.
    pub fn delete_interim(&self) -> Result<(), StoreError> {
        remove(&self.interim_path())
    }

    /// Bis zu dieser Nummer stammt in einem Zwischenstand alles von Server 1.
    /// `None` bei einer normalen Datenbank.
    pub async fn interim_start(&self) -> Result<Option<u64>, StoreError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'interim_start')",
        )
        .fetch_one(&self.pool)
        .await?;
        if !exists {
            return Ok(None);
        }
        let number = sqlx::query_scalar("SELECT number FROM interim_start")
            .fetch_one(&self.pool)
            .await?;
        Ok(Some(from_sql(number)))
    }

    /// Vorläufig Bestätigtes nach `number`, höchstens `limit`, jeweils mit dem
    /// Schlüssel des Geräts.
    pub async fn interim_entries(
        &self,
        number: u64,
        limit: u32,
    ) -> Result<Vec<(Confirmation, [u8; 32])>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let rows =
            sqlx::query("SELECT * FROM confirmations WHERE number > ? ORDER BY number LIMIT ?")
                .bind(to_sql(number))
                .bind(limit)
                .fetch_all(&mut *transaction)
                .await?;
        let mut entries = Vec::with_capacity(rows.len());
        for row in &rows {
            let confirmation = read_confirmation(&mut transaction, row).await?;
            let device = confirmation.accepted.entry.timestamp().device();
            let key: Vec<u8> = sqlx::query_scalar("SELECT public_key FROM devices WHERE id = ?")
                .bind(id_blob(device))
                .fetch_one(&mut *transaction)
                .await?;
            let key = key.try_into().map_err(|_| StoreError::DamagedKey {
                column: "public_key",
            })?;
            entries.push((confirmation, key));
        }
        Ok(entries)
    }

    /// Was sich seit dem Beginn an Sitzungen und Sperren geändert hat.
    ///
    /// Neue Sitzungen über den OIDC-Anbieter fehlen darin. Welche Rollen jemand
    /// hat, muss Server 1 selbst beim Anbieter erfahren.
    pub async fn interim_accounts(&self, now: WallTime) -> Result<InterimAccounts, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let started = sqlx::query(
            "SELECT token_hash, account, expires_at, password_hash
             FROM sessions JOIN local_logins USING (account)
             WHERE token_hash NOT IN (SELECT token_hash FROM interim_sessions) AND expires_at > ?
             ORDER BY token_hash",
        )
        .bind(millis(now))
        .fetch_all(&mut *transaction)
        .await?
        .iter()
        .map(|row| {
            Ok(StartedSession {
                token: read_token(row)?,
                account: read_id(row, "account")?,
                expires_at: read_time(row)?,
                password: password_check(row.try_get("password_hash")?),
            })
        })
        .collect::<Result<_, StoreError>>()?;
        let extended = sqlx::query(
            "SELECT token_hash, sessions.expires_at
             FROM sessions JOIN interim_sessions AS before USING (token_hash)
             WHERE sessions.expires_at > before.expires_at
             ORDER BY token_hash",
        )
        .fetch_all(&mut *transaction)
        .await?
        .iter()
        .map(|row| Ok((read_token(row)?, read_time(row)?)))
        .collect::<Result<_, StoreError>>()?;
        let ended = sqlx::query(
            // Abgelaufene räumt Server 1 selbst weg.
            "SELECT token_hash FROM interim_sessions AS before
             WHERE expires_at > ?1 AND NOT EXISTS (
                 SELECT 1 FROM sessions
                 WHERE sessions.token_hash = before.token_hash AND expires_at > ?1)
             ORDER BY token_hash",
        )
        .bind(millis(now))
        .fetch_all(&mut *transaction)
        .await?
        .iter()
        .map(read_token)
        .collect::<Result<_, StoreError>>()?;
        let blocked = sqlx::query(
            "SELECT account FROM local_logins
             WHERE blocked = 1 AND account NOT IN (SELECT account FROM interim_blocked)
             ORDER BY account",
        )
        .fetch_all(&mut *transaction)
        .await?
        .iter()
        .map(|row| read_id(row, "account"))
        .collect::<Result<_, StoreError>>()?;
        Ok(InterimAccounts {
            started,
            extended,
            ended,
            blocked,
        })
    }
}

/// Für Server 1.
impl Store {
    /// Übernimmt, was sich auf Server 2 an Sitzungen und Sperren geändert hat.
    /// `term` ist die Nummer der Serverliste, nach der das hier Server 1 ist.
    ///
    /// Mehrmals dasselbe zu übernehmen ändert nichts.
    ///
    /// Eine Sitzung beginnt hier nur, wenn das Konto noch dasselbe Passwort hat und
    /// nicht gesperrt ist. Der lokale Admin lässt sich auch so nicht sperren.
    pub async fn take_interim_accounts(
        &self,
        accounts: &InterimAccounts,
        term: Term,
        now: WallTime,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        check_term(&mut transaction, term).await?;
        for account in &accounts.blocked {
            let blocked = sqlx::query(
                "UPDATE local_logins SET blocked = 1
                 WHERE account = ? AND account NOT IN (SELECT local_admin FROM initial_setup)",
            )
            .bind(id_blob(*account))
            .execute(&mut *transaction)
            .await?;
            if blocked.rows_affected() == 1 {
                sqlx::query("DELETE FROM sessions WHERE account = ?")
                    .bind(id_blob(*account))
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        for (token, expires_at) in &accounts.extended {
            // Über den OIDC-Anbieter begonnene verlängern sich nie.
            sqlx::query(
                "UPDATE sessions SET expires_at = max(expires_at, ?)
                 WHERE token_hash = ? AND account IN (SELECT account FROM local_logins)",
            )
            .bind(millis(*expires_at))
            .bind(token.as_slice())
            .execute(&mut *transaction)
            .await?;
        }
        for session in &accounts.started {
            start(&mut transaction, session).await?;
        }
        for token in &accounts.ended {
            // Wie in [`Store::end_session`].
            sqlx::query("UPDATE sessions SET expires_at = 0 WHERE token_hash = ?")
                .bind(token.as_slice())
                .execute(&mut *transaction)
                .await?;
        }
        delete_expired_sessions(&mut transaction, now).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Bis wohin und mit welchem Stand der Konten eine Kopie reichen muss, damit
    /// darin alles steht, was hier gespeichert ist.
    pub async fn copy_position(&self) -> Result<(u64, i64), StoreError> {
        let mut transaction = self.pool.begin().await?;
        let number = last_number(&mut transaction).await?;
        let revision = crate::server_copy::read_revision(&mut transaction).await?;
        Ok((number, revision))
    }
}

const INTERIM: &str = "interim.db";

async fn start(
    connection: &mut SqliteConnection,
    session: &StartedSession,
) -> Result<(), StoreError> {
    let hash: Option<String> = sqlx::query_scalar(
        "SELECT password_hash FROM local_logins WHERE account = ? AND blocked = 0",
    )
    .bind(id_blob(session.account))
    .fetch_optional(&mut *connection)
    .await?;
    if hash.is_none_or(|hash| password_check(&hash) != session.password) {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO sessions (token_hash, account, expires_at) VALUES (?, ?, ?)
         ON CONFLICT (token_hash) DO UPDATE SET expires_at = max(expires_at, excluded.expires_at)
         WHERE account = excluded.account",
    )
    .bind(session.token.as_slice())
    .bind(id_blob(session.account))
    .bind(millis(session.expires_at))
    .execute(connection)
    .await?;
    Ok(())
}

fn password_check(hash: &str) -> ContentHash {
    ContentHash::of(hash.as_bytes())
}

/// Entfernt eine Datenbank mit allem, was SQLite daneben anlegt.
fn remove(database: &Path) -> Result<(), StoreError> {
    // Die Datenbank zuerst. Ohne sie bedeuten die anderen Dateien nichts.
    for end in ["", "-wal", "-shm", "-journal"] {
        let mut path = database.as_os_str().to_owned();
        path.push(end);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(sqlx::Error::from(error).into());
            }
            _ => {}
        }
    }
    Ok(())
}

fn read_token(row: &SqliteRow) -> Result<TokenHash, StoreError> {
    let token: &[u8] = row.try_get("token_hash")?;
    token.try_into().map_err(|_| StoreError::DamagedAccount {
        column: "token_hash",
    })
}

fn read_time(row: &SqliteRow) -> Result<WallTime, StoreError> {
    let millis: i64 = row.try_get("expires_at")?;
    Ok(WallTime::from_unix_millis(millis.try_into().unwrap_or(0)))
}
