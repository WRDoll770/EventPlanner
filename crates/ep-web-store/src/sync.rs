//! Was der Abgleich mit dem Hauptserver im Browser speichert. Den Ablauf
//! beschreibt `docs/ABGLEICH.md`.
//!
//! Mehrere Tabs dürfen gleichzeitig abgleichen. Jede Methode prüft deshalb in
//! derselben Transaktion, in der sie schreibt, was inzwischen gespeichert ist.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    error::Error,
    fmt,
};

use ep_core::{
    Accepted, Change, Confirmation, Entry as SyncEntry, HiddenBooking, Id, Place, Refusal,
    Signature, Term,
};
use ep_json::{
    Absence, DecisionEntry, Entry, ServerReceipt, SyncState, decode, decode_decision, encode,
    encode_decision,
};
use ep_sync::{
    EntryDigest, KnownServers, LastKnown, PublicKey, SecretKey, Withheld, hidden_bookings_to_json,
    lists_from_json, lists_to_json,
};
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;
use web_sys::IdbTransaction;

use crate::{
    StoreError, WebStore,
    database::{self, CHANGES, DECISIONS, SETTINGS},
    store::{
        ABSENT, AUTHOR, HIDDEN_BOOKINGS, KEY, MAY_RESOLVE, NAMES, RESOLVES_IN, device_id,
        put_setting, read_rows, setting,
    },
};

/// Der Hauptserver, dem dieser Browser vertraut.
const SERVER: &str = "server";
/// Alle geprüften Serverlisten.
const SERVER_LISTS: &str = "server_lists";
/// Der letzte bekannte Platz in der Reihenfolge des Hauptservers.
const LAST: &str = "last_confirmation";
/// Kennung des Hauptservers für den Stand, zu dem [`LAST`] gehört.
const DATA_STATE: &str = "data_state";
/// Nummern der Plätze, deren Eintrag die Person nicht sehen darf.
const WITHHELD: &str = "withheld";
/// Steht da, wenn der Abgleich schon einmal von vorn begonnen hat oder Server 2
/// eingesprungen ist. Dann können auch fremde Einträge schon da sein, ohne bestätigt
/// zu sein.
const RESTARTED: &str = "restarted";

/// Womit sich dieser Browser beim Hauptserver meldet.
#[derive(Clone, Debug)]
pub struct Identity {
    pub key: SecretKey,
    pub known: KnownServers,
    pub last: Option<LastKnown>,
    /// Kennung des Servers für den Stand, zu dem `last` gehört.
    pub data_state: Option<Id>,
    /// Nummern aller Plätze aus [`WebStore::withhold`].
    pub withheld: BTreeSet<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    Store(StoreError),
    /// Vor dieser Bestätigung fehlen andere. Dann muss der Abgleich neu
    /// verbinden und nach dem Fehlenden fragen.
    Gap,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => error.fmt(f),
            Self::Gap => f.write_str("Es fehlen Bestätigungen"),
        }
    }
}

impl Error for SyncError {}

impl From<StoreError> for SyncError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<JsValue> for SyncError {
    fn from(error: JsValue) -> Self {
        Self::Store(error.into())
    }
}

/// Die Kennung der Person ist der Schlüssel.
fn people_text<T: Serialize>(people: &BTreeMap<Id, T>) -> String {
    let people: BTreeMap<String, &T> = people
        .iter()
        .map(|(id, value)| (id.to_string(), value))
        .collect();
    to_json(&people)
}

impl WebStore {
    /// Liest alles für den Beginn einer Verbindung.
    pub async fn identity(&self) -> Result<Identity, StoreError> {
        self.update(async |transaction| {
            device_id(transaction).await?;
            let key = setting(transaction, KEY, parse_hex).await?;
            let key = key.ok_or_else(|| {
                StoreError::Browser("Der Schlüssel dieses Browsers fehlt".to_owned())
            })?;
            Ok(Identity {
                key: SecretKey::from_bytes(&key),
                known: read_known_servers(transaction).await?,
                last: setting(transaction, LAST, parse_last).await?,
                data_state: setting(transaction, DATA_STATE, |text| text.parse().ok()).await?,
                withheld: read_withheld(transaction).await?,
            })
        })
        .await
    }

