//! Was der Abgleich dauerhaft speichert: Bestätigungen, Entscheidungen,
//! Ablehnungen und Schlüssel.

use std::collections::BTreeSet;

use ep_core::{
    Accepted, Change, Confirmation, Decision, Decisions, Entry, History, Id, Known, NotAccepted,
    ObjectRef, Place, Refusal, Signature, Term, Timestamp,
};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    encoding::{
        StoredRow, bind_decision, id_blob, parse_id, parse_refusal, parse_timestamp, read_change,
        read_decision, refusal_code, timestamp_blob,
    },
    store::{find_change, insert_change, load_history},
};

/// Der Hauptserver, dem dieses Gerät vertraut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainServer {
    pub public_key: [u8; 32],
    pub term: Term,
}

/// Alles für die Sicht auf Projekte, gelesen in einem Zug.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Alle Änderungen außer den abgelehnten.
    pub history: History,
    /// Vom Hauptserver angenommene Entscheidungen.
    pub decisions: Decisions,
    /// Bestätigte Änderungen, deren Verfasser Konflikte entscheiden durften.
    /// Bei unbestätigten weiß das nur die App, die angemeldet ist.
    pub may_resolve: BTreeSet<Id>,
    /// Eigene Entscheidungen, die noch im Postausgang liegen.
    pub pending_decisions: Vec<Decision>,
    /// Änderungen, die der Hauptserver noch nicht bestätigt hat.
    pub unconfirmed: BTreeSet<Id>,
}

/// Für den Hauptserver.
impl Store {
    /// Prüft empfangene Einträge und speichert die angenommenen dauerhaft.
    ///
    /// Das Ergebnis hat dieselbe Reihenfolge wie `entries`. `judge` entscheidet
    /// über jeden neuen Eintrag, `sign` unterschreibt die Bestätigung für den
    /// angegebenen Platz. Die Unterschriften der Geräte müssen vorher geprüft
    /// sein. Was schon gespeichert ist, wird nur erneut bestätigt.
    ///
    /// Erst nach `Ok` darf eine Bestätigung den Server verlassen. Bei einem
    /// Fehler ist nichts gespeichert.
    pub async fn accept(
        &self,
        entries: &[(Entry, Signature)],
        term: Term,
        judge: &(dyn Fn(Entry, Known<'_>) -> Result<Accepted, NotAccepted> + Sync),
        sign: &(dyn Fn(&Accepted, &Signature, Place) -> Signature + Sync),
    ) -> Result<Vec<Result<Confirmation, NotAccepted>>, StoreError> {
        // Sperrt vor dem Lesen. Nummern und Entscheidungen haben dadurch eine
        // eindeutige Reihenfolge.
        let mut transaction = self.write().await?;
        let mut outcomes = Vec::with_capacity(entries.len());
        for (entry, device_signature) in entries {
            let outcome =
                accept_one(&mut transaction, entry, device_signature, term, judge, sign).await?;
            outcomes.push(outcome);
        }
        transaction.commit().await?;
        Ok(outcomes)
    }

    /// Bestätigungen nach `number` in ihrer Reihenfolge, höchstens `limit`.
    pub async fn confirmations_after(
        &self,
        number: u64,
        limit: u32,
    ) -> Result<Vec<Confirmation>, StoreError> {
        let mut connection = self.pool.acquire().await?;
        let rows =
            sqlx::query("SELECT * FROM confirmations WHERE number > ? ORDER BY number LIMIT ?")
                .bind(to_sql(number))
                .bind(limit)
                .fetch_all(&mut *connection)
                .await?;
        let mut confirmations = Vec::with_capacity(rows.len());
        for row in &rows {
            confirmations.push(read_confirmation(&mut connection, row).await?);
        }
        Ok(confirmations)
    }

    /// Alles Bestätigte zu den Angaben der Projekte selbst, ohne ihren Inhalt.
    pub async fn projects(&self) -> Result<Snapshot, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changes = sqlx::query(
            "SELECT changes.*, may_resolve
             FROM changes JOIN confirmations ON change = changes.number
             WHERE project = object",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let decisions =
            sqlx::query("SELECT * FROM decisions WHERE project = object AND confirmed = 1")
                .fetch_all(&mut *transaction)
                .await?;
        read_confirmed(&changes, &decisions)
    }

    /// Steht unter diesem Platz genau diese Bestätigung?
    ///
    /// Nach dem Einspielen eines Backups kann dieselbe Nummer inzwischen einem
    /// anderen Eintrag gehören. Das zeigt erst die Unterschrift.
    pub async fn has_confirmation(
        &self,
        place: Place,
        server_signature: &Signature,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM confirmations
                 WHERE number = ? AND promotions = ? AND revision = ? AND signature = ?)",
        )
        .bind(to_sql(place.number))
        .bind(place.term.promotions)
        .bind(place.term.revision)
        .bind(server_signature.as_bytes())
        .fetch_one(&self.pool)
        .await?)
    }

    /// Merkt sich den Schlüssel eines Geräts, damit sich seine Unterschriften
    /// auch später noch prüfen lassen.
    pub async fn remember_device(&self, id: Id, public_key: &[u8; 32]) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query("INSERT OR IGNORE INTO devices (id, public_key) VALUES (?, ?)")
            .bind(id_blob(id))
            .bind(public_key.as_slice())
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok(())
    }

    /// Wartet, bis der Speicher geschlossen wird.
    pub async fn closed(&self) {
        self.pool.close_event().await;
    }
}

