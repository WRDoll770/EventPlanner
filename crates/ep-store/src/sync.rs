//! Was der Abgleich dauerhaft speichert: Bestätigungen, Entscheidungen,
//! Ablehnungen und Schlüssel.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use ep_core::{
    Accepted, Area, Change, ChangeContent, ChatMessage, ChatTarget, Confirmation, ContentOrigin,
    Decision, Decisions, Entry, HiddenBooking, History, Id, Known, NotAccepted, ObjectRef, Place,
    Project, ProjectAccess, Refusal, Signature, Term, Timestamp, created_elsewhere, is_file_change,
    objects_missing_content, plugin_contents, readmit, waiting_for_versions,
};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    encoding::{
        StoredRow, bind_decision, id_blob, parse_id, parse_refusal, parse_timestamp, read_change,
        read_decision, refusal_code, timestamp_blob,
    },
    file_access::{is_shared_with, share_with_author},
    hidden_bookings::load_hidden_bookings,
    new_contents::load_new_contents,
    project_access::{access_to, add_creator},
    sealed_contents::{SealedContent, insert_sealed_contents},
    server_list::newest_term,
    store::{find_change, insert_change, load_history},
    uploaded_contents::{content_origin, contents_of},
    user_management::is_deleted,
};

/// Der Hauptserver, mit dem dieses Gerät zuletzt verbunden war. Gibt es zwei,
/// vertraut es außerdem allen aus der neuesten [`Store::server_list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainServer {
    pub public_key: [u8; 32],
    pub term: Term,
}

/// Ein Platz in der Reihenfolge des Hauptservers mit der Unterschrift der
/// Bestätigung, die dort steht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedPlace {
    pub place: Place,
    pub signature: Signature,
}

/// Ein Platz, dessen Eintrag die Person nicht sehen darf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithheldPlace {
    pub place: SignedPlace,
    /// Prüfsumme des Eintrags. Sie sagt nur etwas, wenn man ihn schon hat.
    pub entry: [u8; 32],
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
    /// Was Projekte brauchen, die diese Person nicht lesen darf, siehe
    /// [`Store::save_hidden_bookings`].
    pub hidden_bookings: Vec<HiddenBooking>,
}

