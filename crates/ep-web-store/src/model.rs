//! 3D-Modelle auf diesem Gerät. Sie stehen nicht im Verlauf, dafür sind sie zu groß.
//!
//! Zu jedem Projekt kann es zwei geben: ein eigenes, das noch nicht beim Server ist,
//! und eine Kopie des gemeinsamen, damit es sich auch ohne Netz öffnen lässt.

use std::collections::BTreeSet;

use ep_core::{Id, ProjectModel};
use js_sys::{Array, ArrayBuffer, Object, Reflect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{IdbDatabase, IdbObjectStore};

use crate::{
    StoreError,
    database::{self, MODELS},
    store::new_id,
};

/// Ein 3D-Modell, wie es aus der Datei kam.
#[derive(Clone, Debug)]
pub struct Model {
    pub file_name: String,
    pub data: ArrayBuffer,
}

/// Wo man im Modell beginnt, in Metern und im Bogenmaß.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Start {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    /// Art der Fortbewegung, so wie der Viewer sie nennt.
    pub mode: String,
}

/// Wie das Modell im Plan steht. Die Stelle ist die Mitte des Modells am Boden.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// In Grad, von oben gesehen gegen den Uhrzeiger.
    pub turn: f64,
    pub is_shown: bool,
}

/// Ein eigenes Modell, das für alle im Projekt zum Server soll.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sending {
    /// Jede Auswahl hat ihre eigene. So merkt das Hochladen, wenn die Person
    /// inzwischen ein anderes Modell gewählt oder dieses verworfen hat.
    id: String,
    /// Das gemeinsame Modell, das die Person dabei ersetzen wollte.
    replaces: Option<String>,
}

impl Sending {
    pub fn new(replaces: Option<&ProjectModel>) -> Result<Self, StoreError> {
        Ok(Self {
            id: new_id()?.to_string(),
            replaces: replaces.map(ProjectModel::to_string),
        })
    }

    pub fn replaces(&self) -> Option<ProjectModel> {
        self.replaces.as_ref()?.parse().ok()
    }
}

// Unter der Kennung des Projekts allein liegt das eigene Modell. Diese Schlüssel
// kennen auch ältere Fassungen der Website und dürfen sich nicht ändern.
const START: &str = "/start";
const PLACEMENT: &str = "/placement";
/// Steht nur da, solange das eigene Modell zum Server soll.
const SENDING: &str = "/sending";
/// Inhalt des gemeinsamen Modells.
const SHARED: &str = "/shared";
/// Welches gemeinsame Modell unter [`SHARED`] liegt.
const SHARED_INFO: &str = "/shared-info";
/// Zeigt diese Person das gemeinsame Modell im Plan?
const SHARED_SHOWN: &str = "/shared-shown";

fn key(project: Id, part: &str) -> JsValue {
    format!("{project}{part}").into()
}

fn to_text(note: &impl Serialize) -> Result<JsValue, StoreError> {
    let text = serde_json::to_string(note);
    Ok(text
        .map_err(|error| StoreError::Browser(error.to_string()))?
        .into())
}

fn from_text<T: DeserializeOwned>(stored: &JsValue) -> Option<T> {
    serde_json::from_str(&stored.as_string()?).ok()
}

/// Entfernt das eigene Modell mit allem, was dazugehört.
fn delete_own(models: &IdbObjectStore, project: Id) -> Result<(), StoreError> {
    for part in ["", START, PLACEMENT, SENDING] {
        models.delete(&key(project, part))?;
    }
    Ok(())
}

/// Die Modelle eines Kontos.
///
/// Im Browser liegen sie in seiner Datenbank neben dem Verlauf. In der Desktop-App
/// haben sie eine eigene im Fenster, denn dort speichert die App nur den Verlauf.
#[derive(Clone, Debug)]
pub struct ModelStore(pub(crate) IdbDatabase);

impl ModelStore {
    /// `None` steht für das Arbeiten ohne Server.
    pub async fn open_in_app(account: Option<Id>) -> Result<Self, StoreError> {
        let name = match account {
            None => "event-planner-models".to_owned(),
            Some(account) => format!("event-planner-models-{account}"),
        };
        let database = database::open_with(&name, 1, |database| {
            database.create_object_store(MODELS).map(drop)
        });
        Ok(Self(database.await?))
    }

