//! Empfängt in der Desktop-App, was andere kurz teilen. Laden, Prüfen und Löschen
//! macht die App. Diese Seite zeigt nur, was sie meldet.

mod card;
mod form;
mod page;

use std::{collections::BTreeSet, time::Duration};

use ep_web_store::{
    app::{self as desktop_app, Received, ReceivedAction, ReceivedFile, ReceivedState},
    is_desktop_app,
};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::sleep,
    dialog::DialogFrame,
    state::{AppState, app_state},
};

pub use page::ReceivePage;

/// Bei schnellen Downloads käme sonst zu viel auf einmal.
const PAUSE: Duration = Duration::from_millis(200);

/// Alles Empfangene. Es gehört zum Rechner und nicht zu einem Konto.
#[derive(Clone, Copy)]
pub struct Receiving {
    /// `None`, bis die App das erste Mal geantwortet hat.
    received: RwSignal<Option<Received>>,
    /// Über diese Dateien will die Person später entscheiden.
    postponed: RwSignal<BTreeSet<String>>,
}

pub fn use_receiving() -> Receiving {
    expect_context()
}

impl Receiving {
    pub fn start(state: AppState) -> Self {
        let receiving = Self {
            received: RwSignal::new(None),
            postponed: RwSignal::default(),
        };
        if is_desktop_app() {
            spawn_local(receiving.watch(state));
        }
        receiving
    }

    async fn watch(self, state: AppState) {
        let mut seen = 0;
        loop {
            match desktop_app::received(seen).await {
                Ok(received) => {
                    seen = received.version;
                    self.received.set(Some(received));
                    sleep(PAUSE).await;
                }
                Err(error) => {
                    state.alert.set(Some(error.to_string()));
                    return;
                }
            }
        }
    }

    fn folder(self) -> Option<String> {
        let received = self.received.read();
        received.as_ref().map(|received| received.folder.clone())
    }

    fn ids(self) -> Vec<String> {
        let received = self.received.read();
        let files = received.iter().flat_map(|received| &received.files);
        files.map(|file| file.id.clone()).collect()
    }

    fn file(self, id: &str) -> Option<ReceivedFile> {
        let received = self.received.read();
        let mut files = received.iter().flat_map(|received| &received.files);
        files.find(|file| file.id == id).cloned()
    }

    fn act(self, state: AppState, id: String, action: ReceivedAction) {
        spawn_local(async move {
            if let Err(error) = desktop_app::act_on_received(&id, action).await {
                state.alert.set(Some(error.to_string()));
            }
        });
    }

    /// Die erste Datei, bei der die App ohne Antwort nicht löschen darf.
    fn question(self) -> Option<(String, String)> {
        let received = self.received.read();
        let postponed = self.postponed.read();
        let mut files = received.iter().flat_map(|received| &received.files);
        files
            .find(|file| file.state == ReceivedState::Changed && !postponed.contains(&file.id))
            .map(|file| (file.id.clone(), file.name.clone()))
    }
}

/// Fragt nach, bevor eine veränderte Kopie gelöscht wird, egal welche Seite offen ist.
#[component]
pub fn DeleteChangedQuestion() -> impl IntoView {
    let state = app_state();
    let receiving = use_receiving();
    // Ein anderes Fenster mit angefangenen Eingaben geht vor.
    let question = Memo::new(move |_| {
        receiving
            .question()
            .filter(|_| state.dialog.read().is_none())
    });
    move || {
        question
            .get()
            .map(|(id, name)| view! { <DeleteChangedDialog id name /> })
    }
}

#[component]
fn DeleteChangedDialog(id: String, name: String) -> impl IntoView {
    let state = app_state();
    let receiving = use_receiving();
    let id = StoredValue::new(id);
    let postpone = move || {
        receiving.postponed.update(|postponed| {
            postponed.insert(id.get_value());
        });
    };
    let decide = move |action| {
        postpone();
        receiving.act(state, id.get_value(), action);
    };
    view! {
        <DialogFrame title="Veränderte Datei löschen?" on_close=move |()| postpone()>
            <p>
                {format!(
                    "„{name}“ soll gelöscht werden. Die Datei ist aber nicht mehr so, wie du sie \
                     empfangen hast. Vielleicht hat jemand daran gearbeitet.",
                )}
            </p>
            <div class="actions">
                // Zuerst, damit die Eingabetaste nichts löscht.
                <button
                    type="button"
                    class="button primary"
                    on:click=move |_| decide(ReceivedAction::Keep)
                >
                    "Behalten"
                </button>
                <button
                    type="button"
                    class="button danger"
                    on:click=move |_| decide(ReceivedAction::DeleteChanged)
                >
                    "Trotzdem löschen"
                </button>
            </div>
        </DialogFrame>
    }
}
