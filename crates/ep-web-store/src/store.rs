use std::{cell::Cell, collections::BTreeMap, convert::Infallible, rc::Rc};

use ep_core::{
    Action, Change, Choice, ClockOffset, Decision, History, Id, ObjectRef, Rejected, WallTime,
};
use ep_json::{
    Account, DecisionEntry, Entry, Snapshot, SyncState, decode, decode_decision, encode,
    encode_decision,
};
use ep_sync::{SecretKey, hidden_bookings_from_json};
use js_sys::Array;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{BroadcastChannel, IdbDatabase, IdbTransaction};

use crate::{
    StoreError,
    database::{self, CHANGES, DECISIONS, SETTINGS},
};

pub(crate) const DEVICE: &str = "device";
/// Der geheime Schlüssel, zu dem die Kennung [`DEVICE`] gehört.
pub(crate) const KEY: &str = "key";
pub(crate) const AUTHOR: &str = "author";
// Diese vier trägt der Abgleich ein. Ohne sie darf hier niemand
// entscheiden, und andere Personen haben keinen Namen.
pub(crate) const MAY_RESOLVE: &str = "may_resolve";
/// Projekte, in denen für dieses Recht etwas anderes gilt.
pub(crate) const RESOLVES_IN: &str = "resolves_in";
pub(crate) const NAMES: &str = "names";
/// Wer gesperrt oder gelöscht ist.
pub(crate) const ABSENT: &str = "absent";
/// Was Projekte brauchen, die die Person nicht lesen darf.
pub(crate) const HIDDEN_BOOKINGS: &str = "hidden_bookings";

/// Die Datenbank dieses Browsers.
#[derive(Clone, Debug)]
pub struct WebStore {
    pub(crate) database: IdbDatabase,
    /// Meldet anderen Tabs, dass sich etwas geändert hat.
    channel: BroadcastChannel,
    /// Abweichung der Uhr, gemessen beim letzten Verbinden.
    clock: Rc<Cell<Option<ClockOffset>>>,
}

impl WebStore {
    /// Jedes Konto hat seine eigene Datenbank. So sieht und sendet niemand die
    /// Änderungen einer anderen Person, die denselben Browser benutzt. `None`
    /// steht für das Arbeiten ohne Server.
    pub async fn open(account: Option<Id>) -> Result<Self, StoreError> {
        let name = match account {
            None => "event-planner".to_owned(),
            Some(account) => format!("event-planner-{account}"),
        };
        let database = database::open(&name).await?;
        if let Some(account) = account {
            let transaction = database::begin_write(&database)?;
            let committed = database::committed(&transaction);
            put_setting(&transaction, AUTHOR, &account.to_string()).await?;
            committed.await?;
        }
        Ok(Self {
            database,
            channel: BroadcastChannel::new(&name)?,
            clock: Rc::default(),
        })
    }

    pub async fn load(&self) -> Result<Snapshot, StoreError> {
        read(&database::begin_read(&self.database)?).await
    }

