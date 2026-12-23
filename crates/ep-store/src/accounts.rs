use std::time::Duration;

use ep_core::{
    Account, AccountName, Id, InitialSetup, PermissionSet, SetupAlreadyCompleted, WallTime,
};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    encoding::{id_blob, parse_id, parse_permission},
    server_list::has_server_list,
};

/// Eine Sitzung wird höchstens so oft verlängert. Sonst schriebe jede Anfrage in
/// die Datenbank.
const RENEW_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Ein Konto, mit dem man sich über Name und Passwort anmeldet.
///
/// Hat bewusst kein `Debug`, damit der Passwort-Hash in keinem Protokoll landet.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalLogin {
    pub id: Id,
    pub name: AccountName,
    /// Argon2 im PHC-Format, nie das Passwort selbst.
    pub password_hash: String,
    /// Hat ein Admin das Passwort vergeben und soll die Person es ersetzen?
    pub is_temporary: bool,
}

/// Eine Anmeldung bei einem OIDC-Anbieter wie Keycloak, aus einem geprüften Token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OidcLogin {
    pub id: Id,
    pub name: AccountName,
    /// Adresse des Anbieters.
    pub issuer: String,
    /// Kennung der Person beim Anbieter. Bleibt gleich, auch wenn sich dort Name
    /// oder E-Mail ändern.
    pub subject: String,
    /// Die eingestellte Zugangsrolle, falls das Token sie enthielt.
    pub access_role: Option<String>,
    /// Die eingestellte Adminrolle, falls das Token sie enthielt.
    pub admin_role: Option<String>,
}

/// Token des OIDC-Anbieters, mit dem der Server dort später nachfragt.
///
/// Hat bewusst kein `Debug`, damit es in keinem Protokoll landet.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshToken(pub String);

/// Eine fällige Nachfrage beim OIDC-Anbieter.
pub struct OidcCheck {
    pub account: Id,
    pub refresh_token: RefreshToken,
    session: TokenHash,
    /// Stand des Kontos, als die Nachfrage begann.
    checked_at: i64,
}

/// Prüfsumme eines Sitzungstokens. Das Token selbst kennt nur das Gerät.
pub type TokenHash = [u8; 32];

/// Wem eine gültige Sitzung gehört.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionOwner {
    pub account: Account,
    pub name: AccountName,
    pub source: LoginSource,
    /// Fehlt noch ein eigenes Passwort anstelle des temporären?
    pub needs_new_password: bool,
}

/// Womit sich ein Konto anmeldet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginSource {
    Local,
    Oidc {
        issuer: String,
        /// Wie `admin_role`.
        access_role: Option<String>,
        /// Stand der letzten Anmeldung oder Nachfrage, egal an welchem Gerät.
        admin_role: Option<String>,
    },
}

impl Store {
    pub async fn initial_setup(&self) -> Result<InitialSetup, StoreError> {
        read_setup(&mut *self.pool.acquire().await?).await
    }

    /// Legt den lokalen Admin an und schließt die Einrichtung dauerhaft.
    ///
    /// Bei mehreren gleichzeitigen Aufrufen gelingt genau einer.
    pub async fn complete_setup(
        &self,
        admin: &LocalLogin,
    ) -> Result<Result<(), SetupAlreadyCompleted>, StoreError> {
        // Sperrt vor dem Nachsehen, damit niemand dazwischenkommt.
        let mut transaction = self.write().await?;
        let mut setup = read_setup(&mut transaction).await?;
        if let Err(error) = setup.complete(admin.id) {
            return Ok(Err(error));
        }
        // Server 2 bekommt den Admin von Server 1.
        if has_server_list(&mut transaction).await? {
            return Ok(Err(SetupAlreadyCompleted));
        }
        insert_login(&mut transaction, admin).await?;
        sqlx::query("INSERT INTO initial_setup (only_row, local_admin) VALUES (1, ?)")
            .bind(id_blob(admin.id))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Speichert ein neues Konto. Liefert `false`, wenn der Name vergeben ist.
    pub async fn create_local_login(&self, login: &LocalLogin) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        let is_taken: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM local_logins WHERE name_key = ?)")
                .bind(login.name.key())
                .fetch_one(&mut *transaction)
                .await?;
        if is_taken {
            return Ok(false);
        }
        insert_login(&mut transaction, login).await?;
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn local_login(&self, name: &AccountName) -> Result<Option<LocalLogin>, StoreError> {
        sqlx::query(
            "SELECT id, name, password_hash, temporary
             FROM local_logins JOIN accounts ON id = account
             WHERE name_key = ?",
        )
        .bind(name.key())
        .fetch_optional(&mut *self.pool.acquire().await?)
        .await?
        .map(|row| read_login(&row))
        .transpose()
    }