    /// Holt das eigene Modell aus `other`, mit Startpunkt und Ausrichtung. Hier soll
    /// es danach zum Server. `false`, wenn es dort keines gibt.
    pub async fn take_over(&self, other: &Self, project: Id) -> Result<bool, StoreError> {
        let Some(model) = other.model(project).await? else {
            return Ok(false);
        };
        let start = other.model_start(project).await?;
        let placement = other.model_placement(project).await?;
        self.set_model(project, &model, None).await?;
        if let Some(start) = start {
            self.set_model_start(project, &start).await?;
        }
        if let Some(placement) = placement {
            self.set_model_placement(project, &placement).await?;
        }
        // Erst jetzt, sonst ginge es ohne Startpunkt los.
        let sending = Sending::new(None)?;
        self.set_model_sending(project, Some(&sending)).await?;
        other.remove_model(project).await?;
        Ok(true)
    }
}

/// Das eigene Modell.
impl ModelStore {
    pub async fn model(&self, project: Id) -> Result<Option<Model>, StoreError> {
        let stored = self.read_model_part(project, "").await?;
        if stored.is_undefined() {
            return Ok(None);
        }
        let damaged = || StoreError::Browser("Das gespeicherte Modell ist beschädigt".to_owned());
        let name = Reflect::get(&stored, &"name".into())?;
        let data = Reflect::get(&stored, &"data".into())?;
        Ok(Some(Model {
            file_name: name.as_string().ok_or_else(damaged)?,
            data: data.dyn_into().map_err(|_| damaged())?,
        }))
    }

    /// Wie [`ModelStore::model`], aber ohne das große Modell zu lesen.
    pub async fn has_model(&self, project: Id) -> Result<bool, StoreError> {
        let models = self.0.transaction_with_str(MODELS)?.object_store(MODELS)?;
        let request = models.count_with_key(&key(project, ""))?;
        let count = database::finished(&request).await?;
        Ok(count.as_f64().is_some_and(|count| count > 0.0))
    }

    /// Ersetzt das eigene Modell. Startpunkt und Ausrichtung passen nicht mehr und
    /// verschwinden.
    pub async fn set_model(
        &self,
        project: Id,
        model: &Model,
        sending: Option<&Sending>,
    ) -> Result<(), StoreError> {
        let entry = Object::new();
        Reflect::set(&entry, &"name".into(), &model.file_name.as_str().into())?;
        Reflect::set(&entry, &"data".into(), &model.data)?;
        let sending = sending.map(to_text).transpose()?;
        self.write_models(async |models| {
            delete_own(models, project)?;
            models.put_with_key(&entry, &key(project, ""))?;
            if let Some(sending) = sending {
                models.put_with_key(&sending, &key(project, SENDING))?;
            }
            Ok(())
        })
        .await
    }

    pub async fn remove_model(&self, project: Id) -> Result<(), StoreError> {
        self.write_models(async |models| delete_own(models, project))
            .await
    }

    /// Soll das eigene Modell zum Server?
    pub async fn model_sending(&self, project: Id) -> Result<Option<Sending>, StoreError> {
        self.model_note(project, SENDING).await
    }

    /// `None` lässt das eigene Modell in diesem Browser.
    pub async fn set_model_sending(
        &self,
        project: Id,
        sending: Option<&Sending>,
    ) -> Result<(), StoreError> {
        match sending {
            Some(sending) => self.set_model_note(project, SENDING, sending).await,
            None => {
                self.write_models(async |models| {
                    models.delete(&key(project, SENDING))?;
                    Ok(())
                })
                .await
            }
        }
    }

    /// Alle Projekte, deren eigenes Modell zum Server soll.
    pub async fn models_to_send(&self) -> Result<BTreeSet<Id>, StoreError> {
        let models = self.0.transaction_with_str(MODELS)?.object_store(MODELS)?;
        let keys: Array = database::finished(&models.get_all_keys()?)
            .await?
            .unchecked_into();
        Ok(keys
            .iter()
            .filter_map(|key| key.as_string()?.strip_suffix(SENDING)?.parse().ok())
            .collect())
    }

    /// Der gemerkte Startpunkt. Ist er unlesbar, sucht der Viewer selbst einen.
    pub async fn model_start(&self, project: Id) -> Result<Option<Start>, StoreError> {
        self.model_note(project, START).await
    }

    pub async fn set_model_start(&self, project: Id, start: &Start) -> Result<(), StoreError> {
        self.set_model_note(project, START, start).await
    }

    /// Die gemerkte Ausrichtung im Plan, sofern sie lesbar ist.
    pub async fn model_placement(&self, project: Id) -> Result<Option<Placement>, StoreError> {
        self.model_note(project, PLACEMENT).await
    }

    pub async fn set_model_placement(
        &self,
        project: Id,
        placement: &Placement,
    ) -> Result<(), StoreError> {
        self.set_model_note(project, PLACEMENT, placement).await
    }
}

