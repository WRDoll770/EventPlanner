use std::collections::BTreeSet;

use ep_core::{Action, Change, History, Id, ObjectRef, WallTime};
use js_sys::Array;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{BroadcastChannel, IdbDatabase, IdbTransaction};

use crate::{
    StoreError,
    database::{self, CHANGES, SETTINGS},
    encoding::{Entry, decode, encode},
};

const DEVICE: &str = "device";
const AUTHOR: &str = "author";

/// Alles, was dieser Browser gerade gespeichert hat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub history: History,
    /// Objekte mit Änderungen, die noch kein Hauptserver bestätigt hat.
    pub waiting: BTreeSet<ObjectRef>,
}

impl Snapshot {
    fn from_entries(entries: impl IntoIterator<Item = Entry>) -> Self {
        let mut snapshot = Self::default();
        for entry in entries {
            snapshot.add(entry);
        }
        snapshot
    }

    fn add(&mut self, entry: Entry) {
        if !entry.confirmed {
            self.waiting.insert(entry.change.content.object);
        }
        self.history.insert(entry.change);
    }
}

/// Die Datenbank dieses Browsers.
#[derive(Clone, Debug)]
pub struct WebStore {
    database: IdbDatabase,
    /// Das angemeldete Konto. Es ist der Autor aller Änderungen.
    account: Option<Id>,
    /// Meldet anderen Tabs, dass sich etwas geändert hat.
    channel: BroadcastChannel,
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
        Ok(Self {
            database: database::open(&name).await?,
            account,
            channel: BroadcastChannel::new(&name)?,
        })
    }

    pub async fn load(&self) -> Result<Snapshot, StoreError> {
        let transaction = self.database.transaction_with_str(CHANGES)?;
        read(&transaction).await
    }

    /// Schreibt Aktionen und liefert den Stand danach.
    ///
    /// `plan` bekommt den neuesten Stand, auch aus anderen Tabs, und bestimmt
    /// die Aktionen. Bis alles gespeichert ist, kann kein anderer Tab
    /// dazwischenkommen. Es werden alle Aktionen gespeichert oder keine. Meldet
    /// `plan` einen Fehler, wird nichts geschrieben.
    pub async fn write<E>(
        &self,
        plan: impl FnOnce(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
    ) -> Result<Result<Snapshot, E>, StoreError> {
        let transaction = database::begin_write(&self.database)?;
        let committed = database::committed(&transaction);
        let result = write_in(&transaction, self.account, plan).await;
        if !matches!(result, Ok(Ok(_))) {
            // Nach einem Fehler hat der Browser oft schon selbst abgebrochen.
            let _ = transaction.abort();
            return result;
        }
        committed.await?;
        // Nur ein Hinweis zum Neuladen. Gespeichert ist schon alles.
        let _ = self.channel.post_message(&JsValue::NULL);
        result
    }

    /// Ruft `callback` auf, sobald ein anderer Tab etwas gespeichert hat.
    pub fn on_change_elsewhere(&self, callback: impl FnMut() + 'static) {
        let callback = Closure::<dyn FnMut()>::new(callback).into_js_value();
        self.channel.set_onmessage(Some(callback.unchecked_ref()));
    }
}

async fn write_in<E>(
    transaction: &IdbTransaction,
    account: Option<Id>,
    plan: impl FnOnce(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
) -> Result<Result<Snapshot, E>, StoreError> {
    let device = own_id(transaction, DEVICE).await?;
    let author = match account {
        Some(account) => account,
        None => own_id(transaction, AUTHOR).await?,
    };
    let mut snapshot = read(transaction).await?;
    let actions = match plan(&snapshot.history) {
        Ok(actions) => actions,
        Err(error) => return Ok(Err(error)),
    };
    let changes = transaction.object_store(CHANGES)?;
    for (object, action) in actions {
        let now = WallTime::from_unix_millis(js_sys::Date::now() as u64);
        let content = snapshot
            .history
            .next_change(new_id()?, now, device, author, object, action)
            .map_err(|error| StoreError::Browser(error.to_string()))?;
        let entry = Entry {
            change: Change {
                content,
                signature: None,
            },
            confirmed: false,
        };
        database::finished(&changes.add(&encode(&entry).into())?).await?;
        snapshot.add(entry);
    }
    Ok(Ok(snapshot))
}

async fn read(transaction: &IdbTransaction) -> Result<Snapshot, StoreError> {
    let request = transaction.object_store(CHANGES)?.get_all()?;
    let rows: Array = database::finished(&request).await?.unchecked_into();
    let entries = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            row.as_string()
                .and_then(|text| decode(&text))
                .ok_or(StoreError::Damaged { number: index + 1 })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Snapshot::from_entries(entries))
}

/// Kennung dieses Browsers oder seines Nutzers. Beim ersten Mal entsteht sie neu.
///
/// Ohne Anmeldung steht der Nutzer für „wer auch immer diesen
/// Browser benutzt“. Den echten Autor legt später der Server fest.
async fn own_id(transaction: &IdbTransaction, name: &str) -> Result<Id, StoreError> {
    let settings = transaction.object_store(SETTINGS)?;
    let stored = database::finished(&settings.get(&name.into())?).await?;
    if stored.is_undefined() {
        let id = new_id()?;
        let request = settings.put_with_key(&id.to_string().into(), &name.into())?;
        database::finished(&request).await?;
        return Ok(id);
    }
    stored
        .as_string()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| StoreError::Browser(format!("Die Kennung „{name}“ ist beschädigt")))
}

/// Eine neue zufällige Kennung.
pub fn new_id() -> Result<Id, StoreError> {
    let mut bytes = [0; 16];
    web_sys::window()
        .ok_or(StoreError::Unavailable)?
        .crypto()?
        .get_random_values_with_u8_array(&mut bytes)?;
    Ok(Id::from_u128(u128::from_be_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJECT: ObjectRef = ObjectRef {
        project: Id::from_u128(1),
        object: Id::from_u128(1),
    };

    fn entry(history: &History, id: u128, confirmed: bool) -> Entry {
        let content = history
            .next_change(
                Id::from_u128(id),
                WallTime::from_unix_millis(1),
                Id::from_u128(2),
                Id::from_u128(3),
                OBJECT,
                Action::Delete,
            )
            .unwrap();
        Entry {
            change: Change {
                content,
                signature: None,
            },
            confirmed,
        }
    }

    #[test]
    fn object_waits_until_every_change_is_confirmed() {
        let empty = History::default();
        let (first, second) = (entry(&empty, 10, true), entry(&empty, 11, false));

        let confirmed = Snapshot::from_entries([first.clone()]);
        assert!(confirmed.waiting.is_empty());
        let mixed = Snapshot::from_entries([first, second]);
        assert_eq!(mixed.waiting, BTreeSet::from([OBJECT]));
        assert_eq!(mixed.history.iter().count(), 2);
    }
}