/// Was [`Store::save_foreign`] mit einer Änderung getan hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Foreign {
    New,
    Known,
    /// Nicht gespeichert, die Kennung gehört schon zu einer anderen Änderung.
    IdTaken,
    /// Nicht gespeichert, der Hauptserver hat sie der Person hier schon vorenthalten.
    Withheld,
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
    /// Wer ein Projekt anlegt, wird sein Owner, wenn `owns` das für das Konto
    /// erlaubt, siehe [`ep_core::Person::owns_new_projects`].
    ///
    /// Erst nach `Ok` darf eine Bestätigung den Server verlassen. Bei einem
    /// Fehler ist nichts gespeichert. Gilt inzwischen eine andere Serverliste als
    /// `term`, kommt [`StoreError::RolesChanged`]. So bestätigt ein abgelöster
    /// Server 1 auch dann nichts mehr, wenn er die Anfrage schon angefangen hatte.
    pub async fn accept(
        &self,
        entries: &[(Entry, Signature)],
        term: Term,
        judge: &(dyn Fn(Entry, Known<'_>) -> Result<Accepted, NotAccepted> + Sync),
        owns: &(dyn Fn(Id) -> bool + Sync),
        sign: &(dyn Fn(&Accepted, &Signature, Place) -> Signature + Sync),
    ) -> Result<Vec<Result<Confirmation, NotAccepted>>, StoreError> {
        // Sperrt vor dem Lesen. Nummern und Entscheidungen haben dadurch eine
        // eindeutige Reihenfolge.
        let mut transaction = self.write().await?;
        check_term(&mut transaction, term).await?;
        let mut outcomes = Vec::with_capacity(entries.len());
        for (entry, device_signature) in entries {
            let judge = |known: Known<'_>| judge(entry.clone(), known);
            let outcome = accept_one(
                &mut transaction,
                entry,
                device_signature,
                term,
                &judge,
                owns,
                sign,
            )
            .await?;
            outcomes.push(outcome);
        }
        transaction.commit().await?;
        Ok(outcomes)
    }

    /// Nimmt Einträge wieder auf, die dieser Server schon einmal bestätigt hatte
    /// und seit dem Einspielen eines Backups nicht mehr kennt.
    ///
    /// Sonst wie [`Store::accept`]. Die früheren Bestätigungen müssen vorher
    /// geprüft sein, sie ersetzen die Prüfung der Rechte.
    pub async fn readmit(
        &self,
        former: &[Confirmation],
        term: Term,
        owns: &(dyn Fn(Id) -> bool + Sync),
        sign: &(dyn Fn(&Accepted, &Signature, Place) -> Signature + Sync),
    ) -> Result<Vec<Result<Confirmation, NotAccepted>>, StoreError> {
        let mut transaction = self.write().await?;
        check_term(&mut transaction, term).await?;
        let mut outcomes = Vec::with_capacity(former.len());
        for former in former {
            let accepted = &former.accepted;
            let judge = |known: Known<'_>| readmit(accepted.clone(), known);
            let (entry, signature) = (accepted.original(), &former.device_signature);
            let outcome = accept_one(
                &mut transaction,
                &entry,
                signature,
                term,
                &judge,
                owns,
                sign,
            )
            .await?;
            outcomes.push(outcome);
        }
        transaction.commit().await?;
        Ok(outcomes)
    }

    /// Die Kennung für den Stand dieses Servers. Gibt es noch keine, wird `new`
    /// gespeichert.
    pub async fn own_data_state(&self, new: Id) -> Result<Id, StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("INSERT OR IGNORE INTO data_state (only_row, id) VALUES (1, ?)")
            .bind(id_blob(new))
            .execute(&mut *transaction)
            .await?;
        let state = read_data_state(&mut transaction).await?;
        transaction.commit().await?;
        Ok(state.unwrap_or(new))
    }

    /// Macht eine Datenbank aus einem Backup bereit für den Betrieb.
    ///
    /// Alle Sitzungen enden, weil sich seit dem Backup jemand abgemeldet haben
    /// oder gesperrt worden sein kann. An `data_state` erkennen Geräte, dass sie
    /// alles vergleichen müssen. Server 2 bekommt keine, denn er folgt Server 1.
    pub async fn finish_restore(&self, data_state: Option<Id>) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        sqlx::query("DELETE FROM sessions")
            .execute(&mut *transaction)
            .await?;
        if let Some(id) = data_state {
            write_data_state(&mut transaction, id).await?;
        }
        transaction.commit().await?;
        Ok(())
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

    /// Die Bestätigungen mit diesen Nummern in ihrer Reihenfolge.
    pub async fn confirmations_at(
        &self,
        numbers: impl IntoIterator<Item = u64>,
    ) -> Result<Vec<Confirmation>, StoreError> {
        let mut connection = self.pool.acquire().await?;
        let mut confirmations = Vec::new();
        for number in numbers {
            let row = sqlx::query("SELECT * FROM confirmations WHERE number = ?")
                .bind(to_sql(number))
                .fetch_optional(&mut *connection)
                .await?;
            if let Some(row) = row {
                confirmations.push(read_confirmation(&mut connection, &row).await?);
            }
        }
        Ok(confirmations)
    }

    /// Nummer der letzten Bestätigung, ohne eine 0.
    pub async fn last_number(&self) -> Result<u64, StoreError> {
        last_number(&mut *self.pool.acquire().await?).await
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
        .fetch_one(&mut *self.pool.acquire().await?)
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
    /// diesem Gerät entstanden sind. Was zu einer Datei oder Nachricht gehört, von
    /// der dem Hauptserver noch ein Inhalt fehlt, bleibt weg, siehe
    /// [`Store::add_new_content`]. Ebenso wartet alles zu Dateien, Nachrichten und Plugins,
    /// die er erst noch vom Gerät einer anderen Person bekommt.
    pub async fn outgoing(&self, author: Id, device: Id) -> Result<Vec<Entry>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let changes = sqlx::query(
            "SELECT * FROM changes
             WHERE confirmed = 0
                 AND number NOT IN (SELECT change FROM refused_changes)
             ORDER BY number",
        )
        .fetch_all(&mut *transaction)
        .await?;
        let mut changes = changes
            .iter()
            .map(|row| Ok(read_change(row)?.content))
            .collect::<Result<Vec<_>, StoreError>>()?;
        let mut waiting = created_elsewhere(&changes, device);
        let on_versions = waiting_for_versions(&changes, device);
        changes.retain(|change| !on_versions.contains(&change.id));
        changes.retain(|change| change.author == author && change.timestamp.device() == device);
        waiting.extend(objects_missing_content(
            &changes,
            &load_new_contents(&mut transaction).await?,
        ));
        let mut entries: Vec<_> = changes.into_iter().map(Entry::Change).collect();
        let decisions = pending_decisions(&mut transaction).await?;
        let own = decisions.into_iter().filter(|d| d.author == author);
        entries.extend(own.map(Entry::Decision));
        entries.retain(|entry| entry.timestamp().device() == device);
        entries.retain(|entry| !waiting.contains(&entry.object()));
        // Eine Entscheidung muss nach den Änderungen ankommen, zwischen denen
        // sie wählt, und vor allem, was auf ihr aufbaut.
        entries.sort_by_key(Entry::timestamp);
        Ok(entries)
    }

    /// Speichert Änderungen von einem anderen Gerät, die der Hauptserver noch nicht
    /// bestätigt hat. Ihre Unterschriften müssen vorher geprüft sein.
    ///
    /// Das Ergebnis hat dieselbe Reihenfolge wie `changes`. `digest` liefert dieselbe
    /// Prüfsumme wie in [`WithheldPlace::entry`]. Der Vergleich gehört in diese
    /// Transaktion, sonst käme [`Store::withhold`] vielleicht dazwischen.
    pub async fn save_foreign(
        &self,
        changes: &[Change],
        digest: impl Fn(&ChangeContent) -> [u8; 32],
    ) -> Result<Vec<Foreign>, StoreError> {
        self.save_foreign_messages(changes, &[], digest).await
    }

    /// Wie [`Store::save_foreign`], zusammen mit den Schlüsseln zu Dateien an diesen
    /// Nachrichten. Einzeln hielte das Aufräumen sie vielleicht für überflüssig.
    pub async fn save_foreign_messages(
        &self,
        changes: &[Change],
        keys: &[SealedContent],
        digest: impl Fn(&ChangeContent) -> [u8; 32],
    ) -> Result<Vec<Foreign>, StoreError> {
        let digests: Vec<_> = changes.iter().map(|one| digest(&one.content)).collect();
        let mut transaction = self.write().await?;
        let mut results = Vec::with_capacity(changes.len());
        for (change, digest) in changes.iter().zip(digests) {
            results.push(if is_withheld(&mut transaction, digest).await? {
                Foreign::Withheld
            } else if find_change(&mut transaction, &change.content)
                .await?
                .is_some()
            {
                Foreign::Known
            } else if is_id_taken(&mut transaction, change.content.id).await? {
                Foreign::IdTaken
            } else {
                insert_change(&mut transaction, change, false).await?;
                Foreign::New
            });
        }
        let has_new_keys = insert_sealed_contents(&mut transaction, keys).await?;
        // Sonst weckt auch eine Wiederholung alle, die auf Neues warten.
        if results.contains(&Foreign::New) || has_new_keys {
            transaction.commit().await?;
        }
        Ok(results)
    }

    /// Alle Dateien und Ordner, die dieses Gerät kennt, auch gelöschte. Dabei steht, ob der
    /// Hauptserver sie schon kennt.
    pub async fn file_objects(&self) -> Result<BTreeMap<ObjectRef, bool>, StoreError> {
        let rows =
            sqlx::query("SELECT * FROM changes WHERE field LIKE 'file.%' OR field LIKE 'folder.%'")
                .fetch_all(&mut *self.pool.acquire().await?)
                .await?;
        let mut objects = BTreeMap::new();
        for row in &rows {
            let change = read_change(row)?.content;
            if is_file_change(&change) {
                let is_confirmed: bool = row.try_get("confirmed")?;
                *objects.entry(change.object).or_default() |= is_confirmed;
            }
        }
        Ok(objects)
    }

    /// Alles, was dieses Gerät zu diesen Objekten kennt, auch Unbestätigtes. Abgelehntes
    /// fehlt.
    pub async fn history_of(&self, objects: &BTreeSet<ObjectRef>) -> Result<History, StoreError> {
        let mut history = History::default();
        let projects: BTreeSet<Id> = objects.iter().map(|object| object.project).collect();
        for project in projects {
            let rows = sqlx::query(
                "SELECT * FROM changes
                 WHERE project = ? AND number NOT IN (SELECT change FROM refused_changes)",
            )
            .bind(id_blob(project))
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
            for row in &rows {
                let change = read_change(row)?;
                if objects.contains(&change.content.object) {
                    history.insert(change);
                }
            }
        }
        Ok(history)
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
            sqlx::query("DELETE FROM withheld_confirmations WHERE number = ?")
                .bind(to_sql(confirmation.place.number))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Merkt sich Plätze, deren Einträge die Person nicht sehen darf, und löscht
    /// hier, was davon da ist.
    ///
    /// Die Unterschriften müssen vorher geprüft sein. `entries` sind die Einträge
    /// an diesen Plätzen, die noch ohne geltende Bestätigung gespeichert sind,
    /// etwa im Postausgang. Alles andere findet sich über den Platz.
    pub async fn withhold(
        &self,
        places: &[WithheldPlace],
        entries: &[Entry],
    ) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for WithheldPlace { place, entry } in places {
            let SignedPlace { place, signature } = place;
            let row = sqlx::query("SELECT change, decision FROM confirmations WHERE number = ?")
                .bind(to_sql(place.number))
                .fetch_optional(&mut *transaction)
                .await?;
            if let Some(row) = row {
                sqlx::query("DELETE FROM confirmations WHERE number = ?")
                    .bind(to_sql(place.number))
                    .execute(&mut *transaction)
                    .await?;
                delete_row(&mut transaction, "changes", row.try_get("change")?).await?;
                delete_row(&mut transaction, "decisions", row.try_get("decision")?).await?;
            }
            sqlx::query(
                "INSERT OR REPLACE INTO withheld_confirmations
                     (number, promotions, revision, signature, entry)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(to_sql(place.number))
            .bind(place.term.promotions)
            .bind(place.term.revision)
            .bind(signature.as_bytes())
            .bind(entry.as_slice())
            .execute(&mut *transaction)
            .await?;
        }
        for entry in entries {
            let table = match entry {
                Entry::Change(_) => "changes",
                Entry::Decision(_) => "decisions",
            };
            let row = find(&mut transaction, entry).await?;
            delete_row(&mut transaction, table, row).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Nummern der Plätze aus [`Store::withhold`].
    pub async fn withheld(&self) -> Result<Vec<u64>, StoreError> {
        let numbers: Vec<i64> =
            sqlx::query_scalar("SELECT number FROM withheld_confirmations ORDER BY number")
                .fetch_all(&mut *self.pool.acquire().await?)
                .await?;
        Ok(numbers.into_iter().map(from_sql).collect())
    }

    /// Prüfsummen der Einträge aus [`Store::withhold`]. Der Hauptserver hat sie also,
    /// auch wenn sie hier fehlen.
    pub async fn withheld_entries(&self) -> Result<BTreeSet<[u8; 32]>, StoreError> {
        let rows = sqlx::query("SELECT entry FROM withheld_confirmations WHERE entry IS NOT NULL")
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        rows.iter().map(|row| read_key(row, "entry")).collect()
    }

    /// Der letzte Platz, den dieses Gerät kennt, mit oder ohne Eintrag.
    pub async fn last_place(&self) -> Result<Option<SignedPlace>, StoreError> {
        let row = sqlx::query(
            "SELECT number, promotions, revision, signature FROM confirmations
             UNION ALL
             SELECT number, promotions, revision, signature FROM withheld_confirmations
             ORDER BY number DESC LIMIT 1",
        )
        .fetch_optional(&mut *self.pool.acquire().await?)
        .await?;
        row.map(|row| {
            Ok(SignedPlace {
                place: Place {
                    term: Term {
                        promotions: row.try_get("promotions")?,
                        revision: row.try_get("revision")?,
                    },
                    number: from_sql(row.try_get("number")?),
                },
                signature: Signature::from_bytes(row.try_get::<Vec<u8>, _>("signature")?),
            })
        })
        .transpose()
    }

    /// Nimmt einen Eintrag endgültig aus dem Postausgang, ohne ihn zu löschen.
    ///
    /// Er steht danach in [`Store::refused`] und zählt nicht mehr zum Stand.
    pub async fn refuse(&self, entry: &Entry, refusal: Refusal) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        let Some(row) = find(&mut transaction, entry).await? else {
            return Ok(());
        };
        // Eine frühere Bestätigung gilt damit nicht mehr, eine jetzige wiegt
        // schwerer.
        unconfirm(&mut transaction, entry, row).await?;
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

    /// Die Kennung für den Stand des Hauptservers, zu dem die Bestätigungen hier
    /// gehören. `None` vor dem ersten Abgleich.
    pub async fn data_state(&self) -> Result<Option<Id>, StoreError> {
        read_data_state(&mut *self.pool.acquire().await?).await
    }

    /// Merkt sich die Kennung des Hauptservers, wenn er den Stand hier kennt.
    pub async fn follow_data_state(&self, id: Id) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        write_data_state(&mut transaction, id).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Beginnt mit dem Hauptserver von vorn.
    ///
    /// Nötig, wenn er Einträge nicht mehr kennt, die er schon bestätigt hatte,
    /// etwa nach dem Einspielen eines Backups. Gelöscht wird nichts. `data_state`
    /// ist seine neue Kennung. Alles Bestätigte steht danach in
    /// [`Store::former_confirmations`].
    ///
    /// Ein älterer Server nennt keine Kennung und nimmt frühere Bestätigungen
    /// nicht zurück. Dann kommt alles in seiner ursprünglichen Fassung in den
    /// Postausgang.
    pub async fn start_over(&self, data_state: Option<Id>) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for sql in [
            // Was von einem früheren Neubeginn übrig ist, steht weiter vorn.
            "INSERT INTO former_confirmations
                 (number, promotions, revision, change, decision, written_at, may_resolve,
                  signature)
             SELECT number, promotions, revision, change, decision, written_at, may_resolve,
                  signature
             FROM confirmations ORDER BY number",
            "DELETE FROM confirmations",
            "DELETE FROM withheld_confirmations",
        ] {
            sqlx::query(sql).execute(&mut *transaction).await?;
        }
        match data_state {
            Some(id) => write_data_state(&mut transaction, id).await?,
            None => {
                for sql in [
                    "UPDATE changes SET confirmed = 0, timestamp = written_at
                     FROM former_confirmations WHERE change = changes.number",
                    "UPDATE decisions SET confirmed = 0, timestamp = written_at
                     FROM former_confirmations WHERE decision = decisions.number",
                    "DELETE FROM former_confirmations",
                    "DELETE FROM data_state",
                ] {
                    sqlx::query(sql).execute(&mut *transaction).await?;
                }
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Bestätigungen aus der Zeit vor dem letzten Neubeginn, zu denen der
    /// Hauptserver sich noch nicht wieder geäußert hat, höchstens `limit`.
    ///
    /// Sie stehen in der Reihenfolge, in der er sie wieder aufnehmen kann.
    pub async fn former_confirmations(&self, limit: u32) -> Result<Vec<Confirmation>, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let rows = sqlx::query("SELECT * FROM former_confirmations ORDER BY position LIMIT ?")
            .bind(limit)
            .fetch_all(&mut *transaction)
            .await?;
        let mut confirmations = Vec::with_capacity(rows.len());
        for row in &rows {
            confirmations.push(read_confirmation(&mut transaction, row).await?);
        }
        Ok(confirmations)
    }

    /// Behandelt Einträge so, als wären sie nie bestätigt worden.
    ///
    /// Nötig, wenn der Hauptserver ihre frühere Bestätigung nicht anerkennen
    /// kann, weil ein anderer sie unterschrieben hat. Eigene liegen danach wieder
    /// im Postausgang.
    pub async fn drop_former(&self, former: &[Confirmation]) -> Result<(), StoreError> {
        let mut transaction = self.write().await?;
        for former in former {
            let original = former.accepted.original();
            if let Some(row) = find(&mut transaction, &original).await? {
                unconfirm(&mut transaction, &original, row).await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn main_server(&self) -> Result<Option<MainServer>, StoreError> {
        let row = sqlx::query("SELECT public_key, promotions, revision FROM main_server")
            .fetch_optional(&mut *self.pool.acquire().await?)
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
        for sql in [
            "DELETE FROM main_server",
            "DELETE FROM device_pass",
            "DELETE FROM message_key_list",
            "DELETE FROM server_lists",
        ] {
            sqlx::query(sql).execute(&mut *write).await?;
        }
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

async fn read_data_state(connection: &mut SqliteConnection) -> Result<Option<Id>, StoreError> {
    let bytes: Option<Vec<u8>> = sqlx::query_scalar("SELECT id FROM data_state")
        .fetch_optional(connection)
        .await?;
    bytes
        .map(|bytes| parse_id(&bytes).ok_or(StoreError::DamagedKey { column: "id" }))
        .transpose()
}

async fn write_data_state(connection: &mut SqliteConnection, id: Id) -> Result<(), StoreError> {
    sqlx::query("INSERT OR REPLACE INTO data_state (only_row, id) VALUES (1, ?)")
        .bind(id_blob(id))
        .execute(connection)
        .await?;
    Ok(())
}

async fn delete_row(
    connection: &mut SqliteConnection,
    table: &'static str,
    row: Option<i64>,
) -> Result<(), StoreError> {
    let sql = match table {
        "changes" => "DELETE FROM changes WHERE number = ?",
        _ => "DELETE FROM decisions WHERE number = ?",
    };
    sqlx::query(sql).bind(row).execute(connection).await?;
    Ok(())
}

/// Vergisst die frühere Bestätigung der Zeile, falls es eine gibt.
async fn unconfirm(
    connection: &mut SqliteConnection,
    entry: &Entry,
    row: i64,
) -> Result<(), StoreError> {
    let [reset, delete] = match entry {
        Entry::Change(_) => [
            "UPDATE changes SET confirmed = 0, timestamp = written_at
             FROM former_confirmations WHERE change = changes.number AND change = ?",
            "DELETE FROM former_confirmations WHERE change = ?",
        ],
        Entry::Decision(_) => [
            "UPDATE decisions SET confirmed = 0, timestamp = written_at
             FROM former_confirmations WHERE decision = decisions.number AND decision = ?",
            "DELETE FROM former_confirmations WHERE decision = ?",
        ],
    };
    for sql in [reset, delete] {
        sqlx::query(sql).bind(row).execute(&mut *connection).await?;
    }
    Ok(())
}

/// Ohne Serverliste gibt es nur einen Hauptserver und nichts zu prüfen.
pub(crate) async fn check_term(
    connection: &mut SqliteConnection,
    term: Term,
) -> Result<(), StoreError> {
    match newest_term(connection).await? {
        Some(newest) if newest != term => Err(StoreError::RolesChanged),
        _ => Ok(()),
    }
}

/// Geht der Eintrag als Direktnachricht an ein gelöschtes Konto?
async fn is_recipient_deleted(
    connection: &mut SqliteConnection,
    entry: &Entry,
) -> Result<bool, StoreError> {
    let Entry::Change(change) = entry else {
        return Ok(false);
    };
    let Some(ChatTarget::Person(person)) =
        ChatMessage::from_change(change).map(|message| message.target)
    else {
        return Ok(false);
    };
    is_deleted(connection, person).await
}

async fn accept_one(
    connection: &mut SqliteConnection,
    entry: &Entry,
    device_signature: &Signature,
    term: Term,
    judge: &(dyn Fn(Known<'_>) -> Result<Accepted, NotAccepted> + Sync),
    owns: &(dyn Fn(Id) -> bool + Sync),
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
    } else if let Entry::Change(change) = entry
        && is_id_taken(connection, change.id).await?
    {
        return Ok(Err(Refusal::DuplicateId.into()));
    }

    let object = load_object(connection, entry.object()).await?;
    let is_file = object
        .history
        .object_changes(entry.object())
        .any(is_file_change);
    // Wer die Bilder anders ordnet, muss die der anderen nicht noch einmal hochladen.
    let known_to_plugin: HashSet<_> = object
        .history
        .object_changes(entry.object())
        .flat_map(plugin_contents)
        .collect();
    let mut contents = Vec::new();
    if let Entry::Change(change) = entry {
        for content in contents_of(change) {
            contents.push(if known_to_plugin.contains(&content) {
                ContentOrigin::Own
            } else {
                content_origin(connection, entry.author(), content).await?
            });
        }
    }
    let access = match entry.project(&object.history) {
        Some(project) => access_to(connection, project, entry.author()).await?,
        None => ProjectAccess::GENERAL,
    };
    let known = Known {
        contents: &contents,
        access,
        // Dafür müsste die Datenbank warten, bis die Datei gelesen ist. Der Aufrufer
        // prüft das vorher.
        is_genuine: false,
        is_shared: is_file && is_shared_with(connection, entry.object(), entry.author()).await?,
        is_recipient_deleted: is_recipient_deleted(connection, entry).await?,
        history: &object.history,
        decisions: &object.decisions,
        may_resolve: &object.may_resolve,
        latest: latest_timestamp(connection).await?,
    };
    let accepted = match judge(known) {
        Ok(accepted) => accepted,
        Err(error) => return Ok(Err(error)),
    };
    let place = Place {
        term,
        number: last_number(connection).await? + 1,
    };
    let written_at = accepted.written_at.time();
    let confirmation = Confirmation {
        server_signature: sign(&accepted, device_signature, place),
        accepted,
        device_signature: device_signature.clone(),
        place,
    };
    store_confirmation(connection, &confirmation).await?;
    if let Entry::Change(change) = entry
        && !is_file
        && is_file_change(change)
    {
        share_with_author(connection, change.object, change.author).await?;
    }
    let creates_project = object.history.iter().next().is_none()
        && Area::of(entry.object()) == Area::Projects
        && entry.object() == Project::object(entry.object().project);
    if creates_project && owns(entry.author()) {
        let project = entry.object().project;
        add_creator(connection, project, entry.author(), written_at).await?;
    }
    Ok(Ok(confirmation))
}

async fn is_withheld(
    connection: &mut SqliteConnection,
    digest: [u8; 32],
) -> Result<bool, StoreError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM withheld_confirmations WHERE entry = ?)";
    Ok(sqlx::query_scalar(sql)
        .bind(digest.to_vec())
        .fetch_one(connection)
        .await?)
}

async fn is_id_taken(connection: &mut SqliteConnection, id: Id) -> Result<bool, StoreError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM changes WHERE id = ?)")
            .bind(id_blob(id))
            .fetch_one(connection)
            .await?,
    )
}

pub(crate) async fn last_number(connection: &mut SqliteConnection) -> Result<u64, StoreError> {
    let last: Option<i64> = sqlx::query_scalar("SELECT max(number) FROM confirmations")
        .fetch_one(connection)
        .await?;
    Ok(last.map_or(0, from_sql))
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
    let forget_former = match change {
        Some(_) => "DELETE FROM former_confirmations WHERE change = ?",
        None => "DELETE FROM former_confirmations WHERE decision = ?",
    };
    for sql in [forget_refusal, forget_former] {
        sqlx::query(sql).bind(row).execute(&mut *connection).await?;
    }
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
         FROM decisions LEFT JOIN all_confirmations ON decision = decisions.number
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
        "SELECT changes.number, id
         FROM changes JOIN all_confirmations ON change = changes.number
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
        hidden_bookings: load_hidden_bookings(connection).await?,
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
pub async fn load_object(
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

pub(crate) async fn read_confirmation(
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

pub(crate) fn read_refusal(row: &SqliteRow, table: &'static str) -> Result<Refusal, StoreError> {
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
pub(crate) const fn to_sql(number: u64) -> i64 {
    number.cast_signed()
}

pub(crate) const fn from_sql(number: i64) -> u64 {
    number.cast_unsigned()
}