/// Die Kopie des gemeinsamen Modells.
impl ModelStore {
    /// Welches gemeinsame Modell hier zuletzt geladen wurde.
    pub async fn shared_model(&self, project: Id) -> Result<Option<ProjectModel>, StoreError> {
        let info = self.read_model_part(project, SHARED_INFO).await?;
        Ok(info.as_string().and_then(|text| text.parse().ok()))
    }

    /// Der Inhalt von `model`, falls genau dieses hier liegt.
    pub async fn shared_model_data(
        &self,
        project: Id,
        model: &ProjectModel,
    ) -> Result<Option<ArrayBuffer>, StoreError> {
        let is_same = self
            .shared_model(project)
            .await?
            .is_some_and(|stored| stored.content == model.content);
        if !is_same {
            return Ok(None);
        }
        let data = self.read_model_part(project, SHARED).await?;
        // Hat ein anderer Tab es gerade ersetzt, stimmt die Größe fast nie.
        let data = data.dyn_into::<ArrayBuffer>().ok();
        Ok(data.filter(|data| u64::from(data.byte_length()) == model.content.size))
    }

    /// Hebt ein geladenes Modell auf. Es ersetzt das vorige.
    pub async fn keep_shared_model(
        &self,
        project: Id,
        model: &ProjectModel,
        data: &ArrayBuffer,
    ) -> Result<(), StoreError> {
        self.write_models(async |models| {
            models.put_with_key(data, &key(project, SHARED))?;
            models.put_with_key(&model.to_string().into(), &key(project, SHARED_INFO))?;
            Ok(())
        })
        .await
    }

    pub async fn forget_shared_model(&self, project: Id) -> Result<(), StoreError> {
        self.write_models(async |models| {
            for part in [SHARED, SHARED_INFO, SHARED_SHOWN] {
                models.delete(&key(project, part))?;
            }
            Ok(())
        })
        .await
    }

    /// Das eigene Modell ist jetzt das gemeinsame `model`. Hat die Person
    /// inzwischen ein anderes gewählt, bleibt alles, wie es ist.
    pub async fn turn_into_shared_model(
        &self,
        project: Id,
        sending: &Sending,
        model: &ProjectModel,
    ) -> Result<(), StoreError> {
        self.write_models(async |models| {
            let get = async |part| database::finished(&models.get(&key(project, part))?).await;
            let now: Option<Sending> = from_text(&get(SENDING).await?);
            if now.as_ref() != Some(sending) {
                return Ok(());
            }
            let placement: Option<Placement> = from_text(&get(PLACEMENT).await?);
            let is_shown = placement.is_some_and(|placement| placement.is_shown);
            let own = get("").await?;
            let data = Reflect::get(&own, &"data".into())?;
            models.put_with_key(&data, &key(project, SHARED))?;
            models.put_with_key(&model.to_string().into(), &key(project, SHARED_INFO))?;
            models.put_with_key(&to_text(&is_shown)?, &key(project, SHARED_SHOWN))?;
            delete_own(models, project)
        })
        .await
    }

    pub async fn shows_shared_model(&self, project: Id) -> Result<bool, StoreError> {
        let is_shown = self.model_note(project, SHARED_SHOWN).await?;
        Ok(is_shown.unwrap_or(false))
    }

    pub async fn set_shows_shared_model(
        &self,
        project: Id,
        is_shown: bool,
    ) -> Result<(), StoreError> {
        self.set_model_note(project, SHARED_SHOWN, &is_shown).await
    }
}

impl ModelStore {
    async fn read_model_part(&self, project: Id, part: &str) -> Result<JsValue, StoreError> {
        let models = self.0.transaction_with_str(MODELS)?.object_store(MODELS)?;
        database::finished(&models.get(&key(project, part))?).await
    }

    async fn model_note<T: DeserializeOwned>(
        &self,
        project: Id,
        part: &str,
    ) -> Result<Option<T>, StoreError> {
        Ok(from_text(&self.read_model_part(project, part).await?))
    }

    async fn set_model_note(
        &self,
        project: Id,
        part: &str,
        note: &impl Serialize,
    ) -> Result<(), StoreError> {
        let text = to_text(note)?;
        self.write_models(async |models| {
            models.put_with_key(&text, &key(project, part))?;
            Ok(())
        })
        .await
    }

    /// Führt `work` ganz aus oder gar nicht.
    async fn write_models(
        &self,
        work: impl AsyncFnOnce(&IdbObjectStore) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let transaction = database::begin_model_write(&self.0)?;
        let committed = database::committed(&transaction);
        if let Err(error) = work(&transaction.object_store(MODELS)?).await {
            // Nach einem Fehler hat der Browser oft schon selbst abgebrochen.
            let _ = transaction.abort();
            return Err(error);
        }
        committed.await?;
        Ok(())
    }
}