    /// Ersetzt das Passwort und beendet alle Sitzungen des Kontos außer `keep`.
    ///
    /// `login` ist der Stand, mit dem das alte Passwort geprüft wurde. Hat sich
    /// das Passwort seitdem geändert, passiert nichts und es kommt `false`.
    pub async fn change_password(
        &self,
        login: &LocalLogin,
        new_hash: &str,
        keep: &TokenHash,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        let updated = sqlx::query(
            "UPDATE local_logins SET password_hash = ?, temporary = 0
             WHERE account = ? AND password_hash = ?",
        )
        .bind(new_hash)
        .bind(id_blob(login.id))
        .bind(&login.password_hash)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query("DELETE FROM sessions WHERE account = ? AND token_hash <> ?")
            .bind(id_blob(login.id))
            .bind(keep.as_slice())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Das Konto des lokalen Admins. `None`, solange der Server nicht eingerichtet
    /// ist.
    pub async fn local_admin(&self) -> Result<Option<LocalLogin>, StoreError> {
        sqlx::query(
            "SELECT id, name, password_hash, temporary
             FROM initial_setup
             JOIN local_logins ON account = local_admin
             JOIN accounts ON id = account",
        )
        .fetch_optional(&mut *self.pool.acquire().await?)
        .await?
        .map(|row| read_login(&row))
        .transpose()
    }

    /// Setzt ein vergessenes Passwort neu und beendet alle Sitzungen des Kontos.
    ///
    /// Ist es `is_temporary`, muss die Person es nach der Anmeldung ersetzen. Ob das
    /// alles erlaubt ist, prüft vorher der Aufrufer. Liefert `false`, wenn es kein
    /// lokales Konto mit dieser Kennung gibt.
    pub async fn reset_password(
        &self,
        account: Id,
        new_hash: &str,
        is_temporary: bool,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        let updated = sqlx::query(
            "UPDATE local_logins SET password_hash = ?, temporary = ? WHERE account = ?",
        )
        .bind(new_hash)
        .bind(is_temporary)
        .bind(id_blob(account))
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query("DELETE FROM sessions WHERE account = ?")
            .bind(id_blob(account))
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Beginnt eine Sitzung und räumt abgelaufene weg.
    ///
    /// Wurde seit dem Laden von `login` das Passwort geändert oder ist das Konto
    /// gesperrt, beginnt keine Sitzung und es kommt `false`. Sonst bliebe jemand
    /// mit dem alten Passwort oder trotz Sperre angemeldet.
    pub async fn start_session(
        &self,
        login: &LocalLogin,
        token: &TokenHash,
        now: WallTime,
        expires_at: WallTime,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.write().await?;
        delete_expired_sessions(&mut transaction, now).await?;
        let inserted = sqlx::query(
            "INSERT INTO sessions (token_hash, account, expires_at)
             SELECT ?, account, ? FROM local_logins
             WHERE account = ? AND password_hash = ? AND blocked = 0",
        )
        .bind(token.as_slice())
        .bind(millis(expires_at))
        .bind(id_blob(login.id))
        .bind(&login.password_hash)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(inserted.rows_affected() == 1)
    }

    /// Beginnt eine Sitzung nach einer Anmeldung beim OIDC-Anbieter.
    ///
    /// Beim ersten Mal entsteht das Konto. Danach übernimmt es Name und Rollen
    /// aus `login`. Das gilt sofort für alle Geräte dieses Kontos.
    ///
    /// Ohne `refresh_token` kann der Server für diese Sitzung nicht nachfragen.
    pub async fn start_oidc_session(
        &self,
        login: &OidcLogin,
        token: &TokenHash,
        refresh_token: Option<&RefreshToken>,
        now: WallTime,
        expires_at: WallTime,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        delete_expired_sessions(&mut transaction, now).await?;
        sqlx::query(
            // Meldet sich eine gelöschte Person wieder über den Anbieter an, ist sie
            // zurück, aber ohne Rechte.
            "INSERT INTO accounts (id, name) VALUES (?, ?)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, deleted = 0",
        )
        .bind(id_blob(login.id))
        .bind(login.name.as_str())
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO oidc_logins (account, issuer, subject, access_role, admin_role, checked_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (account) DO UPDATE
             SET access_role = excluded.access_role, admin_role = excluded.admin_role,
                 checked_at = excluded.checked_at",
        )
        .bind(id_blob(login.id))
        .bind(&login.issuer)
        .bind(&login.subject)
        .bind(&login.access_role)
        .bind(&login.admin_role)
        .bind(millis(now))
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO sessions (token_hash, account, expires_at, refresh_token)
             VALUES (?, ?, ?, ?)",
        )
        .bind(token.as_slice())
        .bind(id_blob(login.id))
        .bind(millis(expires_at))
        .bind(refresh_token.map(|token| &token.0))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Konten dieses Anbieters, deren Angaben seit `checked_before` niemand
    /// bestätigt hat, die ältesten zuerst. Räumt abgelaufene Sitzungen weg.
    ///
    /// Ein Konto steht nur einmal darin, egal wie viele Sitzungen es hat.
    pub async fn due_oidc_accounts(
        &self,
        issuer: &str,
        checked_before: WallTime,
        now: WallTime,
    ) -> Result<Vec<Id>, StoreError> {
        let mut connection = self.pool.acquire().await?;
        delete_expired_sessions(&mut connection, now).await?;
        sqlx::query(
            "SELECT account FROM oidc_logins
             WHERE issuer = ?
               -- In der Zukunft liegt der Zeitpunkt nur, wenn die Uhr verstellt war.
               AND (checked_at <= ? OR checked_at > ?)
               AND EXISTS (
                   SELECT 1 FROM sessions
                   WHERE sessions.account = oidc_logins.account AND refresh_token IS NOT NULL
               )
             ORDER BY checked_at",
        )
        .bind(issuer)
        .bind(millis(checked_before))
        .bind(millis(now))
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .map(|row| read_id(row, "account"))
        .collect()
    }

    /// Womit der Server für dieses Konto nachfragen kann. Nimmt die neueste
    /// Sitzung mit einem Token.
    pub async fn oidc_check(&self, account: Id) -> Result<Option<OidcCheck>, StoreError> {
        let row = sqlx::query(
            "SELECT token_hash, refresh_token, checked_at
             FROM sessions JOIN oidc_logins USING (account)
             WHERE account = ? AND refresh_token IS NOT NULL
             ORDER BY expires_at DESC LIMIT 1",
        )
        .bind(id_blob(account))
        .fetch_optional(&mut *self.pool.acquire().await?)
        .await?;
        row.map(|row| {
            let session: &[u8] = row.try_get("token_hash")?;
            Ok(OidcCheck {
                account,
                refresh_token: RefreshToken(row.try_get("refresh_token")?),
                session: session.try_into().map_err(|_| StoreError::DamagedAccount {
                    column: "token_hash",
                })?,
                checked_at: row.try_get("checked_at")?,
            })
        })
        .transpose()
    }

    /// Übernimmt Name und Rollen, die der Anbieter bei `check` genannt hat, für
    /// alle Geräte des Kontos.
    ///
    /// Hat sich die Person währenddessen neu angemeldet, gilt der Stand der
    /// Anmeldung. `new_token` ersetzt das benutzte Token auf jeden Fall, aber nur,
    /// wenn dessen Sitzung noch besteht.
    pub async fn confirm_oidc_login(
        &self,
        check: &OidcCheck,
        login: &OidcLogin,
        new_token: Option<&RefreshToken>,
        now: WallTime,
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        if let Some(token) = new_token {
            sqlx::query("UPDATE sessions SET refresh_token = ? WHERE token_hash = ?")
                .bind(&token.0)
                .bind(check.session.as_slice())
                .execute(&mut *transaction)
                .await?;
        }
        let updated = sqlx::query(
            "UPDATE oidc_logins SET access_role = ?, admin_role = ?, checked_at = ?
             WHERE account = ? AND checked_at = ?",
        )
        .bind(&login.access_role)
        .bind(&login.admin_role)
        .bind(millis(now))
        .bind(id_blob(check.account))
        .bind(check.checked_at)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() == 1 {
            sqlx::query("UPDATE accounts SET name = ? WHERE id = ?")
                .bind(login.name.as_str())
                .bind(id_blob(check.account))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Beendet die Sitzung, deren Token der Anbieter bei `check` abgelehnt hat.
    ///
    /// Hat danach keine Sitzung des Kontos mehr ein Token, enden auch die übrigen,
    /// und App-Passwörter gelten bis zur nächsten Anmeldung nicht mehr. Niemand kann
    /// mehr bestätigen, dass das Konto noch gilt.
    pub async fn reject_oidc_session(&self, check: &OidcCheck) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(check.session.as_slice())
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "DELETE FROM sessions WHERE account = ?1 AND NOT EXISTS (
                 SELECT 1 FROM sessions WHERE account = ?1 AND refresh_token IS NOT NULL
             )",
        )
        .bind(id_blob(check.account))
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE oidc_logins SET checked_at = 0
             WHERE account = ?1 AND NOT EXISTS (SELECT 1 FROM sessions WHERE account = ?1)",
        )
        .bind(id_blob(check.account))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Konten, deren letzte Anmeldung der Anbieter für ungültig erklärt hat. Sie
    /// dürfen erst nach einer neuen wieder etwas.
    pub async fn revoked_oidc_accounts(&self) -> Result<Vec<Id>, StoreError> {
        sqlx::query("SELECT account FROM oidc_logins WHERE checked_at = 0")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?
            .iter()
            .map(|row| read_id(row, "account"))
            .collect()
    }

    /// Beendet alles, was dieses Konto über den OIDC-Anbieter geöffnet hat, weil ihm
    /// dort die Rolle für den Zugang fehlt: alle Sitzungen, und App-Passwörter gelten
    /// bis zur nächsten Anmeldung nicht mehr. Rechte und Einträge bleiben.
    ///
    /// Gibt es das Konto nicht, passiert nichts.
    pub async fn end_oidc_access(&self, account: Id) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for statement in [
            "DELETE FROM sessions WHERE account IN (
                 SELECT account FROM oidc_logins WHERE account = ?
             )",
            "UPDATE oidc_logins SET access_role = NULL, admin_role = NULL, checked_at = 0
             WHERE account = ?",
        ] {
            sqlx::query(statement)
                .bind(id_blob(account))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Wem die Sitzung gehört, falls sie noch gilt. Verlängert sie dabei bis
    /// `extend_to`, aber höchstens einmal am Tag.
    ///
    /// Sitzungen über einen OIDC-Anbieter verlängern sich nicht. Sonst bliebe
    /// jemand Admin, dem die Rolle entzogen ist, solange der Server den Anbieter
    /// nicht erreicht.
    pub async fn session(
        &self,
        token: &TokenHash,
        now: WallTime,
        extend_to: WallTime,
    ) -> Result<Option<SessionOwner>, StoreError> {
        let row = sqlx::query(
            "SELECT id, name, expires_at, issuer, access_role, admin_role,
                    coalesce(temporary, 0) AS temporary
             FROM sessions
             JOIN accounts ON id = sessions.account
             LEFT JOIN local_logins ON id = local_logins.account
             LEFT JOIN oidc_logins ON id = oidc_logins.account
             WHERE token_hash = ? AND expires_at > ?",
        )
        .bind(token.as_slice())
        .bind(millis(now))
        .fetch_optional(&mut *self.pool.acquire().await?)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let source = read_source(&row)?;
        let gained = millis(extend_to).saturating_sub(row.try_get("expires_at")?);
        if source == LoginSource::Local && i128::from(gained) >= RENEW_EVERY.as_millis() as i128 {
            let mut write = self.write().await?;
            sqlx::query("UPDATE sessions SET expires_at = ? WHERE token_hash = ?")
                .bind(millis(extend_to))
                .bind(token.as_slice())
                .execute(&mut *write)
                .await?;
            write.commit().await?;
        }
        Ok(Some(SessionOwner {
            account: read_account(&mut *self.pool.acquire().await?, read_id(&row, "id")?).await?,
            name: read_name(&row, "name")?,
            source,
            needs_new_password: row.try_get("temporary")?,
        }))
    }

    /// Meldet ein Gerät ab. Die Sitzung gilt sofort nicht mehr, auch wenn ihr Token
    /// zum Nachfragen für den Kalender noch gebraucht wird.
    pub async fn end_session(&self, token: &TokenHash) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query("UPDATE sessions SET expires_at = 0 WHERE token_hash = ?")
            .bind(token.as_slice())
            .execute(&mut *write)
            .await?;
        delete_expired_sessions(&mut write, WallTime::from_unix_millis(0)).await?;
        write.commit().await?;
        Ok(())
    }
}

