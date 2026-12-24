use std::time::Duration;

use ep_core::{
    Action, ChatMessage, Choice, Decision, Field, FileNode, GdtfFile, History, Id, Inventory,
    ObjectRef, PackingEntry, Plugin, PluginVersion, Project, Rejected, StockItem, StockUnit, Task,
    WikiPage,
};
use ep_web_store::{Account, LocalStore, ModelStore, Snapshot, StoreError};
use leptos::{leptos_dom::helpers::TimeoutHandle, prelude::*, task::spawn_local};

use crate::{
    chat::{self, Chat},
    chat_sync,
    conflict_cards::{Card, Open, Refusal, cards, open_scopes, refusals},
    deleted_list::DeletedRow,
    deleted_meanwhile::DeletedMeanwhile,
    desktop,
    dmx::DmxDialog,
    files::{FileDialog, HandedUploads, OfflineCopies, Uploads},
    outgoing::{self, Outgoing},
    plugin_list::PluginEntry,
    power::PowerDialog,
    protection::Protection,
    push,
    refused::{RefusedGroup, refused_groups},
    session::Session,
    shared_model::ModelUploads,
    sync::{self, SyncHandle},
    wiki_list::WikiEntry,
};

const NOTICE_DURATION: Duration = Duration::from_secs(7);

/// Ein geöffnetes Fenster über der Seite.
#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    CreateProject,
    EditProject(Project),
    CreateStock,
    EditStock(StockItem),
    /// Ein einzelnes Gerät zu diesem Material erfassen.
    CreateUnit(Id),
    EditUnit(StockUnit),
    /// Material für dieses Projekt einplanen.
    Plan(Id),
    Quantity(PackingEntry),
    /// Eine Aufgabe dieses Projekts umbenennen oder löschen.
    EditTask(Id, Task),
    /// Ein Fenster des Stromplaners für dieses Projekt.
    Power(Id, PowerDialog),
    CreateWikiPage,
    EditWikiPage(WikiPage),
    CreatePlugin,
    EditPlugin(Plugin),
    /// Eine neue Version dieses Plugins hochladen.
    AddPluginVersion(Plugin),
    /// Ein Fenster des DMX-Planers für dieses Projekt.
    Dmx(Id, DmxDialog),
    Files(Id, FileDialog),
    /// Verlauf einer oder mehrerer Angaben eines Objekts.
    History(ObjectRef, Vec<Field>),
    Delete(Deletion),
    SignOut,
    /// Lokale Projekte für den Server auswählen, nur in der Desktop-App.
    HandOver,
    /// Installiert ein Update, nur in der Desktop-App.
    AppUpdate,
}

