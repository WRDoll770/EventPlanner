use ep_core::{Action, Choice, Decision, Denied, History, Id, ObjectRef, Permission, Rejected};

use crate::{Snapshot, StoreError, WebStore, app, is_desktop_app};

/// Der Speicher dieses Geräts, im Browser oder in der Desktop-App.
#[derive(Clone, Debug)]
pub enum LocalStore {
    Browser(WebStore),
    App,
}

impl LocalStore {
    /// Im Browser hat jedes Konto seinen eigenen Speicher, siehe
    /// [`WebStore::open`]. Die Desktop-App kennt noch keine Konten.
    pub async fn open(account: Option<Id>) -> Result<Self, StoreError> {
        if is_desktop_app() {
            Ok(Self::App)
        } else {
            WebStore::open(account).await.map(Self::Browser)
        }
    }

    /// Der Speicher, den die Website mit dem Server abgleicht. In der Desktop-App
    /// gleicht sie nichts ab, das ist Aufgabe der App.
    pub fn browser(&self) -> Option<&WebStore> {
        match self {
            Self::Browser(store) => Some(store),
            Self::App => None,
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
        plan: impl FnMut(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
    ) -> Result<Result<Snapshot, E>, StoreError> {
        match self {
            Self::Browser(store) => store.write(plan).await,
            Self::App => app::write(plan).await,
        }
    }

    /// Speichert Antworten auf offene Fragen, alle oder keine.
    ///
    /// Die Desktop-App kennt noch keine Anmeldung. Darum hat dort niemand das
    /// nötige Recht.
    pub async fn decide(
        &self,
        choices: &[Choice],
    ) -> Result<Result<Snapshot, Rejected>, StoreError> {
        match self {
            Self::Browser(store) => store.decide(choices).await,
            Self::App => {
                let denied = Denied::MissingPermission(Permission::ResolveConflicts);
                Ok(Err(Rejected::Denied(denied)))
            }
        }
    }

    /// Entfernt eigene Entscheidungen, die nicht gelten. In der Desktop-App gibt
    /// es noch keine.
    pub async fn discard_rejected(&self, decision: &Decision) -> Result<Snapshot, StoreError> {
        match self {
            Self::Browser(store) => store.discard_rejected(decision).await,
            Self::App => self.load().await,
        }
    }

    /// Löscht abgelehnte Änderungen. In der Desktop-App lehnt noch niemand ab.
    pub async fn discard_refused(&self, changes: &[Id]) -> Result<(), StoreError> {
        match self {
            Self::Browser(store) => store.discard_refused(changes).await,
            Self::App => Ok(()),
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