    /// Speichert, welchen Hauptservern dieser Browser vertraut. `new` muss aus `seen`
    /// entstanden und geprüft sein, siehe [`KnownServers::accept`].
    ///
    /// Hat ein anderer Tab inzwischen etwas anderes gespeichert, geschieht nichts und
    /// das Ergebnis ist [`SyncError::Gap`].
    pub async fn save_known_servers(
        &self,
        seen: &KnownServers,
        new: &KnownServers,
    ) -> Result<(), SyncError> {
        self.update(async |transaction| {
            if read_known_servers(transaction).await? != *seen {
                return Err(SyncError::Gap);
            }
            if let Some((key, term)) = new.last {
                let server = StoredServer {
                    key: to_hex(&key.to_bytes()),
                    term: term.into(),
                };
                put_setting(transaction, SERVER, &to_json(&server)).await?;
            }
            put_setting(transaction, SERVER_LISTS, &lists_to_json(&new.lists)).await?;
            Ok(())
        })
        .await
    }

    /// Vertraut beim nächsten Verbinden einem anderen Hauptserver. Nur aufrufen,
    /// wenn die Person das ausdrücklich bestätigt.
    pub async fn forget_server(&self) -> Result<(), StoreError> {
        self.update(async |transaction| {
            remove_setting(transaction, SERVER).await?;
            remove_setting(transaction, SERVER_LISTS).await
        })
        .await
    }

    /// Merkt sich, was der Server über Personen sagt. Liefert, ob das neu war.
    pub async fn save_people(
        &self,
        may_resolve: bool,
        resolves_in: &BTreeMap<String, bool>,
        names: &BTreeMap<Id, String>,
        absent: &BTreeMap<Id, Absence>,
    ) -> Result<bool, StoreError> {
        let settings = [
            (MAY_RESOLVE, may_resolve.to_string()),
            (RESOLVES_IN, to_json(resolves_in)),
            (NAMES, people_text(names)),
            (ABSENT, people_text(absent)),
        ];
        self.save_settings(&settings).await
    }

    /// Ersetzt alles, was dieser Browser über Material in verborgenen Projekten weiß.
    /// Liefert, ob das neu war.
    pub async fn save_hidden_bookings(
        &self,
        bookings: &[HiddenBooking],
    ) -> Result<bool, StoreError> {
        self.save_settings(&[(HIDDEN_BOOKINGS, hidden_bookings_to_json(bookings))])
            .await
    }

    /// Speichert diese Angaben zusammen und sagt den anderen Tabs Bescheid, wenn
    /// etwas davon neu war.
    async fn save_settings(&self, settings: &[(&str, String)]) -> Result<bool, StoreError> {
        let has_changed = self
            .update(async |transaction| {
                let mut has_changed = false;
                for (name, value) in settings {
                    let stored = setting(transaction, name, |text| Some(text.to_owned())).await?;
                    if stored.as_ref() != Some(value) {
                        put_setting(transaction, name, value).await?;
                        has_changed = true;
                    }
                }
                Ok::<_, StoreError>(has_changed)
            })
            .await?;
        if has_changed {
            self.tell_other_tabs();
        }
        Ok(has_changed)
    }

    /// Der Postausgang des Kontos in der Reihenfolge, in der die Einträge
    /// entstanden sind.
    pub async fn outgoing(&self, device: Id) -> Result<Vec<SyncEntry>, StoreError> {
        let transaction = self.begin_read()?;
        let author: Option<Id> = setting(&transaction, AUTHOR, |text| text.parse().ok()).await?;
        let changes = read_rows(&transaction, CHANGES, decode).await?;
        let decisions = read_rows(&transaction, DECISIONS, decode_decision).await?;
        let changes = changes
            .into_iter()
            .filter(|(_, entry)| !entry.confirmed && entry.state.refusal.is_none())
            .map(|(_, entry)| SyncEntry::Change(entry.change.content));
        let decisions = decisions
            .into_iter()
            .filter(|(_, entry)| !entry.confirmed && entry.state.refusal.is_none())
            .map(|(_, entry)| SyncEntry::Decision(entry.decision));
        let mut entries: Vec<SyncEntry> = changes
            .chain(decisions)
            .filter(|entry| entry.timestamp().device() == device && Some(entry.author()) == author)
            .collect();
        // Eine Entscheidung muss nach den Änderungen ankommen, zwischen denen sie
        // wählt, und vor allem, was auf ihr aufbaut.
        entries.sort_by_key(SyncEntry::timestamp);
        Ok(entries)
    }

