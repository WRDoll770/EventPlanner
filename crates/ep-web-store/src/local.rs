use ep_core::{Action, Choice, Decision, History, Id, ObjectRef, Rejected};
use ep_json::Snapshot;

use crate::{ModelStore, StoreError, WebStore, app, is_desktop_app};

/// Der Speicher dieses Geräts, im Browser oder in der Desktop-App.
///
/// Jedes Konto hat seinen eigenen, siehe [`WebStore::open`].
#[derive(Clone, Debug)]
pub enum LocalStore {
    Browser(WebStore),
    /// Mit dem Konto, für das die Seite arbeitet.
    App(Option<Id>),
}

impl LocalStore {
    /// `None` steht für das Arbeiten ohne Server.
    pub async fn open(account: Option<Id>) -> Result<Self, StoreError> {
        if is_desktop_app() {
            Ok(Self::App(account))
        } else {
            WebStore::open(account).await.map(Self::Browser)
        }
    }

    /// Der Speicher, den die Website mit dem Server abgleicht. In der Desktop-App
    /// gleicht sie nichts ab, das ist Aufgabe der App.
    pub fn browser(&self) -> Option<&WebStore> {
        match self {
            Self::Browser(store) => Some(store),
            Self::App(_) => None,
        }
    }

    /// Der Speicher für 3D-Modelle dieses Kontos.
    pub async fn models(&self) -> Result<ModelStore, StoreError> {
        match self {
            Self::Browser(store) => Ok(ModelStore(store.database.clone())),
            Self::App(account) => ModelStore::open_in_app(*account).await,
        }
    }

    pub async fn load(&self) -> Result<Snapshot, StoreError> {
        match self {
            Self::Browser(store) => store.load().await,
            Self::App(account) => app::load(*account).await,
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
            Self::App(account) => app::write(*account, plan).await,
        }
    }

    /// Speichert Antworten auf offene Fragen, alle oder keine.
    pub async fn decide(
        &self,
        choices: &[Choice],
    ) -> Result<Result<Snapshot, Rejected>, StoreError> {
        match self {
            Self::Browser(store) => store.decide(choices).await,
            Self::App(account) => app::decide(*account, choices).await,
        }
    }

    /// Entfernt eigene Entscheidungen, die nicht gelten.
    pub async fn discard_rejected(&self, decision: &Decision) -> Result<Snapshot, StoreError> {
        match self {
            Self::Browser(store) => store.discard_rejected(decision).await,
            Self::App(account) => app::discard_rejected(*account, decision).await,
        }
    }

    /// Löscht abgelehnte Änderungen.
    pub async fn discard_refused(&self, changes: &[Id]) -> Result<(), StoreError> {
        match self {
            Self::Browser(store) => store.discard_refused(changes).await,
            Self::App(account) => app::discard_refused(*account, changes).await,
        }
    }

    /// Vertraut ab jetzt dem Server, der gerade antwortet. Nur aufrufen, wenn
    /// die Person das ausdrücklich bestätigt.
    pub async fn trust_new_server(&self) -> Result<(), StoreError> {
        match self {
            Self::Browser(store) => store.forget_server().await,
            Self::App(_) => app::trust_new_server().await,
        }
    }

    /// Ruft `callback` auf, sobald ein anderer Tab etwas gespeichert hat. Was die
    /// Desktop-App vom Server holt, meldet [`app::overview`].
    pub fn on_change_elsewhere(&self, callback: impl FnMut() + 'static) {
        match self {
            Self::Browser(store) => store.on_change_elsewhere(callback),
            Self::App(_) => {}
        }
    }
}