/// Für die Geräte.
impl Store {
    /// Legt eine eigene Entscheidung in den Postausgang.
    pub async fn save_decision(&self, decision: &Decision) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        if find_decision(&mut transaction, decision).await?.is_none() {
            insert_decision(&mut transaction, decision, None, false).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Der Postausgang einer Person in der Reihenfolge, in der die Einträge auf
    /// diesem Gerät entstanden sind.
    pub async fn outgoing(&self, author: Id, device: Id) -> Result<Vec<Entry>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changes = sqlx::query(
            "SELECT * FROM changes
             WHERE confirmed = 0 AND author = ?
                 AND number NOT IN (SELECT change FROM refused_changes)
             ORDER BY number",
        )
        .bind(id_blob(author))
        .fetch_all(&mut *transaction)
        .await?;
        let mut entries = changes
            .iter()
            .map(|row| Ok(Entry::Change(read_change(row)?.content)))
            .collect::<Result<Vec<_>, StoreError>>()?;
        let decisions = pending_decisions(&mut transaction).await?;
        let own = decisions.into_iter().filter(|d| d.author == author);
        entries.extend(own.map(Entry::Decision));
        entries.retain(|entry| entry.timestamp().device() == device);
        // Eine Entscheidung muss nach den Änderungen ankommen, zwischen denen
        // sie wählt, und vor allem, was auf ihr aufbaut.
        entries.sort_by_key(Entry::timestamp);
        Ok(entries)
    }

