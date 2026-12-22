use ep_core::{Action, History, ObjectRef};

use crate::{Snapshot, StoreError, WebStore, app, is_desktop_app};

/// Der Speicher dieses Geräts, im Browser oder in der Desktop-App.
#[derive(Clone, Debug)]
pub enum LocalStore {
    Browser(WebStore),
    App,
}

impl LocalStore {
    pub async fn open() -> Result<Self, StoreError> {
        if is_desktop_app() {
            Ok(Self::App)
        } else {
            WebStore::open().await.map(Self::Browser)
        }
    }

    pub async fn load(&self) -> Result<Snapshot, StoreError> {
        match self {
            Self::Browser(store) => store.load().await,
            Self::App => app::load().await,
        }
    }

    /// Schreibt Aktionen und liefert den Stand danach.
    ///
    /// `plan` bekommt den neuesten Stand und bestimmt daraus die Aktionen. Es
    /// werden alle gespeichert oder keine. Meldet `plan` einen Fehler, wird
    /// nichts geschrieben. Kommt etwas anderes dazwischen, läuft `plan` mit dem
    /// neuen Stand noch einmal.
    pub async fn write<E>(
        &self,
        plan: impl Fn(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
    ) -> Result<Result<Snapshot, E>, StoreError> {
        match self {
            Self::Browser(store) => store.write(plan).await,
            Self::App => app::write(plan).await,
        }
    }

    /// Ruft `callback` auf, sobald etwas anderes als diese Seite gespeichert hat.
    ///
    /// In der Desktop-App geschieht das noch nicht. Es kommt mit dem Abgleich.
    pub fn on_change_elsewhere(&self, callback: impl FnMut() + 'static) {
        match self {
            Self::Browser(store) => store.on_change_elsewhere(callback),
            Self::App => {}
        }
    }
}