/// Räumt abgelaufene Sitzungen weg.
///
/// Hat ein Konto App-Passwörter oder einen Kalender-Link, bleibt von seinen Sitzungen mit einem Token zum
/// Nachfragen immer die neueste stehen. Anmelden kann sich damit niemand mehr. Der
/// Server erfährt so aber auch dann von einer Sperre, wenn die Person nur noch den
/// Kalender nutzt.
pub async fn delete_expired_sessions(
    connection: &mut SqliteConnection,
    now: WallTime,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM sessions
         WHERE expires_at <= ? AND NOT (
             refresh_token IS NOT NULL
             AND (
                 EXISTS (SELECT 1 FROM app_passwords WHERE account = sessions.account)
                 OR EXISTS (SELECT 1 FROM calendar_links WHERE account = sessions.account)
             )
             AND NOT EXISTS (
                 SELECT 1 FROM sessions AS newer
                 WHERE newer.account = sessions.account AND newer.refresh_token IS NOT NULL
                   AND (newer.expires_at, newer.token_hash)
                       > (sessions.expires_at, sessions.token_hash)
             )
         )",
    )
    .bind(millis(now))
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn read_setup(connection: &mut SqliteConnection) -> Result<InitialSetup, StoreError> {
    let row = sqlx::query("SELECT local_admin FROM initial_setup")
        .fetch_optional(connection)
        .await?;
    let mut setup = InitialSetup::open();
    if let Some(row) = row {
        setup
            .complete(read_id(&row, "local_admin")?)
            .expect("eine offene Einrichtung lässt sich abschließen");
    }
    Ok(setup)
}