    /// Schreibt Aktionen und liefert den Stand danach.
    ///
    /// `plan` bekommt den geltenden Stand, auch mit Neuem aus anderen Tabs, und
    /// bestimmt die Aktionen. Bis alles gespeichert ist, kann kein anderer Tab
    /// dazwischenkommen. Es werden alle Aktionen gespeichert oder keine. Meldet
    /// `plan` einen Fehler, wird nichts geschrieben.
    pub async fn write<E>(
        &self,
        plan: impl FnOnce(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
    ) -> Result<Result<Snapshot, E>, StoreError> {
        self.change(async |transaction| write_in(transaction, self.now(), plan).await)
            .await
    }

    /// Speichert Antworten auf offene Fragen, alle oder keine.
    ///
    /// Das braucht das Recht „Konflikte entscheiden“, und jede Frage muss noch
    /// genau so offen sein. Endgültig prüft beides der Hauptserver.
    pub async fn decide(
        &self,
        choices: &[Choice],
    ) -> Result<Result<Snapshot, Rejected>, StoreError> {
        self.change(async |transaction| decide_in(transaction, self.now(), choices).await)
            .await
    }

    /// Entfernt eigene Entscheidungen, die nicht gelten, nachdem die Person den
    /// Grund gesehen hat. Alles andere bleibt.
    pub async fn discard_rejected(&self, decision: &Decision) -> Result<Snapshot, StoreError> {
        let result = self
            .change(async |transaction| {
                discard_in(transaction, decision)
                    .await
                    .map(Ok::<_, Infallible>)
            })
            .await?;
        Ok(match result {
            Ok(snapshot) => snapshot,
            Err(never) => match never {},
        })
    }

    /// Führt `work` ganz aus oder gar nicht und sagt danach den anderen Tabs
    /// Bescheid.
    async fn change<E>(
        &self,
        work: impl AsyncFnOnce(&IdbTransaction) -> Result<Result<Snapshot, E>, StoreError>,
    ) -> Result<Result<Snapshot, E>, StoreError> {
        let transaction = database::begin_write(&self.database)?;
        let committed = database::committed(&transaction);
        let result = work(&transaction).await;
        if !matches!(result, Ok(Ok(_))) {
            // Nach einem Fehler hat der Browser oft schon selbst abgebrochen.
            let _ = transaction.abort();
            return result;
        }
        committed.await?;
        self.tell_other_tabs();
        result
    }

    /// Wie [`Self::change`], aber ohne neuen Stand und ohne Bescheid.
    pub(crate) async fn update<T, E: From<StoreError>>(
        &self,
        work: impl AsyncFnOnce(&IdbTransaction) -> Result<T, E>,
    ) -> Result<T, E> {
        let transaction = database::begin_write(&self.database)?;
        let committed = database::committed(&transaction);
        let result = work(&transaction).await;
        if result.is_err() {
            let _ = transaction.abort();
            return result;
        }
        committed.await.map_err(StoreError::from)?;
        result
    }

    /// Nur ein Hinweis zum Neuladen. Gespeichert ist schon alles.
    pub(crate) fn tell_other_tabs(&self) {
        let _ = self.channel.post_message(&JsValue::NULL);
    }

    pub(crate) fn begin_read(&self) -> Result<IdbTransaction, StoreError> {
        database::begin_read(&self.database)
    }

    /// Neue Einträge bekommen ab jetzt möglichst die Zeit des Servers.
    pub fn set_clock(&self, clock: ClockOffset) {
        self.clock.set(Some(clock));
    }

    /// Die Uhrzeit für eigene Einträge.
    fn now(&self) -> WallTime {
        let local = local_time();
        self.clock.get().map_or(local, |clock| clock.correct(local))
    }

    /// Ruft `callback` auf, sobald ein anderer Tab etwas gespeichert hat.
    pub fn on_change_elsewhere(&self, callback: impl FnMut() + 'static) {
        let callback = Closure::<dyn FnMut()>::new(callback).into_js_value();
        self.channel.set_onmessage(Some(callback.unchecked_ref()));
    }
}

async fn write_in<E>(
    transaction: &IdbTransaction,
    now: WallTime,
    plan: impl FnOnce(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
) -> Result<Result<Snapshot, E>, StoreError> {
    let device = device_id(transaction).await?;
    let author = own_id(transaction, AUTHOR).await?;
    let mut snapshot = read(transaction).await?;
    snapshot.account.id = Some(author);
    let actions = match plan(&snapshot.current) {
        Ok(actions) => actions,
        Err(error) => return Ok(Err(error)),
    };
    let changes = transaction.object_store(CHANGES)?;
    for (object, action) in actions {
        let id = new_id()?;
        let content = snapshot
            .view(|view| view.next_change(id, now, device, author, object, action))
            .map_err(|error| StoreError::Browser(error.to_string()))?;
        let entry = Entry {
            change: Change {
                content,
                signature: None,
            },
            confirmed: false,
            may_resolve: false,
            state: SyncState::default(),
            receipt: None,
        };
        database::finished(&changes.add(&encode(&entry).into())?).await?;
        snapshot.add(entry);
    }
    snapshot.refresh();
    Ok(Ok(snapshot))
}

async fn decide_in(
    transaction: &IdbTransaction,
    now: WallTime,
    choices: &[Choice],
) -> Result<Result<Snapshot, Rejected>, StoreError> {
    let device = device_id(transaction).await?;
    let author = own_id(transaction, AUTHOR).await?;
    let mut snapshot = read(transaction).await?;
    let made = snapshot
        .decide(choices, now, device, author)
        .map_err(|error| StoreError::Browser(error.to_string()))?;
    let made = match made {
        Ok(made) => made,
        Err(rejected) => return Ok(Err(rejected)),
    };
    let decisions = transaction.object_store(DECISIONS)?;
    for decision in made {
        let entry = DecisionEntry {
            decision,
            confirmed: false,
            state: SyncState::default(),
            signature: None,
            may_resolve: false,
            receipt: None,
        };
        database::finished(&decisions.add(&encode_decision(&entry).into())?).await?;
        snapshot.add_decision(entry);
    }
    snapshot.refresh();
    Ok(Ok(snapshot))
}

async fn discard_in(
    transaction: &IdbTransaction,
    decision: &Decision,
) -> Result<Snapshot, StoreError> {
    let snapshot = read(transaction).await?;
    if !snapshot.rejected.iter().any(|(own, _)| own == decision) {
        return Ok(snapshot);
    }
    let decisions = transaction.object_store(DECISIONS)?;
    for (key, entry) in read_rows(transaction, DECISIONS, decode_decision).await? {
        if !entry.confirmed && entry.decision == *decision {
            database::finished(&decisions.delete(&key)?).await?;
        }
    }
    read(transaction).await
}

/// Die Uhr dieses Geräts, auch wenn sie falsch geht.
pub fn local_time() -> WallTime {
    WallTime::from_unix_millis(js_sys::Date::now() as u64)
}

async fn read(transaction: &IdbTransaction) -> Result<Snapshot, StoreError> {
    let changes = read_all(transaction, CHANGES, decode).await?;
    let decisions = read_all(transaction, DECISIONS, decode_decision).await?;
    let account = Account {
        id: setting(transaction, AUTHOR, |text| text.parse().ok()).await?,
        may_resolve: setting(transaction, MAY_RESOLVE, |text| text.parse().ok())
            .await?
            .unwrap_or(false),
        resolves_in: setting(transaction, RESOLVES_IN, parse_by_id)
            .await?
            .unwrap_or_default(),
        names: setting(transaction, NAMES, parse_by_id)
            .await?
            .unwrap_or_default(),
        absent: setting(transaction, ABSENT, parse_by_id)
            .await?
            .unwrap_or_default(),
    };
    let mut snapshot = Snapshot::new(account, changes, decisions);
    snapshot.device = setting(transaction, DEVICE, |text| text.parse().ok()).await?;
    snapshot.hidden_bookings = setting(transaction, HIDDEN_BOOKINGS, |text| {
        hidden_bookings_from_json(text).ok()
    })
    .await?
    .unwrap_or_default();
    Ok(snapshot)
}

async fn read_all<T>(
    transaction: &IdbTransaction,
    store: &str,
    decode: fn(&str) -> Option<T>,
) -> Result<Vec<T>, StoreError> {
    let request = transaction.object_store(store)?.get_all()?;
    let rows: Array = database::finished(&request).await?.unchecked_into();
    decode_all(rows.iter().map(|row| row.as_string()), decode)
}

/// `None` steht für einen Eintrag, der nicht einmal Text ist.
pub(crate) fn decode_all<T>(
    rows: impl IntoIterator<Item = Option<String>>,
    decode: fn(&str) -> Option<T>,
) -> Result<Vec<T>, StoreError> {
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            row.and_then(|text| decode(&text))
                .ok_or(StoreError::Damaged { number: index + 1 })
        })
        .collect()
}