    /// Übernimmt endgültige Bestätigungen in ihrer Reihenfolge, alle oder keine.
    /// Die Unterschriften müssen vorher geprüft sein.
    pub async fn confirm(&self, confirmations: &[Confirmation]) -> Result<(), SyncError> {
        self.update(async |transaction| confirm_in(transaction, confirmations).await)
            .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Speichert fremde Änderungen, die Server 2 nur vorläufig bestätigt hat. Sie
    /// zählen schon zum Stand, gelten aber noch nicht als gesichert.
    pub async fn save_provisional(&self, changes: Vec<Change>) -> Result<(), StoreError> {
        self.update(async |transaction| {
            let mut rows = Rows::read(transaction).await?;
            for change in changes {
                if rows
                    .take(&SyncEntry::Change(change.content.clone()))
                    .is_some()
                {
                    continue;
                }
                Row::unconfirmed(change).save(transaction).await?;
            }
            // Die endgültige Bestätigung muss diese Zeilen wiederfinden.
            put_setting(transaction, RESTARTED, "true").await
        })
        .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Fremde Änderungen, die Server 1 noch nicht bestätigt hat. `device` ist dieses
    /// Gerät.
    pub async fn foreign_unconfirmed(&self, device: Id) -> Result<Vec<EntryDigest>, StoreError> {
        let transaction = self.begin_read()?;
        let is_restarted = setting(&transaction, RESTARTED, |text| text.parse().ok()).await?;
        if is_restarted != Some(true) {
            // Fremdes ist dann nur bestätigt da.
            return Ok(Vec::new());
        }
        let rows = Rows::read(&transaction).await?.into_all();
        let foreign = rows.filter(|row| row.is_foreign_unconfirmed(device));
        Ok(foreign
            .map(|row| EntryDigest::of(&row.original()))
            .collect())
    }

    /// Löscht fremde Änderungen, die Server 1 abgelehnt hat. Bestätigtes bleibt.
    ///
    /// Eigene behält [`Self::refuse`] mit dem Grund, damit die Person davon erfährt.
    pub async fn remove_refused_foreign(
        &self,
        device: Id,
        refused: &HashSet<EntryDigest>,
    ) -> Result<(), StoreError> {
        self.update(async |transaction| {
            for row in Rows::read(transaction).await?.into_all() {
                if row.is_foreign_unconfirmed(device)
                    && refused.contains(&EntryDigest::of(&row.original()))
                {
                    row.delete(transaction).await?;
                }
            }
            Ok::<_, StoreError>(())
        })
        .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Nimmt Einträge endgültig aus dem Postausgang, ohne sie zu löschen.
    pub async fn refuse(&self, refused: &[(SyncEntry, Refusal)]) -> Result<(), StoreError> {
        self.update(async |transaction| {
            let mut rows = Rows::read(transaction).await?;
            for (entry, refusal) in refused {
                // Eine Bestätigung wiegt schwerer, eine frühere aber nicht.
                let row = rows.take(entry);
                let row = row.filter(|row| !row.is_confirmed() || row.returning().is_some());
                if let Some(mut row) = row {
                    row.unconfirm();
                    row.state_mut().refusal = Some(*refusal);
                    row.save(transaction).await?;
                }
            }
            Ok::<_, StoreError>(())
        })
        .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Löscht abgelehnte Änderungen. Nur auf Wunsch der Person aufrufen.
    pub async fn discard_refused(&self, changes: &[Id]) -> Result<(), StoreError> {
        self.update(async |transaction| {
            let store = transaction.object_store(CHANGES)?;
            for (key, entry) in read_rows(transaction, CHANGES, decode).await? {
                let is_refused = entry.state.refusal.is_some() && !entry.confirmed;
                if is_refused && changes.contains(&entry.change.content.id) {
                    database::finished(&store.delete(&key)?).await?;
                }
            }
            Ok::<_, StoreError>(())
        })
        .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Merkt sich Plätze, deren Einträge die Person nicht sehen darf, und löscht
    /// hier, was davon da ist.
    ///
    /// Die Unterschriften müssen vorher geprüft sein. `was_in_flight` sagt, ob
    /// ein Eintrag davon gerade an den Server unterwegs war.
    pub async fn withhold(
        &self,
        places: &[Withheld],
        was_in_flight: bool,
    ) -> Result<(), SyncError> {
        self.update(async |transaction| withhold_in(transaction, places, was_in_flight).await)
            .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Merkt sich die Kennung des Hauptservers, wenn er den Stand hier kennt.
    pub async fn follow_data_state(&self, id: Id) -> Result<(), StoreError> {
        self.update(async |transaction| put_setting(transaction, DATA_STATE, &id.to_string()).await)
            .await
    }

    /// Beginnt mit dem Hauptserver von vorn.
    ///
    /// Nötig, wenn er Einträge nicht mehr kennt, die er schon bestätigt hatte,
    /// etwa nach dem Einspielen eines Backups. Gelöscht wird nichts. `data_state`
    /// ist seine neue Kennung. Alles Bestätigte steht danach in
    /// [`Self::former_confirmations`].
    ///
    /// Ein älterer Server nennt keine Kennung und nimmt frühere Bestätigungen
    /// nicht zurück. Dann kommt alles in seiner ursprünglichen Fassung in den
    /// Postausgang, ebenso Einträge, zu denen hier keine Bestätigung steht.
    ///
    /// Hat ein anderer Tab seit `seen` schon weiter abgeglichen, geschieht nichts
    /// und das Ergebnis ist [`SyncError::Gap`].
    pub async fn start_over(
        &self,
        seen: &Identity,
        data_state: Option<Id>,
    ) -> Result<(), SyncError> {
        self.update(async |transaction| {
            let last = setting(transaction, LAST, parse_last).await?;
            let stored = setting(transaction, DATA_STATE, |text| text.parse().ok()).await?;
            if last != seen.last || stored != seen.data_state {
                return Err(SyncError::Gap);
            }
            let rows: Vec<_> = Rows::read(transaction).await?.into_all().collect();
            let earlier = rows.iter().filter_map(Row::returning).max();
            let round = earlier.map_or(0, |round| round.saturating_add(1));
            for mut row in rows.into_iter().filter(Row::is_confirmed) {
                match row.receipt_mut() {
                    // Was von einem früheren Neubeginn übrig ist, behält seinen Platz.
                    Some(receipt) if data_state.is_some() => {
                        receipt.returning.get_or_insert(round);
                    }
                    _ => row.unconfirm(),
                }
                row.save(transaction).await?;
            }
            match data_state {
                Some(id) => put_setting(transaction, DATA_STATE, &id.to_string()).await?,
                None => remove_setting(transaction, DATA_STATE).await?,
            }
            remove_setting(transaction, LAST).await?;
            remove_setting(transaction, WITHHELD).await?;
            put_setting(transaction, RESTARTED, "true").await?;
            Ok(())
        })
        .await?;
        self.tell_other_tabs();
        Ok(())
    }

    /// Bestätigungen aus der Zeit vor dem letzten Neubeginn, zu denen der
    /// Hauptserver sich noch nicht wieder geäußert hat.
    ///
    /// Sie stehen in der Reihenfolge, in der er sie wieder aufnehmen kann.
    pub async fn former_confirmations(&self) -> Result<Vec<Confirmation>, StoreError> {
        let rows = Rows::read(&self.begin_read()?).await?;
        let mut former: Vec<_> = rows
            .into_all()
            .filter_map(|row| Some((row.returning()?, row.confirmation()?)))
            .collect();
        former.sort_by_key(|(round, confirmation)| (*round, confirmation.place.number));
        Ok(former
            .into_iter()
            .map(|(_, confirmation)| confirmation)
            .collect())
    }

    /// Behandelt Einträge so, als wären sie nie bestätigt worden.
    ///
    /// Nötig, wenn der Hauptserver ihre frühere Bestätigung nicht anerkennen
    /// kann, weil ein anderer sie unterschrieben hat. Eigene liegen danach wieder
    /// im Postausgang.
    pub async fn drop_former(&self, former: &[Confirmation]) -> Result<(), StoreError> {
        self.update(async |transaction| {
            let mut rows = Rows::read(transaction).await?;
            for former in former {
                let row = rows.take(&former.accepted.original());
                if let Some(mut row) = row.filter(|row| row.returning().is_some()) {
                    row.unconfirm();
                    row.save(transaction).await?;
                }
            }
            Ok::<_, StoreError>(())
        })
        .await?;
        self.tell_other_tabs();
        Ok(())
    }
}

async fn confirm_in(
    transaction: &IdbTransaction,
    confirmations: &[Confirmation],
) -> Result<(), SyncError> {
    let device = device_id(transaction).await?;
    let last = setting(transaction, LAST, parse_last).await?;
    let mut last_number = last.map_or(0, |last| last.place.number);
    // Fremdes ist ohne Neubeginn sicher noch nicht da. Beim ersten Abgleich
    // erspart das, für jede Nachricht alles zu lesen.
    let is_restarted = setting(transaction, RESTARTED, |text| text.parse().ok()).await?;
    let is_restarted: bool = is_restarted.unwrap_or(false);
    let mut withheld = read_withheld(transaction).await?;
    let mut has_revealed = false;
    let mut rows = None;
    for confirmation in confirmations {
        let number = confirmation.place.number;
        let original = confirmation.accepted.original();
        let is_own = original.timestamp().device() == device;
        if number > last_number + 1 {
            return Err(SyncError::Gap);
        }
        let is_new = number > last_number;
        let is_revealed = withheld.remove(&number);
        has_revealed |= is_revealed;
        if !is_new && !is_own && !is_revealed {
            // Hat schon ein anderer Tab gespeichert.
            continue;
        }
        let mut row = Row::confirmed(confirmation);
        if is_own || is_restarted {
            if rows.is_none() {
                rows = Some(Rows::read(transaction).await?);
            }
            let stored = rows.as_mut().and_then(|rows| rows.take(&original));
            row.key = stored.and_then(|stored| stored.key);
        }
        row.save(transaction).await?;
        if is_new {
            last_number = number;
            let last = StoredLast::new(confirmation.place, &confirmation.server_signature);
            put_setting(transaction, LAST, &to_json(&last)).await?;
        }
    }
    if has_revealed {
        put_setting(transaction, WITHHELD, &to_json(&withheld)).await?;
    }
    Ok(())
}

async fn withhold_in(
    transaction: &IdbTransaction,
    places: &[Withheld],
    was_in_flight: bool,
) -> Result<(), SyncError> {
    let last = setting(transaction, LAST, parse_last).await?;
    let mut last_number = last.map_or(0, |last| last.place.number);
    let is_restarted = setting(transaction, RESTARTED, |text| text.parse().ok()).await?;
    let is_restarted: bool = is_restarted.unwrap_or(false);
    let mut withheld = read_withheld(transaction).await?;
    // Meistens hatte der Browser diese Einträge nie. Dann muss er nichts suchen.
    let mut may_be_stored = is_restarted || was_in_flight;
    for place in places {
        let number = place.place.number;
        if number > last_number + 1 {
            return Err(SyncError::Gap);
        }
        let is_new = number > last_number;
        may_be_stored |= withheld.insert(number) && !is_new;
        if is_new {
            last_number = number;
            let last = StoredLast::new(place.place, &place.confirmation);
            put_setting(transaction, LAST, &to_json(&last)).await?;
        }
    }
    put_setting(transaction, WITHHELD, &to_json(&withheld)).await?;
    if !may_be_stored {
        return Ok(());
    }
    let numbers: HashSet<u64> = places.iter().map(|place| place.place.number).collect();
    let digests: HashSet<EntryDigest> = places.iter().map(|place| place.entry).collect();
    for row in Rows::read(transaction).await?.into_all() {
        let is_withheld = match row.confirmed_number() {
            Some(number) => numbers.contains(&number),
            None => digests.contains(&EntryDigest::of(&row.original())),
        };
        if is_withheld {
            row.delete(transaction).await?;
        }
    }
    Ok(())
}

async fn read_withheld(transaction: &IdbTransaction) -> Result<BTreeSet<u64>, StoreError> {
    let numbers = setting(transaction, WITHHELD, |text| {
        serde_json::from_str(text).ok()
    })
    .await?;
    Ok(numbers.unwrap_or_default())
}

/// Eine Zeile aus [`CHANGES`] oder [`DECISIONS`].
struct Row {
    /// Fehlt, solange die Zeile nicht gespeichert ist.
    key: Option<JsValue>,
    content: RowContent,
}

enum RowContent {
    Change(Entry),
    Decision(DecisionEntry),
}

impl Row {
    fn unconfirmed(change: Change) -> Self {
        Self {
            key: None,
            content: RowContent::Change(Entry {
                change,
                confirmed: false,
                may_resolve: false,
                state: SyncState::default(),
                receipt: None,
            }),
        }
    }

    fn confirmed(confirmation: &Confirmation) -> Self {
        let accepted = &confirmation.accepted;
        let is_changed = accepted.written_at != accepted.entry.timestamp();
        let state = SyncState {
            written_at: is_changed.then_some(accepted.written_at),
            refusal: None,
        };
        let signature = Some(confirmation.device_signature.clone());
        let may_resolve = accepted.may_resolve;
        let receipt = Some(ServerReceipt {
            place: confirmation.place,
            signature: confirmation.server_signature.clone(),
            returning: None,
        });
        let content = match &accepted.entry {
            SyncEntry::Change(content) => RowContent::Change(Entry {
                change: Change {
                    content: content.clone(),
                    signature,
                },
                confirmed: true,
                may_resolve,
                state,
                receipt,
            }),
            SyncEntry::Decision(decision) => RowContent::Decision(DecisionEntry {
                decision: decision.clone(),
                confirmed: true,
                state,
                signature,
                may_resolve,
                receipt,
            }),
        };
        Self { key: None, content }
    }

    /// Die Umkehrung von [`Self::confirmed`]. `None`, wenn etwas dafür fehlt.
    fn confirmation(&self) -> Option<Confirmation> {
        let (entry, state) = self.entry();
        let (signature, may_resolve, receipt) = match &self.content {
            RowContent::Change(entry) => {
                (&entry.change.signature, entry.may_resolve, &entry.receipt)
            }
            RowContent::Decision(entry) => (&entry.signature, entry.may_resolve, &entry.receipt),
        };
        let receipt = receipt.as_ref()?;
        Some(Confirmation {
            accepted: Accepted {
                written_at: state.written_at.unwrap_or(entry.timestamp()),
                entry,
                may_resolve,
            },
            device_signature: signature.clone()?,
            place: receipt.place,
            server_signature: receipt.signature.clone(),
        })
    }

    fn entry(&self) -> (SyncEntry, SyncState) {
        match &self.content {
            RowContent::Change(entry) => {
                (SyncEntry::Change(entry.change.content.clone()), entry.state)
            }
            RowContent::Decision(entry) => {
                (SyncEntry::Decision(entry.decision.clone()), entry.state)
            }
        }
    }

    /// Der Eintrag, wie ihn das Gerät geschrieben hat.
    fn original(&self) -> SyncEntry {
        let (entry, state) = self.entry();
        let written_at = state.written_at.unwrap_or(entry.timestamp());
        entry.with_timestamp(written_at)
    }

    /// Siehe [`ServerReceipt::returning`].
    fn returning(&self) -> Option<u32> {
        match &self.content {
            RowContent::Change(entry) => entry.receipt.as_ref()?.returning,
            RowContent::Decision(entry) => entry.receipt.as_ref()?.returning,
        }
    }

    /// Der Platz, solange die Bestätigung gilt und nicht aus der Zeit vor dem
    /// letzten Neubeginn stammt.
    fn confirmed_number(&self) -> Option<u64> {
        let receipt = match &self.content {
            RowContent::Change(entry) => entry.receipt.as_ref()?,
            RowContent::Decision(entry) => entry.receipt.as_ref()?,
        };
        receipt.returning.is_none().then_some(receipt.place.number)
    }

    fn receipt_mut(&mut self) -> Option<&mut ServerReceipt> {
        match &mut self.content {
            RowContent::Change(entry) => entry.receipt.as_mut(),
            RowContent::Decision(entry) => entry.receipt.as_mut(),
        }
    }

    fn is_confirmed(&self) -> bool {
        match &self.content {
            RowContent::Change(entry) => entry.confirmed,
            RowContent::Decision(entry) => entry.confirmed,
        }
    }

    /// Eine Änderung eines anderen Geräts, die noch niemand endgültig bestätigt hat.
    fn is_foreign_unconfirmed(&self, device: Id) -> bool {
        let (entry, _) = self.entry();
        matches!(self.content, RowContent::Change(_))
            && !self.is_confirmed()
            && entry.timestamp().device() != device
    }

    fn state_mut(&mut self) -> &mut SyncState {
        match &mut self.content {
            RowContent::Change(entry) => &mut entry.state,
            RowContent::Decision(entry) => &mut entry.state,
        }
    }

    fn unconfirm(&mut self) {
        let original = self.original();
        match (&mut self.content, original) {
            (RowContent::Change(entry), SyncEntry::Change(content)) => {
                entry.change.content = content;
                entry.confirmed = false;
                entry.receipt = None;
            }
            (RowContent::Decision(entry), SyncEntry::Decision(decision)) => {
                entry.decision = decision;
                entry.confirmed = false;
                entry.receipt = None;
            }
            _ => unreachable!("`original` behält die Art des Eintrags"),
        }
        *self.state_mut() = SyncState::default();
    }

    async fn delete(self, transaction: &IdbTransaction) -> Result<(), StoreError> {
        let Some(key) = &self.key else { return Ok(()) };
        let store = match &self.content {
            RowContent::Change(_) => CHANGES,
            RowContent::Decision(_) => DECISIONS,
        };
        let request = transaction.object_store(store)?.delete(key)?;
        database::finished(&request).await?;
        Ok(())
    }

    async fn save(self, transaction: &IdbTransaction) -> Result<(), StoreError> {
        let (store, text) = match &self.content {
            RowContent::Change(entry) => (CHANGES, encode(entry)),
            RowContent::Decision(entry) => (DECISIONS, encode_decision(entry)),
        };
        let store = transaction.object_store(store)?;
        let request = match &self.key {
            Some(key) => store.put_with_key(&text.into(), key)?,
            None => store.add(&text.into())?,
        };
        database::finished(&request).await?;
        Ok(())
    }
}

/// Alle Zeilen, auffindbar über den ursprünglichen Eintrag.
struct Rows {
    changes: HashMap<Id, Vec<Row>>,
    decisions: Vec<Row>,
}

impl Rows {
    async fn read(transaction: &IdbTransaction) -> Result<Self, StoreError> {
        let mut changes: HashMap<Id, Vec<Row>> = HashMap::new();
        for (key, entry) in read_rows(transaction, CHANGES, decode).await? {
            let rows = changes.entry(entry.change.content.id).or_default();
            rows.push(Row {
                key: Some(key),
                content: RowContent::Change(entry),
            });
        }
        let decisions = read_rows(transaction, DECISIONS, decode_decision).await?;
        Ok(Self {
            changes,
            decisions: decisions
                .into_iter()
                .map(|(key, entry)| Row {
                    key: Some(key),
                    content: RowContent::Decision(entry),
                })
                .collect(),
        })
    }

    fn take(&mut self, wanted: &SyncEntry) -> Option<Row> {
        let rows = match wanted {
            SyncEntry::Change(content) => self.changes.get_mut(&content.id)?,
            SyncEntry::Decision(_) => &mut self.decisions,
        };
        let index = rows.iter().position(|row| row.original() == *wanted)?;
        Some(rows.swap_remove(index))
    }

    fn into_all(self) -> impl Iterator<Item = Row> {
        self.changes.into_values().flatten().chain(self.decisions)
    }
}

async fn remove_setting(transaction: &IdbTransaction, name: &str) -> Result<(), StoreError> {
    let request = transaction.object_store(SETTINGS)?.delete(&name.into())?;
    database::finished(&request).await?;
    Ok(())
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct StoredTerm {
    promotions: u32,
    revision: u32,
}

impl From<Term> for StoredTerm {
    fn from(term: Term) -> Self {
        Self {
            promotions: term.promotions,
            revision: term.revision,
        }
    }
}

impl From<StoredTerm> for Term {
    fn from(stored: StoredTerm) -> Self {
        Self {
            promotions: stored.promotions,
            revision: stored.revision,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredServer {
    key: String,
    term: StoredTerm,
}

async fn read_known_servers(transaction: &IdbTransaction) -> Result<KnownServers, StoreError> {
    let lists = setting(transaction, SERVER_LISTS, lists_from_json).await?;
    Ok(KnownServers {
        last: setting(transaction, SERVER, parse_server).await?,
        lists: lists.unwrap_or_default(),
    })
}

fn parse_server(text: &str) -> Option<(PublicKey, Term)> {
    let stored: StoredServer = serde_json::from_str(text).ok()?;
    let key = PublicKey::from_bytes(&parse_hex(&stored.key)?)?;
    Some((key, stored.term.into()))
}

#[derive(Serialize, Deserialize)]
struct StoredLast {
    term: StoredTerm,
    number: u64,
    signature: String,
}

impl StoredLast {
    fn new(place: Place, signature: &Signature) -> Self {
        Self {
            term: place.term.into(),
            number: place.number,
            signature: to_hex(signature.as_bytes()),
        }
    }
}

fn parse_last(text: &str) -> Option<LastKnown> {
    let stored: StoredLast = serde_json::from_str(text).ok()?;
    Some(LastKnown {
        place: Place {
            term: stored.term.into(),
            number: stored.number,
        },
        signature: Signature::from_bytes(parse_hex::<64>(&stored.signature)?),
    })
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("nur Texte und Zahlen, das lässt sich immer schreiben")
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.is_ascii() {
        return None;
    }
    let mut bytes = [0; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use ep_core::{
        Action, ChangeContent, Choice, Decision, Field, ObjectRef, Scope, Timestamp, Value,
        WallTime,
    };

    use super::*;

    const OBJECT: ObjectRef = ObjectRef {
        project: Id::from_u128(1),
        object: Id::from_u128(2),
    };

    fn time(millis: u64) -> Timestamp {
        Timestamp::from_parts(WallTime::from_unix_millis(millis), 0, Id::from_u128(3))
    }

    fn change() -> SyncEntry {
        SyncEntry::Change(ChangeContent {
            timestamp: time(20),
            id: Id::from_u128(4),
            author: Id::from_u128(5),
            object: OBJECT,
            action: Action::Set {
                field: Field::new("name"),
                value: Value::Text("Gala".to_owned()),
            },
            seen: [Id::from_u128(6)].into(),
            seen_decisions: [Id::from_u128(7)].into(),
        })
    }

    fn decision() -> SyncEntry {
        SyncEntry::Decision(Decision {
            timestamp: time(20),
            author: Id::from_u128(5),
            choice: Choice {
                conflict: Id::from_u128(8),
                object: OBJECT,
                scope: Scope::Deletion,
                contenders: [Id::from_u128(9)].into(),
                keep: Id::from_u128(9),
            },
        })
    }

    fn confirmation(entry: SyncEntry, written_at: Timestamp) -> Confirmation {
        Confirmation {
            accepted: Accepted {
                entry,
                written_at,
                may_resolve: true,
            },
            device_signature: Signature::from_bytes(vec![1, 2]),
            place: Place {
                term: Term {
                    promotions: 1,
                    revision: 2,
                },
                number: 3,
            },
            server_signature: Signature::from_bytes(vec![4, 5]),
        }
    }

    /// Fehlte danach etwas, erkennte der Server seine Unterschrift nicht wieder.
    #[test]
    fn row_keeps_the_whole_confirmation() {
        for entry in [change(), decision()] {
            for written_at in [time(20), time(90)] {
                let confirmation = confirmation(entry.clone(), written_at);
                let mut row = Row::confirmed(&confirmation);
                assert!(row.is_confirmed());
                assert_eq!(row.returning(), None);
                assert_eq!(row.confirmed_number(), Some(3));
                assert_eq!(row.confirmation(), Some(confirmation.clone()));
                row.receipt_mut().unwrap().returning = Some(0);
                assert_eq!(row.confirmed_number(), None);
                assert_eq!(row.confirmation(), Some(confirmation.clone()));

                row.unconfirm();
                assert!(!row.is_confirmed());
                assert_eq!(row.confirmation(), None);
                assert_eq!(row.returning(), None);
                assert_eq!(row.entry().0, confirmation.accepted.original());
            }
        }
    }
}