/// Was gelöscht werden soll, so wie die Person es gesehen hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deletion {
    Project(Project),
    Stock(StockItem),
    Unit(StockUnit),
    /// Eine Aufgabe dieses Projekts.
    Task(Id, Task),
    WikiPage(WikiPage),
    /// Eine Fassung in der GDTF-Ablage.
    Gdtf(GdtfFile),
    /// Ein Plugin und wie viele Versionen es hat.
    Plugin(Plugin, usize),
    PluginVersion(Plugin, PluginVersion),
    Message(ChatMessage),
    /// Eine Datei oder ein Ordner, mit dem Ordner darüber und wie viel darin liegt.
    File {
        node: FileNode,
        place: Option<Id>,
        inside: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Data {
    Loading,
    Ready(Box<Snapshot>),
    Failed(StoreError),
}

/// Gemeinsamer Zustand aller Seiten.
#[derive(Clone, Copy)]
pub struct AppState {
    // Der Speicher des Browsers ist an diesen Thread gebunden.
    store: StoredValue<Option<LocalStore>, LocalStorage>,
    models: StoredValue<Option<ModelStore>, LocalStorage>,
    sync: StoredValue<Option<SyncHandle>>,
    pub data: RwSignal<Data>,
    pub projects: Memo<Vec<Project>>,
    pub inventory: Memo<Inventory>,
    pub wiki: Memo<Vec<WikiEntry>>,
    pub plugins: Memo<Vec<PluginEntry>>,
    pub chat: Chat,
    /// Nachrichten, deren Dateien noch zum Server müssen.
    pub outgoing: Outgoing,
    /// Dateien, die gerade in Projekte oder die GDTF-Ablage hochladen.
    pub uploads: Uploads,
    /// Dateien, die die Desktop-App für die Zeit ohne Verbindung behält.
    pub offline: OfflineCopies,
    /// Dateien, die die Desktop-App mit einem Projekt ins Konto übernimmt.
    pub handed: HandedUploads,
    /// 3D-Modelle, die noch für alle zum Server müssen.
    pub model_uploads: ModelUploads,
    /// Karten mit allem, worüber noch jemand entscheiden muss.
    pub conflicts: Memo<Vec<Card>>,
    /// Dasselbe zum Nachsehen bei einzelnen Angaben.
    pub open: Memo<Open>,
    /// Eigene Entscheidungen, die nicht gelten.
    pub refusals: Memo<Vec<Refusal>>,
    /// Eigene Änderungen, die der Hauptserver abgelehnt hat.
    pub refused: Memo<Vec<RefusedGroup>>,
    pub deleted: Memo<Vec<DeletedRow>>,
    /// Was jemand gelöscht hat, während die Person es ohne davon zu wissen änderte.
    pub deleted_meanwhile: Memo<Vec<DeletedMeanwhile>>,
    /// Kennung dieses Browsers, um eigene Löschungen zu erkennen.
    pub device: Memo<Option<Id>>,
    /// Wer diesen Browser benutzt, und die Namen der anderen.
    pub account: Memo<Account>,
    /// Objekte, die noch nicht endgültig auf dem Server liegen, Nachrichten mit
    /// Dateien, Dateien für Projekte und 3D-Modelle, die noch hochladen.
    pub waiting: Memo<usize>,
    /// Davon alle, die Server 2 schon vorläufig gespeichert hat.
    pub on_second: Memo<usize>,
    /// Projekte dieses Rechners, die nicht auf dem Server liegen. Gefüllt nur in
    /// der Desktop-App, solange jemand angemeldet ist.
    pub local_projects: RwSignal<Vec<Project>>,
    pub protection: RwSignal<Protection>,
    has_requested_protection: StoredValue<bool>,
    pub dialog: RwSignal<Option<Dialog>>,
    pub notice: RwSignal<Option<String>>,
    /// Ein Fehler, der stehen bleibt, bis man ihn schließt.
    pub alert: RwSignal<Option<String>>,
    notice_timeout: StoredValue<Option<TimeoutHandle>>,
    /// Kommt nach der laufenden Bestätigung.
    next_notice: StoredValue<Option<String>>,
}

impl AppState {
    /// Öffnet die Datenbank des Kontos im Hintergrund und beginnt danach den
    /// Abgleich.
    pub fn start(session: Session) -> Self {
        let data = RwSignal::new(Data::Loading);
        let outgoing = Outgoing::new();
        let (uploads, model_uploads) = (Uploads::new(), ModelUploads::new());
        let handed = HandedUploads::new();
        let state = Self {
            store: StoredValue::new_local(None),
            models: StoredValue::new_local(None),
            sync: StoredValue::new(None),
            data,
            projects: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => Project::all(&snapshot.current),
                    _ => Vec::new(),
                })
            }),
            inventory: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => Inventory::from_history(&snapshot.current)
                        .with_hidden(&snapshot.hidden_bookings),
                    _ => Inventory::default(),
                })
            }),
            wiki: Memo::new(move |previous: Option<&Vec<WikiEntry>>| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => {
                        let known = previous.map_or(&[][..], Vec::as_slice);
                        WikiEntry::all(&snapshot.current, known)
                    }
                    _ => Vec::new(),
                })
            }),
            plugins: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => PluginEntry::all(snapshot),
                    _ => Vec::new(),
                })
            }),
            chat: Chat::start(session, data),
            outgoing,
            uploads,
            offline: OfflineCopies::new(),
            handed,
            model_uploads,
            conflicts: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => cards(snapshot),
                    _ => Vec::new(),
                })
            }),
            open: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => open_scopes(snapshot),
                    _ => Open::new(),
                })
            }),
            refusals: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => refusals(snapshot),
                    _ => Vec::new(),
                })
            }),
            refused: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => refused_groups(snapshot),
                    _ => Vec::new(),
                })
            }),
            deleted: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => DeletedRow::all(&snapshot.current),
                    _ => Vec::new(),
                })
            }),
            deleted_meanwhile: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => DeletedMeanwhile::all(snapshot),
                    _ => Vec::new(),
                })
            }),
            device: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => snapshot.device,
                    _ => None,
                })
            }),
            account: Memo::new(move |_| {
                data.with(|data| match data {
                    Data::Ready(snapshot) => snapshot.account.clone(),
                    _ => Account::default(),
                })
            }),
            waiting: Memo::new(move |_| {
                let entries = data.with(|data| match data {
                    Data::Ready(snapshot) => snapshot.waiting.len(),
                    _ => 0,
                });
                entries
                    + outgoing.messages.read().len()
                    + uploads.waiting()
                    + handed.waiting()
                    + model_uploads.waiting.read().len()
            }),
            on_second: Memo::new(move |_| {
                session.on_second.with(|entries| {
                    data.with(|data| match data {
                        Data::Ready(snapshot) if !entries.is_empty() => {
                            snapshot.saved_on_second(entries).len()
                        }
                        _ => 0,
                    })
                })
            }),
            local_projects: RwSignal::new(Vec::new()),
            protection: RwSignal::new(Protection::Unknown),
            has_requested_protection: StoredValue::new(false),
            dialog: RwSignal::new(None),
            notice: RwSignal::new(None),
            alert: RwSignal::new(None),
            notice_timeout: StoredValue::new(None),
            next_notice: StoredValue::new(None),
        };
        if let Some(account) = session.account_id() {
            state.uploads.start(state, session, account);
        }
        chat::notify_of_news(state);
        spawn_local(async move { state.protection.set(Protection::current().await) });
        spawn_local(async move {
            match LocalStore::open(session.account_id()).await {
                Ok(store) => {
                    store.on_change_elsewhere(move || {
                        spawn_local(state.reload());
                        // Schließt sich der andere Tab, bliebe es sonst liegen.
                        state.wake_sync();
                    });
                    // Klappt es nicht, sagt das die Seite „3D“. Alles andere geht.
                    state.models.set_value(store.models().await.ok());
                    state.store.set_value(Some(store.clone()));
                    state.reload().await;
                    if session.account().is_none() {
                        return;
                    }
                    session.follow();
                    outgoing::start(state, session);
                    state.model_uploads.start(state, session);
                    chat_sync::start(state.chat, session);
                    push::start(session);
                    if let Some(store) = store.browser() {
                        let handle = sync::start(state, session, store.clone());
                        state.sync.set_value(Some(handle));
                    } else {
                        desktop::watch(state, session);
                        state.offline.watch();
                        state.handed.watch(state);
                        state.local_projects.set(desktop::local_projects().await);
                    }
                }
                Err(error) => state.data.set(Data::Failed(error)),
            }
        });
        state
    }

    pub async fn reload(self) {
        let Some(store) = self.store.get_value() else {
            return;
        };
        self.data.set(match store.load().await {
            Ok(snapshot) => Data::Ready(Box::new(snapshot)),
            Err(error) => Data::Failed(error),
        });
    }

    /// Speichert und zeigt danach den neuen Stand. Siehe [`LocalStore::write`].
    pub async fn write<E>(
        self,
        plan: impl FnMut(&History) -> Result<Vec<(ObjectRef, Action)>, E>,
    ) -> Result<Result<(), E>, StoreError> {
        let store = self.store.get_value().ok_or(StoreError::Unavailable)?;
        Ok(store.write(plan).await?.map(|snapshot| {
            self.data.set(Data::Ready(Box::new(snapshot)));
            self.request_protection();
            self.wake_sync();
        }))
    }

    /// Speichert Antworten auf Konflikte. Siehe [`LocalStore::decide`].
    pub async fn decide(self, choices: &[Choice]) -> Result<Result<(), Rejected>, StoreError> {
        let store = self.store.get_value().ok_or(StoreError::Unavailable)?;
        let result = store.decide(choices).await?;
        Ok(result.map(|snapshot| {
            self.data.set(Data::Ready(Box::new(snapshot)));
            self.wake_sync();
        }))
    }

    /// Der Speicher für 3D-Modelle. Im Verlauf stehen nur ihr Name und ihre
    /// Prüfsumme.
    pub fn models(self) -> Result<ModelStore, StoreError> {
        self.models.get_value().ok_or(StoreError::Unavailable)
    }

    /// Entfernt eine eigene Entscheidung, die nicht gilt.
    pub async fn discard_rejected(self, decision: &Decision) -> Result<(), StoreError> {
        let store = self.store.get_value().ok_or(StoreError::Unavailable)?;
        let snapshot = store.discard_rejected(decision).await?;
        self.data.set(Data::Ready(Box::new(snapshot)));
        Ok(())
    }

    /// Löscht abgelehnte Änderungen.
    pub async fn discard_refused(self, changes: &[Id]) -> Result<(), StoreError> {
        let store = self.store.get_value().ok_or(StoreError::Unavailable)?;
        store.discard_refused(changes).await?;
        self.reload().await;
        Ok(())
    }

    /// Gleicht ab jetzt mit dem Server ab, der gerade antwortet.
    pub async fn trust_new_server(self) -> Result<(), StoreError> {
        let store = self.store.get_value().ok_or(StoreError::Unavailable)?;
        store.trust_new_server().await?;
        self.wake_sync();
        Ok(())
    }

    fn wake_sync(self) {
        self.sync.with_value(|sync| {
            if let Some(sync) = sync {
                sync.wake();
            }
        });
    }

    /// Bittet beim ersten Speichern um Schutz, vorher gibt es nichts zu
    /// schützen. Je Besuch nur einmal, denn manche Browser fragen die Person.
    pub fn request_protection(self) {
        let is_open = self.protection.get_untracked() != Protection::Protected;
        if is_open && !self.has_requested_protection.get_value() {
            self.has_requested_protection.set_value(true);
            spawn_local(async move { self.protection.set(Protection::request().await) });
        }
    }

    /// Zeigt kurz eine Bestätigung.
    pub fn notify(self, text: impl Into<String>) {
        if let Some(previous) = self.notice_timeout.get_value() {
            previous.clear();
        }
        self.notice.set(Some(text.into()));
        let end = move || {
            self.notice.set(None);
            if let Some(next) = self.next_notice.try_update_value(Option::take).flatten() {
                self.notify(next);
            }
        };
        let timeout = set_timeout_with_handle(end, NOTICE_DURATION);
        self.notice_timeout.set_value(timeout.ok());
    }

    /// Für etwas, das von selbst geschehen ist. Es verdrängt keine Bestätigung,
    /// sondern kommt danach.
    pub fn notify_afterwards(self, text: impl Into<String>) {
        if self.notice.read_untracked().is_some() {
            self.next_notice.set_value(Some(text.into()));
        } else {
            self.notify(text);
        }
    }
}

/// Ordnet alle Aktionen demselben Objekt zu.
pub fn on(object: ObjectRef, actions: Vec<Action>) -> Vec<(ObjectRef, Action)> {
    actions.into_iter().map(|action| (object, action)).collect()
}

pub fn app_state() -> AppState {
    expect_context()
}
