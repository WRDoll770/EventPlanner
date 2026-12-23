use ep_core::Id;
use js_sys::{ArrayBuffer, Object, Reflect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use wasm_bindgen::{JsCast, JsValue};

use crate::{
    StoreError, WebStore,
    database::{self, MODELS},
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

fn placement_key(project: Id) -> JsValue {
    format!("{project}/placement").into()
}

fn start_key(project: Id) -> JsValue {
    format!("{project}/start").into()
}

/// Modelle gelten nur in diesem Browser und stehen nicht im Verlauf.
impl WebStore {
    pub async fn model(&self, project: Id) -> Result<Option<Model>, StoreError> {
        let models = self
            .database
            .transaction_with_str(MODELS)?
            .object_store(MODELS)?;
        let stored = database::finished(&models.get(&project.to_string().into())?).await?;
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

    /// Wie [`WebStore::model`], aber ohne das große Modell zu lesen.
    pub async fn has_model(&self, project: Id) -> Result<bool, StoreError> {
        let models = self
            .database
            .transaction_with_str(MODELS)?
            .object_store(MODELS)?;
        let request = models.count_with_key(&project.to_string().into())?;
        let count = database::finished(&request).await?;
        Ok(count.as_f64().is_some_and(|count| count > 0.0))
    }

    /// Ersetzt das Modell des Projekts. Startpunkt und Ausrichtung passen nicht
    /// mehr und verschwinden.
    pub async fn set_model(&self, project: Id, model: &Model) -> Result<(), StoreError> {
        let entry = Object::new();
        Reflect::set(&entry, &"name".into(), &model.file_name.as_str().into())?;
        Reflect::set(&entry, &"data".into(), &model.data)?;
        let transaction = database::begin_model_write(&self.database)?;
        let committed = database::committed(&transaction);
        let models = transaction.object_store(MODELS)?;
        models.put_with_key(&entry, &project.to_string().into())?;
        models.delete(&start_key(project))?;
        models.delete(&placement_key(project))?;
        committed.await?;
        Ok(())
    }

    pub async fn remove_model(&self, project: Id) -> Result<(), StoreError> {
        let transaction = database::begin_model_write(&self.database)?;
        let committed = database::committed(&transaction);
        let models = transaction.object_store(MODELS)?;
        models.delete(&project.to_string().into())?;
        models.delete(&start_key(project))?;
        models.delete(&placement_key(project))?;
        committed.await?;
        Ok(())
    }

    /// Der gemerkte Startpunkt. Ist er unlesbar, sucht der Viewer selbst einen.
    pub async fn model_start(&self, project: Id) -> Result<Option<Start>, StoreError> {
        self.model_note(&start_key(project)).await
    }

    pub async fn set_model_start(&self, project: Id, start: &Start) -> Result<(), StoreError> {
        self.set_model_note(&start_key(project), start).await
    }

    /// Die gemerkte Ausrichtung im Plan, sofern sie lesbar ist.
    pub async fn model_placement(&self, project: Id) -> Result<Option<Placement>, StoreError> {
        self.model_note(&placement_key(project)).await
    }

    pub async fn set_model_placement(
        &self,
        project: Id,
        placement: &Placement,
    ) -> Result<(), StoreError> {
        self.set_model_note(&placement_key(project), placement)
            .await
    }

    async fn model_note<T: DeserializeOwned>(
        &self,
        key: &JsValue,
    ) -> Result<Option<T>, StoreError> {
        let models = self
            .database
            .transaction_with_str(MODELS)?
            .object_store(MODELS)?;
        let stored = database::finished(&models.get(key)?).await?;
        Ok(stored
            .as_string()
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    async fn set_model_note(&self, key: &JsValue, note: &impl Serialize) -> Result<(), StoreError> {
        let text =
            serde_json::to_string(note).map_err(|error| StoreError::Browser(error.to_string()))?;
        let transaction = database::begin_model_write(&self.database)?;
        let committed = database::committed(&transaction);
        transaction
            .object_store(MODELS)?
            .put_with_key(&text.into(), key)?;
        committed.await?;
        Ok(())
    }
}