    /// Übernimmt endgültige Bestätigungen des Hauptservers, alle oder keine.
    ///
    /// Die Unterschriften müssen vorher geprüft sein. Eigene Einträge verlassen
    /// damit den Postausgang und bekommen ihre endgültige Zeit, fremde kommen
    /// dazu.
    pub async fn confirm(&self, confirmations: &[Confirmation]) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for confirmation in confirmations {
            store_confirmation(&mut transaction, confirmation).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Nimmt einen Eintrag endgültig aus dem Postausgang, ohne ihn zu löschen.
    ///
    /// Er steht danach in [`Store::refused`] und zählt nicht mehr zum Stand.
    pub async fn refuse(&self, entry: &Entry, refusal: Refusal) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        let Some(row) = find(&mut transaction, entry).await? else {
            return Ok(());
        };
        // Eine Bestätigung wiegt schwerer.
        let sql = match entry {
            Entry::Change(_) => {
                "INSERT OR REPLACE INTO refused_changes (change, reason)
                 SELECT number, ? FROM changes WHERE number = ? AND confirmed = 0"
            }
            Entry::Decision(_) => {
                "INSERT OR REPLACE INTO refused_decisions (decision, reason)
                 SELECT number, ? FROM decisions WHERE number = ? AND confirmed = 0"
            }
        };
        sqlx::query(sql)
            .bind(refusal_code(refusal))
            .bind(row)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Alles, was der Hauptserver abgelehnt hat, mit dem Grund. Die Person muss
    /// das sehen, sonst ginge ihre Arbeit still verloren.
    pub async fn refused(&self) -> Result<Vec<(Entry, Refusal)>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changes = sqlx::query(
            "SELECT changes.*, reason FROM changes JOIN refused_changes ON change = number",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let decisions = sqlx::query(
            "SELECT decisions.*, reason
             FROM decisions JOIN refused_decisions ON decision = number",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut refused = Vec::with_capacity(changes.len() + decisions.len());
        for row in &changes {
            let entry = Entry::Change(read_change(row)?.content);
            refused.push((entry, read_refusal(row, "refused_changes")?));
        }
        for row in &decisions {
            let entry = Entry::Decision(read_decision(row)?);
            refused.push((entry, read_refusal(row, "refused_decisions")?));
        }
        refused.sort_by_key(|(entry, _)| entry.timestamp());
        Ok(refused)
    }

    /// Löscht einen abgelehnten Eintrag. Nur auf Wunsch der Person aufrufen.
    pub async fn discard_refused(&self, entry: &Entry) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        if let Some(row) = find(&mut transaction, entry).await? {
            let sql = match entry {
                Entry::Change(_) => {
                    "DELETE FROM changes
                     WHERE number = ? AND number IN (SELECT change FROM refused_changes)"
                }
                Entry::Decision(_) => {
                    "DELETE FROM decisions
                     WHERE number = ? AND number IN (SELECT decision FROM refused_decisions)"
                }
            };
            sqlx::query(sql)
                .bind(row)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Löscht eine eigene Entscheidung, die der Hauptserver nicht bestätigt hat.
    /// Nur auf Wunsch der Person aufrufen.
    pub async fn discard_decision(&self, decision: &Decision) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        if let Some(row) = find_decision(&mut transaction, decision).await? {
            // Der Grund der Ablehnung verschwindet mit.
            sqlx::query("DELETE FROM decisions WHERE number = ? AND confirmed = 0")
                .bind(row)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Liest alles, woraus sich der sichtbare Stand ergibt.
    pub async fn snapshot(&self) -> Result<Snapshot, StoreError> {
        load_snapshot(&mut *self.pool.begin().await?).await
    }

    /// Speichert eigene neue Einträge, die auf dem neuesten Stand beruhen.
    ///
    /// `plan` bekommt diesen Stand und bestimmt daraus die Einträge. Bis sie
    /// gespeichert sind, kann niemand dazwischenkommen, auch kein anderer
    /// Prozess. Es werden alle gespeichert oder keine. Meldet `plan` einen
    /// Fehler, wird nichts geschrieben. Sie warten danach im Postausgang.
    pub async fn save_planned<E>(
        &self,
        plan: impl FnOnce(&Snapshot) -> Result<Vec<Entry>, E>,
    ) -> Result<Result<(), E>, StoreError> {
        let mut transaction = self.write().await?;
        let entries = match plan(&load_snapshot(&mut transaction).await?) {
            Ok(entries) => entries,
            Err(error) => return Ok(Err(error)),
        };
        for entry in entries {
            if find(&mut transaction, &entry).await?.is_some() {
                continue;
            }
            match entry {
                Entry::Change(content) => {
                    let change = Change {
                        content,
                        signature: None,
                    };
                    insert_change(&mut transaction, &change, false).await?;
                }
                Entry::Decision(decision) => {
                    insert_decision(&mut transaction, &decision, None, false).await?;
                }
            }
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Beginnt mit dem Hauptserver von vorn.
    ///
    /// Nötig, wenn er Einträge nicht mehr kennt, die er schon bestätigt hatte,
    /// etwa nach dem Einspielen eines Backups. Alles kommt in seiner
    /// ursprünglichen Fassung zurück in den Postausgang. Gelöscht wird nichts.
    pub async fn forget_confirmations(&self) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for sql in [
            "UPDATE changes SET confirmed = 0, timestamp = written_at
             FROM confirmations WHERE change = changes.number",
            "UPDATE decisions SET confirmed = 0, timestamp = written_at
             FROM confirmations WHERE decision = decisions.number",
            "DELETE FROM confirmations",
        ] {
            sqlx::query(sql).execute(&mut *transaction).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn main_server(&self) -> Result<Option<MainServer>, StoreError> {
        let row = sqlx::query("SELECT public_key, promotions, revision FROM main_server")
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| {
            Ok(MainServer {
                public_key: read_key(&row, "public_key")?,
                term: Term {
                    promotions: row.try_get("promotions")?,
                    revision: row.try_get("revision")?,
                },
            })
        })
        .transpose()
    }

    pub async fn save_main_server(&self, server: &MainServer) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query(
            "INSERT OR REPLACE INTO main_server (only_row, public_key, promotions, revision)
             VALUES (1, ?, ?, ?)",
        )
        .bind(server.public_key.as_slice())
        .bind(server.term.promotions)
        .bind(server.term.revision)
        .execute(&mut *write)
        .await?;
        write.commit().await?;
        Ok(())
    }

    /// Vertraut beim nächsten Verbinden einem anderen Hauptserver. Nur aufrufen,
    /// wenn die Person das ausdrücklich bestätigt.
    pub async fn forget_main_server(&self) -> Result<(), StoreError> {
        let mut write = self.write().await?;
        sqlx::query("DELETE FROM main_server")
            .execute(&mut *write)
            .await?;
        write.commit().await?;
        Ok(())
    }
}

/// Für beide.
impl Store {
    /// Der geheime Schlüssel dieses Geräts oder Servers.
    ///
    /// Gibt es noch keinen, wird `new_secret` gespeichert. Rufen mehrere das
    /// gleichzeitig auf, bekommen alle denselben.
    pub async fn own_secret(&self, new_secret: [u8; 32]) -> Result<[u8; 32], StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("INSERT OR IGNORE INTO own_key (only_row, secret) VALUES (1, ?)")
            .bind(new_secret.as_slice())
            .execute(&mut *transaction)
            .await?;
        let row = sqlx::query("SELECT secret FROM own_key")
            .fetch_one(&mut *transaction)
            .await?;
        let secret = read_key(&row, "secret")?;
        transaction.commit().await?;
        Ok(secret)
    }

    /// Die letzte gespeicherte Bestätigung.
    pub async fn last_confirmation(&self) -> Result<Option<Confirmation>, StoreError> {
        let mut connection = self.pool.acquire().await?;
        let row = sqlx::query("SELECT * FROM confirmations ORDER BY number DESC LIMIT 1")
            .fetch_optional(&mut *connection)
            .await?;
        match row {
            Some(row) => Ok(Some(read_confirmation(&mut connection, &row).await?)),
            None => Ok(None),
        }
    }
}

async fn accept_one(
    connection: &mut SqliteConnection,
    entry: &Entry,
    device_signature: &Signature,
    term: Term,
    judge: &(dyn Fn(Entry, Known<'_>) -> Result<Accepted, NotAccepted> + Sync),
    sign: &(dyn Fn(&Accepted, &Signature, Place) -> Signature + Sync),
) -> Result<Result<Confirmation, NotAccepted>, StoreError> {
    if let Some(row) = find(connection, entry).await? {
        let column = match entry {
            Entry::Change(_) => "SELECT * FROM confirmations WHERE change = ?",
            Entry::Decision(_) => "SELECT * FROM confirmations WHERE decision = ?",
        };
        let row = sqlx::query(column)
            .bind(row)
            .fetch_optional(&mut *connection)
            .await?;
        if let Some(row) = row {
            return Ok(Ok(read_confirmation(connection, &row).await?));
        }
    } else if let Entry::Change(change) = entry {
        let is_taken: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM changes WHERE id = ?)")
                .bind(id_blob(change.id))
                .fetch_one(&mut *connection)
                .await?;
        if is_taken {
            return Ok(Err(Refusal::DuplicateId.into()));
        }
    }

    let object = load_object(connection, entry.object()).await?;
    let known = Known {
        history: &object.history,
        decisions: &object.decisions,
        may_resolve: &object.may_resolve,
        latest: latest_timestamp(connection).await?,
    };
    let accepted = match judge(entry.clone(), known) {
        Ok(accepted) => accepted,
        Err(error) => return Ok(Err(error)),
    };
    let last: Option<i64> = sqlx::query_scalar("SELECT max(number) FROM confirmations")
        .fetch_one(&mut *connection)
        .await?;
    let place = Place {
        term,
        number: last.map_or(0, from_sql) + 1,
    };
    let confirmation = Confirmation {
        server_signature: sign(&accepted, device_signature, place),
        accepted,
        device_signature: device_signature.clone(),
        place,
    };
    store_confirmation(connection, &confirmation).await?;
    Ok(Ok(confirmation))
}

/// Speichert einen Eintrag als bestätigt, zusammen mit der Bestätigung.
async fn store_confirmation(
    connection: &mut SqliteConnection,
    confirmation: &Confirmation,
) -> Result<(), StoreError> {
    let accepted = &confirmation.accepted;
    let signature = &confirmation.device_signature;
    let timestamp = timestamp_blob(accepted.entry.timestamp());
    let original = accepted.original();
    let (row, change, decision) = match &accepted.entry {
        Entry::Change(content) => {
            let row = match find(connection, &original).await? {
                Some(row) => {
                    update(connection, "changes", row, timestamp, signature).await?;
                    row
                }
                None => {
                    let change = Change {
                        content: content.clone(),
                        signature: Some(signature.clone()),
                    };
                    insert_change(connection, &change, true).await?
                }
            };
            (row, Some(row), None)
        }
        Entry::Decision(decision) => {
            let row = match find(connection, &original).await? {
                Some(row) => {
                    update(connection, "decisions", row, timestamp, signature).await?;
                    row
                }
                None => insert_decision(connection, decision, Some(signature), true).await?,
            };
            (row, None, Some(row))
        }
    };
    let forget_refusal = match change {
        Some(_) => "DELETE FROM refused_changes WHERE change = ?",
        None => "DELETE FROM refused_decisions WHERE decision = ?",
    };
    sqlx::query(forget_refusal)
        .bind(row)
        .execute(&mut *connection)
        .await?;
    // Bei einer Wiederholung steht die Zeile schon da.
    let inserted = sqlx::query(
        "INSERT INTO confirmations
             (number, promotions, revision, change, decision, written_at, may_resolve, signature)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (number) DO NOTHING",
    )
    .bind(to_sql(confirmation.place.number))
    .bind(confirmation.place.term.promotions)
    .bind(confirmation.place.term.revision)
    .bind(change)
    .bind(decision)
    .bind(timestamp_blob(accepted.written_at))
    .bind(accepted.may_resolve)
    .bind(confirmation.server_signature.as_bytes())
    .execute(&mut *connection)
    .await?;
    if inserted.rows_affected() == 0 {
        let number = confirmation.place.number;
        let stored: Vec<u8> =
            sqlx::query_scalar("SELECT signature FROM confirmations WHERE number = ?")
                .bind(to_sql(number))
                .fetch_one(connection)
                .await?;
        if stored != confirmation.server_signature.as_bytes() {
            return Err(StoreError::PlaceTaken { number });
        }
    }
    Ok(())
}

async fn update(
    connection: &mut SqliteConnection,
    table: &'static str,
    row: i64,
    timestamp: Vec<u8>,
    signature: &Signature,
) -> Result<(), StoreError> {
    let sql = match table {
        "changes" => {
            "UPDATE changes SET timestamp = ?, signature = ?, confirmed = 1 WHERE number = ?"
        }
        _ => "UPDATE decisions SET timestamp = ?, signature = ?, confirmed = 1 WHERE number = ?",
    };
    sqlx::query(sql)
        .bind(timestamp)
        .bind(signature.as_bytes())
        .bind(row)
        .execute(connection)
        .await?;
    Ok(())
}

/// Die Zeile eines Eintrags in seiner Tabelle.
async fn find(connection: &mut SqliteConnection, entry: &Entry) -> Result<Option<i64>, StoreError> {
    match entry {
        Entry::Change(change) => {
            let stored = find_change(connection, change).await?;
            Ok(stored.map(|stored| stored.number))
        }
        Entry::Decision(decision) => find_decision(connection, decision).await,
    }
}

async fn find_decision(
    connection: &mut SqliteConnection,
    wanted: &Decision,
) -> Result<Option<i64>, StoreError> {
    let rows = sqlx::query(
        "SELECT decisions.*, written_at
         FROM decisions LEFT JOIN confirmations ON decision = decisions.number
         WHERE project = ? AND object = ? AND conflict = ?",
    )
    .bind(id_blob(wanted.choice.object.project))
    .bind(id_blob(wanted.choice.object.object))
    .bind(id_blob(wanted.choice.conflict))
    .fetch_all(connection)
    .await?;
    for row in &rows {
        let mut decision = read_decision(row)?;
        let mut is_same = decision == *wanted;
        if let Some(written_at) = read_written_at(row, "decisions")? {
            decision.timestamp = written_at;
            is_same |= decision == *wanted;
        }
        if is_same {
            return Ok(Some(row.try_get("number")?));
        }
    }
    Ok(None)
}

async fn insert_decision(
    connection: &mut SqliteConnection,
    decision: &Decision,
    signature: Option<&Signature>,
    is_confirmed: bool,
) -> Result<i64, StoreError> {
    let insert = sqlx::query(
        "INSERT INTO decisions
             (timestamp, author, project, object, conflict, field, contenders, keep,
              signature, confirmed)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    );
    let result = bind_decision(insert, decision)
        .bind(signature.map(|s| s.as_bytes()))
        .bind(is_confirmed)
        .execute(connection)
        .await?;
    Ok(result.last_insert_rowid())
}

async fn load_snapshot(connection: &mut SqliteConnection) -> Result<Snapshot, StoreError> {
    let mut decisions = Decisions::default();
    for row in &sqlx::query("SELECT * FROM decisions WHERE confirmed = 1")
        .fetch_all(&mut *connection)
        .await?
    {
        decisions.insert_confirmed(read_decision(row)?);
    }
    let may_resolve = sqlx::query(
        "SELECT changes.number, id FROM changes JOIN confirmations ON change = changes.number
         WHERE may_resolve = 1",
    )
    .fetch_all(&mut *connection)
    .await?
    .iter()
    .map(|row| StoredRow::new(row, "changes")?.parse("id", parse_id))
    .collect::<Result<_, _>>()?;
    let unconfirmed = sqlx::query(
        "SELECT number, id FROM changes
         WHERE confirmed = 0 AND number NOT IN (SELECT change FROM refused_changes)",
    )
    .fetch_all(&mut *connection)
    .await?
    .iter()
    .map(|row| StoredRow::new(row, "changes")?.parse("id", parse_id))
    .collect::<Result<_, _>>()?;
    Ok(Snapshot {
        history: load_history(connection).await?,
        decisions,
        may_resolve,
        pending_decisions: pending_decisions(connection).await?,
        unconfirmed,
    })
}

async fn pending_decisions(connection: &mut SqliteConnection) -> Result<Vec<Decision>, StoreError> {
    sqlx::query(
        "SELECT * FROM decisions
         WHERE confirmed = 0 AND number NOT IN (SELECT decision FROM refused_decisions)
         ORDER BY number",
    )
    .fetch_all(connection)
    .await?
    .iter()
    .map(read_decision)
    .collect()
}

/// Alles Bestätigte zu einem Objekt.
async fn load_object(
    connection: &mut SqliteConnection,
    object: ObjectRef,
) -> Result<Snapshot, StoreError> {
    let changes = sqlx::query(
        "SELECT changes.*, may_resolve
         FROM changes JOIN confirmations ON change = changes.number
         WHERE project = ? AND object = ?",
    )
    .bind(id_blob(object.project))
    .bind(id_blob(object.object))
    .fetch_all(&mut *connection)
    .await?;
    let decisions =
        sqlx::query("SELECT * FROM decisions WHERE project = ? AND object = ? AND confirmed = 1")
            .bind(id_blob(object.project))
            .bind(id_blob(object.object))
            .fetch_all(connection)
            .await?;
    read_confirmed(&changes, &decisions)
}

/// Liest bestätigte Änderungen, dazu `may_resolve`, und Entscheidungen.
pub fn read_confirmed(
    changes: &[SqliteRow],
    decisions: &[SqliteRow],
) -> Result<Snapshot, StoreError> {
    let mut snapshot = Snapshot::default();
    for row in changes {
        let change = read_change(row)?;
        if row.try_get("may_resolve")? {
            snapshot.may_resolve.insert(change.content.id);
        }
        snapshot.history.insert(change);
    }
    for row in decisions {
        snapshot.decisions.insert_confirmed(read_decision(row)?);
    }
    Ok(snapshot)
}

async fn latest_timestamp(
    connection: &mut SqliteConnection,
) -> Result<Option<Timestamp>, StoreError> {
    let mut latest = None;
    for (sql, table) in [
        (
            "SELECT * FROM changes ORDER BY timestamp DESC LIMIT 1",
            "changes",
        ),
        (
            "SELECT * FROM decisions ORDER BY timestamp DESC LIMIT 1",
            "decisions",
        ),
    ] {
        let row = sqlx::query(sql).fetch_optional(&mut *connection).await?;
        if let Some(row) = row {
            let timestamp = StoredRow::new(&row, table)?.parse("timestamp", parse_timestamp)?;
            latest = latest.max(Some(timestamp));
        }
    }
    Ok(latest)
}

async fn read_confirmation(
    connection: &mut SqliteConnection,
    row: &SqliteRow,
) -> Result<Confirmation, StoreError> {
    let stored = StoredRow::new(row, "confirmations")?;
    let (entry, device_signature) = match stored.get_optional::<i64>("change")? {
        Some(change) => {
            let row = sqlx::query("SELECT * FROM changes WHERE number = ?")
                .bind(change)
                .fetch_one(connection)
                .await?;
            let change = read_change(&row)?;
            (Entry::Change(change.content), change.signature)
        }
        None => {
            let row = sqlx::query("SELECT * FROM decisions WHERE number = ?")
                .bind(stored.get::<i64>("decision")?)
                .fetch_one(connection)
                .await?;
            let signature: Option<Vec<u8>> =
                StoredRow::new(&row, "decisions")?.get_optional("signature")?;
            let signature = signature.map(Signature::from_bytes);
            (Entry::Decision(read_decision(&row)?), signature)
        }
    };
    Ok(Confirmation {
        accepted: Accepted {
            entry,
            written_at: stored.parse("written_at", parse_timestamp)?,
            may_resolve: stored.get("may_resolve")?,
        },
        device_signature: device_signature.ok_or_else(|| stored.damaged("signature"))?,
        place: Place {
            term: Term {
                promotions: stored.get("promotions")?,
                revision: stored.get("revision")?,
            },
            number: from_sql(stored.get("number")?),
        },
        server_signature: Signature::from_bytes(stored.get::<Vec<u8>>("signature")?),
    })
}

/// Der ursprüngliche Zeitstempel, wenn der Eintrag bestätigt ist.
pub fn read_written_at(
    row: &SqliteRow,
    table: &'static str,
) -> Result<Option<Timestamp>, StoreError> {
    let row = StoredRow::new(row, table)?;
    let bytes: Option<Vec<u8>> = row.get_optional("written_at")?;
    bytes
        .map(|bytes| parse_timestamp(&bytes).ok_or_else(|| row.damaged("written_at")))
        .transpose()
}

fn read_refusal(row: &SqliteRow, table: &'static str) -> Result<Refusal, StoreError> {
    let row = StoredRow::new(row, table)?;
    parse_refusal(row.get("reason")?).ok_or_else(|| row.damaged("reason"))
}

pub fn read_key(row: &SqliteRow, column: &'static str) -> Result<[u8; 32], StoreError> {
    let bytes: &[u8] = row.try_get(column)?;
    bytes
        .try_into()
        .map_err(|_| StoreError::DamagedKey { column })
}

/// SQLite kennt nur Zahlen mit Vorzeichen. Beide Richtungen passen zusammen.
const fn to_sql(number: u64) -> i64 {
    number.cast_signed()
}

const fn from_sql(number: i64) -> u64 {
    number.cast_unsigned()
}
