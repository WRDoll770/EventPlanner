//! Nachrichten mit Dateien, die noch zum Server müssen.
//!
//! In den Verlauf kommt eine Nachricht erst, wenn ihre Dateien beim Server sind,
//! sonst lehnt er sie ab. Bis dahin liegt sie hier. Das gilt auch in der
//! Desktop-App, deren Fenster denselben Speicher hat wie ein Browser.

use ep_core::{ChatTarget, FileName, Id};
use js_sys::{Array, Date, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, IdbDatabase};

use crate::{StoreError, database};

const VERSION: u32 = 1;
const MESSAGES: &str = "messages";
// So heißen die Angaben in der Datenbank.
const ID: &str = "id";
const CREATED: &str = "created";
const PROJECT: &str = "project";
const PERSON: &str = "person";
const TEXT: &str = "text";
const FILES: &str = "files";
const NAME: &str = "name";
const VOICE: &str = "voice";
const DATA: &str = "data";

#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingMessage {
    pub id: Id,
    pub target: ChatTarget,
    pub text: String,
    pub files: Vec<OutgoingFile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingFile {
    pub name: FileName,
    /// Dauer in Millisekunden, wenn es eine Sprachnachricht ist.
    pub voice: Option<u32>,
    pub data: Blob,
}

/// Der Speicher eines Kontos. Alle Tabs teilen ihn sich.
#[derive(Clone, Debug)]
pub struct OutgoingStore(IdbDatabase);

impl OutgoingStore {
    pub async fn open(account: Id) -> Result<Self, StoreError> {
        let name = format!("event-planner-outgoing-{account}");
        let database = database::open_with(&name, VERSION, |database| {
            database.create_object_store(MESSAGES).map(drop)
        });
        Ok(Self(database.await?))
    }

    /// Alle Nachrichten, die älteste zuerst.
    pub async fn all(&self) -> Result<Vec<OutgoingMessage>, StoreError> {
        let messages = self
            .0
            .transaction_with_str(MESSAGES)?
            .object_store(MESSAGES)?;
        let stored: Array = database::finished(&messages.get_all()?)
            .await?
            .unchecked_into();
        let mut found = Vec::new();
        for (index, message) in stored.iter().enumerate() {
            let damaged = StoreError::Damaged { number: index + 1 };
            found.push(read(&message).ok_or(damaged)?);
        }
        found.sort_by(|(one, _), (other, _)| one.total_cmp(other));
        Ok(found.into_iter().map(|(_, message)| message).collect())
    }

    pub async fn contains(&self, id: Id) -> Result<bool, StoreError> {
        let messages = self
            .0
            .transaction_with_str(MESSAGES)?
            .object_store(MESSAGES)?;
        let request = messages.count_with_key(&id.to_string().into())?;
        let count = database::finished(&request).await?;
        Ok(count.as_f64().is_some_and(|count| count > 0.0))
    }

    /// Kommt erst zurück, wenn auch die Dateien sicher gespeichert sind.
    pub async fn add(&self, message: &OutgoingMessage) -> Result<(), StoreError> {
        let entry = write(message)?;
        let transaction = database::begin_write_in(&self.0, &Array::of1(&MESSAGES.into()))?;
        let committed = database::committed(&transaction);
        transaction
            .object_store(MESSAGES)?
            .put_with_key(&entry, &message.id.to_string().into())?;
        committed.await?;
        Ok(())
    }

    pub async fn remove(&self, id: Id) -> Result<(), StoreError> {
        let transaction = database::begin_write_in(&self.0, &Array::of1(&MESSAGES.into()))?;
        let committed = database::committed(&transaction);
        transaction
            .object_store(MESSAGES)?
            .delete(&id.to_string().into())?;
        committed.await?;
        Ok(())
    }
}

fn write(message: &OutgoingMessage) -> Result<Object, JsValue> {
    let files = Array::new();
    for file in &message.files {
        let file = object(&[
            (NAME, file.name.as_str().into()),
            (VOICE, file.voice.map_or(JsValue::NULL, JsValue::from)),
            (DATA, file.data.clone().into()),
        ])?;
        files.push(&file);
    }
    let (kind, target) = match message.target {
        ChatTarget::Project(id) => (PROJECT, id),
        ChatTarget::Person(id) => (PERSON, id),
    };
    object(&[
        (ID, message.id.to_string().into()),
        (CREATED, Date::now().into()),
        (kind, target.to_string().into()),
        (TEXT, message.text.as_str().into()),
        (FILES, files.into()),
    ])
}

fn object(fields: &[(&str, JsValue)]) -> Result<Object, JsValue> {
    let object = Object::new();
    for (name, value) in fields {
        Reflect::set(&object, &(*name).into(), value)?;
    }
    Ok(object)
}

/// Die Nachricht und wann sie dazukam. `None`, wenn etwas nicht stimmt.
fn read(entry: &JsValue) -> Option<(f64, OutgoingMessage)> {
    let get = |object: &JsValue, name: &str| Reflect::get(object, &name.into()).ok();
    let text = |object: &JsValue, name: &str| get(object, name)?.as_string();
    let id = |name| text(entry, name)?.parse().ok();
    let target = match id(PROJECT) {
        Some(project) => ChatTarget::Project(project),
        None => ChatTarget::Person(id(PERSON)?),
    };
    let files = get(entry, FILES)?.dyn_into::<Array>().ok()?;
    let files = files.iter().map(|file| {
        Some(OutgoingFile {
            name: FileName::new(&text(&file, NAME)?).ok()?,
            voice: get(&file, VOICE)?.as_f64().map(|millis| millis as u32),
            data: get(&file, DATA)?.dyn_into().ok()?,
        })
    });
    let message = OutgoingMessage {
        id: id(ID)?,
        target,
        text: text(entry, TEXT)?,
        files: files.collect::<Option<_>>()?,
    };
    Some((get(entry, CREATED)?.as_f64()?, message))
}