pub async fn read_account(
    connection: &mut SqliteConnection,
    id: Id,
) -> Result<Account, StoreError> {
    let codes: Vec<i64> =
        sqlx::query_scalar("SELECT permission FROM permissions WHERE account = ?")
            .bind(id_blob(id))
            .fetch_all(connection)
            .await?;
    let permissions: Option<PermissionSet> = codes.into_iter().map(parse_permission).collect();
    let permissions = permissions.ok_or(StoreError::DamagedAccount {
        column: "permission",
    })?;
    Ok(Account::new(id, permissions))
}

async fn insert_login(
    connection: &mut SqliteConnection,
    login: &LocalLogin,
) -> Result<(), StoreError> {
    sqlx::query("INSERT INTO accounts (id, name) VALUES (?, ?)")
        .bind(id_blob(login.id))
        .bind(login.name.as_str())
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "INSERT INTO local_logins (account, name_key, password_hash, temporary)
         VALUES (?, ?, ?, ?)",
    )
    .bind(id_blob(login.id))
    .bind(login.name.key())
    .bind(&login.password_hash)
    .bind(login.is_temporary)
    .execute(connection)
    .await?;
    Ok(())
}

/// Braucht die Spalten `issuer`, `access_role` und `admin_role`, leer bei lokalen Konten.
pub fn read_source(row: &SqliteRow) -> Result<LoginSource, StoreError> {
    Ok(match row.try_get("issuer")? {
        None => LoginSource::Local,
        Some(issuer) => LoginSource::Oidc {
            issuer,
            access_role: row.try_get("access_role")?,
            admin_role: row.try_get("admin_role")?,
        },
    })
}

pub fn read_login(row: &SqliteRow) -> Result<LocalLogin, StoreError> {
    Ok(LocalLogin {
        id: read_id(row, "id")?,
        name: read_name(row, "name")?,
        password_hash: row.try_get("password_hash")?,
        is_temporary: row.try_get("temporary")?,
    })
}

pub fn read_id(row: &SqliteRow, column: &'static str) -> Result<Id, StoreError> {
    parse_id(row.try_get(column)?).ok_or(StoreError::DamagedAccount { column })
}

pub fn read_name(row: &SqliteRow, column: &'static str) -> Result<AccountName, StoreError> {
    AccountName::new(row.try_get(column)?).map_err(|_| StoreError::DamagedAccount { column })
}

pub fn read_token(row: &SqliteRow) -> Result<TokenHash, StoreError> {
    let token: &[u8] = row.try_get("token_hash")?;
    token.try_into().map_err(|_| StoreError::DamagedAccount {
        column: "token_hash",
    })
}

/// SQLite kennt nur Zahlen mit Vorzeichen. Der Rest liegt weit in der Zukunft.
pub fn millis(time: WallTime) -> i64 {
    i64::try_from(time.as_unix_millis()).unwrap_or(i64::MAX)
}
