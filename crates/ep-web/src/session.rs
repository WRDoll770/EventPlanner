//! Wer angemeldet ist und ob der Hauptserver erreichbar ist.

use std::time::Duration;

use ep_core::Id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::api::{self, ApiError};

/// So oft fragt die Seite nach, solange sie offline ist.
const RETRY_PAUSE: Duration = Duration::from_secs(30);

// Diese Namen stehen im Speicher des Browsers. Dort steht nie ein Geheimnis: Die
// Sitzung liegt in einem Cookie, das die Seite nicht lesen kann.
const ACCOUNT_ID: &str = "account-id";
const ACCOUNT_NAME: &str = "account-name";
/// Gesetzt, wenn es unter dieser Adresse nur die Website gibt.
const NO_SERVER: &str = "no-server";
/// Wann zuletzt jemand abgemeldet wurde. Andere Tabs erfahren es dadurch.
const SIGNED_OUT: &str = "signed-out";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: Id,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    /// Die Website läuft für sich allein, ohne Hauptserver und Konto.
    NoServer,
    Online,
    Offline,
    /// Der Server ist erreichbar, kennt die Anmeldung aber nicht mehr.
    Expired,
}

/// Sitzung, mit der die Seite gerade arbeitet. Das Konto wechselt nur durch
/// Neuladen, damit nie Daten zweier Konten durcheinandergeraten.
#[derive(Clone, Copy)]
pub struct Session {
    account: StoredValue<Option<Account>>,
    pub connection: RwSignal<Connection>,
}

impl Session {
    /// Beginnt zu arbeiten und behält die Verbindung im Blick. `None` heißt, dass
    /// es keinen Server gibt.
    pub fn start(account: Option<Account>, connection: Connection) -> Self {
        let session = Self {
            account: StoredValue::new(account),
            connection: RwSignal::new(connection),
        };
        if session.account().is_some() {
            session.watch();
        }
        session
    }

    pub fn account(self) -> Option<Account> {
        self.account.get_value()
    }

    pub fn account_id(self) -> Option<Id> {
        self.account().map(|account| account.id)
    }

    fn watch(self) {
        let check = move || spawn_local(self.check());
        check();
        let listeners = [
            window_event_listener(ev::online, move |_| check()),
            window_event_listener(ev::offline, move |_| check()),
            window_event_listener(ev::focus, move |_| check()),
            // Nach dem Abmelden soll auch in anderen Tabs nichts mehr zu sehen sein.
            window_event_listener(ev::storage, move |event| {
                if event.key().as_deref() == Some(SIGNED_OUT) {
                    let _ = window().location().reload();
                }
            }),
        ];
        let timer = set_interval_with_handle(
            move || {
                if self.connection.get_untracked() == Connection::Offline {
                    check();
                }
            },
            RETRY_PAUSE,
        );
        on_cleanup(move || {
            listeners.into_iter().for_each(|listener| listener.remove());
            if let Ok(timer) = timer {
                timer.clear();
            }
        });
    }

    async fn check(self) {
        let connection = match api::session().await {
            Ok(account) if Some(account.id) != self.account_id() => {
                // In einem anderen Tab hat sich jemand anderes angemeldet.
                Connection::Expired
            }
            Ok(account) => {
                remember(&account);
                Connection::Online
            }
            Err(ApiError::NotSignedIn) => Connection::Expired,
            Err(_) => Connection::Offline,
        };
        self.connection.set(connection);
    }
}

pub fn use_session() -> Session {
    expect_context()
}

/// Merkt sich das Konto, damit die Seite auch ohne Netz startet.
pub fn remember(account: &Account) {
    write(ACCOUNT_ID, Some(&account.id.to_string()));
    write(ACCOUNT_NAME, Some(&account.name));
    write(NO_SERVER, None);
}

/// Beim nächsten Start ist wieder die Anmeldung nötig. Die Einträge bleiben.
pub fn forget() {
    write(ACCOUNT_ID, None);
    write(ACCOUNT_NAME, None);
}

/// Wie [`forget`], beendet aber auch die Arbeit in den anderen Tabs.
pub fn forget_everywhere() {
    forget();
    write(SIGNED_OUT, Some(&js_sys::Date::now().to_string()));
}

pub fn remembered() -> Option<Account> {
    Some(Account {
        id: read(ACCOUNT_ID)?.parse().ok()?,
        name: read(ACCOUNT_NAME)?,
    })
}

pub fn remember_no_server() {
    write(NO_SERVER, Some("1"));
}

pub fn has_no_server() -> bool {
    read(NO_SERVER).is_some()
}

fn read(key: &str) -> Option<String> {
    window().local_storage().ok()??.get_item(key).ok()?
}

/// Verbietet der Browser das Merken, fragt die Seite beim nächsten Start wieder
/// den Server.
fn write(key: &str, value: Option<&str>) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = match value {
            Some(value) => storage.set_item(key, value),
            None => storage.remove_item(key),
        };
    }
}