/// Wie [`read_all`], mit dem Schlüssel jeder Zeile zum Ändern und Löschen.
pub(crate) async fn read_rows<T>(
    transaction: &IdbTransaction,
    store: &str,
    decode: fn(&str) -> Option<T>,
) -> Result<Vec<(JsValue, T)>, StoreError> {
    let entries = read_all(transaction, store, decode).await?;
    let request = transaction.object_store(store)?.get_all_keys()?;
    let keys: Array = database::finished(&request).await?.unchecked_into();
    // Schlüssel und Einträge kommen in derselben Reihenfolge.
    Ok(keys.iter().zip(entries).collect())
}

/// Kennung dieses Browsers.
///
/// Beim Abgleich muss sie zu einem Schlüssel gehören, deshalb entsteht beides
/// zusammen.
pub(crate) async fn device_id(transaction: &IdbTransaction) -> Result<Id, StoreError> {
    if let Some(id) = setting(transaction, DEVICE, |text| text.parse().ok()).await? {
        return Ok(id);
    }
    let secret: [u8; 32] = random_bytes()?;
    let id = SecretKey::from_bytes(&secret).public().id();
    let secret = crate::sync::to_hex(&secret);
    put_setting(transaction, KEY, &secret).await?;
    put_setting(transaction, DEVICE, &id.to_string()).await?;
    Ok(id)
}

