//! Nachrichten mit Dateien, die noch zum Server müssen.
//!
//! In den Verlauf kommt eine Nachricht erst, wenn ihre Dateien beim Server sind,
//! sonst lehnt er sie ab. Bis dahin liegt sie hier. Das gilt auch in der
//! Desktop-App, deren Fenster denselben Speicher hat wie ein Browser.

use ep_core::{ChatTarget, FileName, Id};
use js_sys::{Array, ArrayBuffer, Date, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BlobPropertyBag, IdbDatabase};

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
/// Steht nur bei Nachrichten, die schon im Verlauf sind.
const ENTERED: &str = "entered";
/// Fehlt bei Nachrichten, die eine ältere Fassung gespeichert hat.
const TYPE: &str = "type";

#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingMessage {
    pub id: Id,
    pub target: ChatTarget,
    pub text: String,
    pub files: Vec<OutgoingFile>,
    /// Steht sie schon im Verlauf? Dann wartet sie hier nur noch, bis der Hauptserver sie
    /// bestätigt hat. Lehnt er sie ab, sind ihre Dateien noch da.
    pub is_entered: bool,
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
    ///
    /// WebKit speichert ohne dauerhaften Speicher, etwa in privaten Fenstern, keine
    /// Dateien, wohl aber reine Bytes. Die liegen beim Lesen ganz im
    /// Arbeitsspeicher, darum kommen sie erst an zweiter Stelle.
    pub async fn add(&self, message: &OutgoingMessage) -> Result<(), StoreError> {
        let files = message.files.iter();
        let as_files = files.map(|file| file.data.clone().into()).collect();
        let result = self.put(message, as_files).await;
        if message.files.is_empty() || !matches!(result, Err(StoreError::Browser(_))) {
            return result;
        }
        let mut as_bytes = Vec::new();
        for file in &message.files {
            as_bytes.push(JsFuture::from(file.data.array_buffer()).await?);
        }
        self.put(message, as_bytes).await
    }

    /// `data` sind die Inhalte der Dateien in derselben Reihenfolge.
    async fn put(&self, message: &OutgoingMessage, data: Vec<JsValue>) -> Result<(), StoreError> {
        let entry = write(message, data)?;
        let transaction = database::begin_write_in(&self.0, &Array::of1(&MESSAGES.into()))?;
        let committed = database::committed(&transaction);
        transaction
            .object_store(MESSAGES)?
            .put_with_key(&entry, &message.id.to_string().into())?;
        committed.await?;
        Ok(())
    }

    /// Hält fest, ob die Nachricht schon im Verlauf steht. Gibt es sie hier nicht mehr,
    /// ändert das nichts.
    pub async fn set_entered(&self, id: Id, is_entered: bool) -> Result<(), StoreError> {
        let messages = self
            .0
            .transaction_with_str(MESSAGES)?
            .object_store(MESSAGES)?;
        let key = id.to_string().into();
        let entry = database::finished(&messages.get(&key)?).await?;
        if entry.is_undefined() {
            return Ok(());
        }
        Reflect::set(&entry, &ENTERED.into(), &is_entered.into())?;
        let transaction = database::begin_write_in(&self.0, &Array::of1(&MESSAGES.into()))?;
        let committed = database::committed(&transaction);
        transaction
            .object_store(MESSAGES)?
            .put_with_key(&entry, &key)?;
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

fn write(message: &OutgoingMessage, data: Vec<JsValue>) -> Result<Object, JsValue> {
    let files = Array::new();
    for (file, data) in message.files.iter().zip(data) {
        let file = object(&[
            (NAME, file.name.as_str().into()),
            (VOICE, file.voice.map_or(JsValue::NULL, JsValue::from)),
            (TYPE, file.data.type_().into()),
            (DATA, data),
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
        (ENTERED, message.is_entered.into()),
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
            data: read_data(get(&file, DATA)?, text(&file, TYPE))?,
        })
    });
    let message = OutgoingMessage {
        id: id(ID)?,
        target,
        text: text(entry, TEXT)?,
        files: files.collect::<Option<_>>()?,
        // Ältere Fassungen kannten das nicht.
        is_entered: get(entry, ENTERED)?.as_bool().unwrap_or(false),
    };
    Some((get(entry, CREATED)?.as_f64()?, message))
}

/// Der Inhalt einer Datei, ob als Datei oder als reine Bytes gespeichert.
pub(crate) fn read_data(data: JsValue, kind: Option<String>) -> Option<Blob> {
    let bytes = match data.dyn_into::<Blob>() {
        Ok(file) => return Some(file),
        Err(other) => other.dyn_into::<ArrayBuffer>().ok()?,
    };
    let options = BlobPropertyBag::new();
    options.set_type(&kind.unwrap_or_default());
    Blob::new_with_buffer_source_sequence_and_options(&Array::of1(&bytes), &options).ok()
}
