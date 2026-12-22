//! Was der Abgleich mit dem Hauptserver im Browser speichert. Den Ablauf
//! beschreibt `docs/ABGLEICH.md`.
//!
//! Mehrere Tabs dürfen gleichzeitig abgleichen. Jede Methode prüft deshalb in
//! derselben Transaktion, in der sie schreibt, was inzwischen gespeichert ist.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    fmt,
};

use ep_core::{Change, Confirmation, Entry as SyncEntry, Id, Place, Refusal, Signature, Term};
use ep_sync::{LastKnown, PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;
use web_sys::IdbTransaction;

use crate::{
    StoreError, WebStore,
    database::{self, CHANGES, DECISIONS, SETTINGS},
    encoding::{DecisionEntry, Entry, SyncState, decode, decode_decision, encode, encode_decision},
    store::{AUTHOR, KEY, MAY_RESOLVE, NAMES, device_id, put_setting, read_rows, setting},
};

/// Der Hauptserver, dem dieser Browser vertraut.
const SERVER: &str = "server";
/// Die letzte gespeicherte Bestätigung.
const LAST: &str = "last_confirmation";
/// Steht da, wenn der Abgleich schon einmal von vorn begonnen hat. Dann können
/// auch fremde Einträge schon da sein, ohne bestätigt zu sein.
const RESTARTED: &str = "restarted";

/// Womit sich dieser Browser beim Hauptserver meldet.
#[derive(Clone, Debug)]
pub struct Identity {
    pub key: SecretKey,
    /// Fehlt vor dem ersten Abgleich.
    pub server: Option<TrustedServer>,
    pub last: Option<LastKnown>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrustedServer {
    pub key: PublicKey,
    pub term: Term,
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
                server: setting(transaction, SERVER, parse_server).await?,
                last: setting(transaction, LAST, parse_last).await?,
            })
        })
        .await
    }

    pub async fn trust_server(&self, server: TrustedServer) -> Result<(), StoreError> {
        let text = to_json(&StoredServer {
            key: to_hex(&server.key.to_bytes()),
            term: server.term.into(),
        });
        self.update(async |transaction| put_setting(transaction, SERVER, &text).await)
            .await
    }

    /// Vertraut beim nächsten Verbinden einem anderen Hauptserver. Nur aufrufen,
    /// wenn die Person das ausdrücklich bestätigt.
    pub async fn forget_server(&self) -> Result<(), StoreError> {
        self.update(async |transaction| remove_setting(transaction, SERVER).await)
            .await
    }

    /// Merkt sich, was der Server über Personen sagt. Liefert, ob das neu war.
    pub async fn save_people(
        &self,
        may_resolve: bool,
        names: &BTreeMap<Id, String>,
    ) -> Result<bool, StoreError> {
        let names: BTreeMap<String, &String> = names
            .iter()
            .map(|(id, name)| (id.to_string(), name))
            .collect();
        let settings = [
            (MAY_RESOLVE, may_resolve.to_string()),
            (NAMES, to_json(&names)),
        ];
        let has_changed = self
            .update(async |transaction| {
                let mut has_changed = false;
                for (name, value) in &settings {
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

    /// Nimmt Einträge endgültig aus dem Postausgang, ohne sie zu löschen.
    pub async fn refuse(&self, refused: &[(SyncEntry, Refusal)]) -> Result<(), StoreError> {
        self.update(async |transaction| {
            let mut rows = Rows::read(transaction).await?;
            for (entry, refusal) in refused {
                // Eine Bestätigung wiegt schwerer.
                if let Some(mut row) = rows.take(entry).filter(|row| !row.is_confirmed()) {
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

    /// Beginnt mit dem Hauptserver von vorn.
    ///
    /// Nötig, wenn er Einträge nicht mehr kennt, die er schon bestätigt hatte,
    /// etwa nach dem Einspielen eines Backups. Alles kommt in seiner
    /// ursprünglichen Fassung zurück in den Postausgang. Gelöscht wird nichts.
    pub async fn forget_confirmations(&self) -> Result<(), StoreError> {
        self.update(async |transaction| {
            let rows = Rows::read(transaction).await?;
            for mut row in rows.into_all().filter(Row::is_confirmed) {
                row.unconfirm();
                row.save(transaction).await?;
            }
            remove_setting(transaction, LAST).await?;
            put_setting(transaction, RESTARTED, "true").await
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
    let mut rows = None;
    for confirmation in confirmations {
        let number = confirmation.place.number;
        let original = confirmation.accepted.original();
        let is_own = original.timestamp().device() == device;
        if number > last_number + 1 {
            return Err(SyncError::Gap);
        }
        let is_new = number > last_number;
        if !is_new && !is_own {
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
            put_setting(transaction, LAST, &to_json(&StoredLast::from(confirmation))).await?;
        }
    }
    Ok(())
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
    fn confirmed(confirmation: &Confirmation) -> Self {
        let accepted = &confirmation.accepted;
        let is_changed = accepted.written_at != accepted.entry.timestamp();
        let state = SyncState {
            written_at: is_changed.then_some(accepted.written_at),
            refusal: None,
        };
        let content = match &accepted.entry {
            SyncEntry::Change(content) => RowContent::Change(Entry {
                change: Change {
                    content: content.clone(),
                    signature: Some(confirmation.device_signature.clone()),
                },
                confirmed: true,
                may_resolve: accepted.may_resolve,
                state,
            }),
            SyncEntry::Decision(decision) => RowContent::Decision(DecisionEntry {
                decision: decision.clone(),
                confirmed: true,
                state,
            }),
        };
        Self { key: None, content }
    }

    /// Der Eintrag, wie ihn das Gerät geschrieben hat.
    fn original(&self) -> SyncEntry {
        let (entry, state) = match &self.content {
            RowContent::Change(entry) => {
                (SyncEntry::Change(entry.change.content.clone()), entry.state)
            }
            RowContent::Decision(entry) => {
                (SyncEntry::Decision(entry.decision.clone()), entry.state)
            }
        };
        let written_at = state.written_at.unwrap_or(entry.timestamp());
        entry.with_timestamp(written_at)
    }

    fn is_confirmed(&self) -> bool {
        match &self.content {
            RowContent::Change(entry) => entry.confirmed,
            RowContent::Decision(entry) => entry.confirmed,
        }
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
            }
            (RowContent::Decision(entry), SyncEntry::Decision(decision)) => {
                entry.decision = decision;
                entry.confirmed = false;
            }
            _ => unreachable!("`original` behält die Art des Eintrags"),
        }
        *self.state_mut() = SyncState::default();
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

fn parse_server(text: &str) -> Option<TrustedServer> {
    let stored: StoredServer = serde_json::from_str(text).ok()?;
    Some(TrustedServer {
        key: PublicKey::from_bytes(&parse_hex(&stored.key)?)?,
        term: stored.term.into(),
    })
}

#[derive(Serialize, Deserialize)]
struct StoredLast {
    term: StoredTerm,
    number: u64,
    signature: String,
}

impl From<&Confirmation> for StoredLast {
    fn from(confirmation: &Confirmation) -> Self {
        Self {
            term: confirmation.place.term.into(),
            number: confirmation.place.number,
            signature: to_hex(confirmation.server_signature.as_bytes()),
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