/// Kennung des Nutzers. Beim ersten Mal entsteht sie neu.
///
/// Ohne Anmeldung steht der Nutzer für „wer auch immer diesen Browser benutzt“.
async fn own_id(transaction: &IdbTransaction, name: &str) -> Result<Id, StoreError> {
    if let Some(id) = setting(transaction, name, |text| text.parse().ok()).await? {
        return Ok(id);
    }
    let id = new_id()?;
    put_setting(transaction, name, &id.to_string()).await?;
    Ok(id)
}

pub(crate) async fn put_setting(
    transaction: &IdbTransaction,
    name: &str,
    value: &str,
) -> Result<(), StoreError> {
    let settings = transaction.object_store(SETTINGS)?;
    let request = settings.put_with_key(&value.into(), &name.into())?;
    database::finished(&request).await?;
    Ok(())
}

/// Liest einen einzelnen Wert. `None`, wenn er noch nie gespeichert wurde.
pub(crate) async fn setting<T>(
    transaction: &IdbTransaction,
    name: &str,
    parse: fn(&str) -> Option<T>,
) -> Result<Option<T>, StoreError> {
    let settings = transaction.object_store(SETTINGS)?;
    let stored = database::finished(&settings.get(&name.into())?).await?;
    if stored.is_undefined() {
        return Ok(None);
    }
    stored
        .as_string()
        .and_then(|text| parse(&text))
        .map(Some)
        .ok_or_else(|| StoreError::Browser(format!("Die Angabe „{name}“ ist beschädigt")))
}

/// Angaben zu Personen als JSON-Objekt, die Kennung der Person ist der Schlüssel.
fn parse_by_id<T: DeserializeOwned>(text: &str) -> Option<BTreeMap<Id, T>> {
    serde_json::from_str::<BTreeMap<String, T>>(text)
        .ok()?
        .into_iter()
        .map(|(id, value)| Some((id.parse().ok()?, value)))
        .collect()
}

/// Eine neue zufällige Kennung.
pub fn new_id() -> Result<Id, StoreError> {
    Ok(Id::from_u128(u128::from_be_bytes(random_bytes()?)))
}

/// Sicherer Zufall des Browsers.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], StoreError> {
    let mut bytes = [0; N];
    web_sys::window()
        .ok_or(StoreError::Unavailable)?
        .crypto()?
        .get_random_values_with_u8_array(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use ep_json::Absence;

    use super::*;

    #[test]
    fn names_need_valid_ids() {
        let names: BTreeMap<_, String> =
            parse_by_id(r#"{"00000000000000000000000000000007":"Kim"}"#).unwrap();
        assert_eq!(names[&Id::from_u128(7)], "Kim");
        assert_eq!(parse_by_id::<String>("{}"), Some(BTreeMap::new()));
        for damaged in ["", "[]", r#"{"7":"Kim"}"#] {
            assert_eq!(parse_by_id::<String>(damaged), None, "{damaged}");
        }
        let absent: BTreeMap<_, Absence> =
            parse_by_id(r#"{"00000000000000000000000000000007":"deleted"}"#).unwrap();
        assert_eq!(absent[&Id::from_u128(7)], Absence::Deleted);
    }
}
