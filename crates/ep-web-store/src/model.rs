use ep_core::Id;
use js_sys::{ArrayBuffer, Object, Reflect};
use serde::{Deserialize, Serialize};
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

    /// Ersetzt das Modell des Projekts. Der alte Startpunkt passt nicht mehr
    /// und verschwindet.
    pub async fn set_model(&self, project: Id, model: &Model) -> Result<(), StoreError> {
        let entry = Object::new();
        Reflect::set(&entry, &"name".into(), &model.file_name.as_str().into())?;
        Reflect::set(&entry, &"data".into(), &model.data)?;
        let transaction = database::begin_model_write(&self.database)?;
        let committed = database::committed(&transaction);
        let models = transaction.object_store(MODELS)?;
        models.put_with_key(&entry, &project.to_string().into())?;
        models.delete(&start_key(project))?;
        committed.await?;
        Ok(())
    }

    pub async fn remove_model(&self, project: Id) -> Result<(), StoreError> {
        let transaction = database::begin_model_write(&self.database)?;
        let committed = database::committed(&transaction);
        let models = transaction.object_store(MODELS)?;
        models.delete(&project.to_string().into())?;
        models.delete(&start_key(project))?;
        committed.await?;
        Ok(())
    }

    /// Der gemerkte Startpunkt. Ist er unlesbar, sucht der Viewer selbst einen.
    pub async fn model_start(&self, project: Id) -> Result<Option<Start>, StoreError> {
        let models = self
            .database
            .transaction_with_str(MODELS)?
            .object_store(MODELS)?;
        let stored = database::finished(&models.get(&start_key(project))?).await?;
        Ok(stored
            .as_string()
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub async fn set_model_start(&self, project: Id, start: &Start) -> Result<(), StoreError> {
        let text =
            serde_json::to_string(start).map_err(|error| StoreError::Browser(error.to_string()))?;
        let transaction = database::begin_model_write(&self.database)?;
        let committed = database::committed(&transaction);
        transaction
            .object_store(MODELS)?
            .put_with_key(&text.into(), &start_key(project))?;
        committed.await?;
        Ok(())
    }
}
