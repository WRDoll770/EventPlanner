//! Wer angemeldet ist und ob der Hauptserver erreichbar ist.

use std::collections::BTreeSet;

use ep_core::Id;
use ep_web_store::{app::TempServer, is_desktop_app};
use leptos::{ev, prelude::*};

use crate::{api::backups::BackupReport, servers};

// Diese Namen stehen im Speicher des Browsers. Dort steht nie ein Geheimnis: Die
// Sitzung liegt in einem Cookie, das die Seite nicht lesen kann.
const ACCOUNT_ID: &str = "account-id";
const ACCOUNT_NAME: &str = "account-name";
const ACCOUNT_IS_ADMIN: &str = "account-is-admin";
const ACCOUNT_MAY_SHARE: &str = "account-may-share";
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
    Connecting,
    /// Änderungen gehen sofort in beide Richtungen.
    Online,
    Offline,
    /// Der Server ist erreichbar, kennt die Anmeldung aber nicht mehr.
    Expired,
    /// Unter der Adresse antwortet ein anderer Server als bisher.
    OtherServer,
    /// Der Abgleich scheitert an etwas anderem, siehe [`Session::problem`].
    Failing,
}

impl Connection {
    /// Warum gerade nichts geht, das nur der Server kann. `None`, wenn es geht.
    pub fn obstacle(self) -> Option<&'static str> {
        match self {
            Self::Online => None,
            Self::NoServer => Some(
                "Hier gibt es keinen Server, und ohne ihn gibt es keine Konten. Alles liegt nur \
                 auf diesem Gerät.",
            ),
            Self::Connecting => Some("Die Verbindung zum Server wird gerade aufgebaut."),
            Self::Offline => Some(
                "Du bist offline. Konten und Rechte ändert nur der Server, damit eine Änderung \
                 sofort überall gilt. Sobald die Verbindung wieder steht, geht es hier weiter.",
            ),
            Self::Expired => Some("Bitte melde dich neu an."),
            Self::OtherServer | Self::Failing => {
                Some("Der Abgleich mit dem Server ist gestört. Oben steht, woran es liegt.")
            }
        }
    }
}

/// Sitzung, mit der die Seite gerade arbeitet. Das Konto wechselt nur durch
/// Neuladen, damit nie Daten zweier Konten durcheinandergeraten.
#[derive(Clone, Copy)]
pub struct Session {
    account: StoredValue<Option<Account>>,
    /// Entscheidet nur, was die Seite anbietet. Jede Anfrage prüft der Server.
    pub is_admin: RwSignal<bool>,
    /// Gibt es hier „Kurz teilen“? Auch das entscheidet am Ende der Server.
    pub may_share: RwSignal<bool>,
    pub connection: RwSignal<Connection>,
    /// Mit dieser Adresse arbeitet die Seite gerade. Die Desktop-App nennt sie erst
    /// nach dem Start.
    pub server: RwSignal<String>,
    /// Adressen beider Hauptserver, zuerst die von Server 1. Leer, solange nur einer
    /// bekannt ist.
    pub servers: RwSignal<Vec<String>>,
    /// Kann diese Seite ohne neue Anmeldung zum anderen Hauptserver wechseln?
    pub can_switch: RwSignal<bool>,
    /// Springt gerade Server 2 ein? Dann ist nichts endgültig.
    pub is_provisional: RwSignal<bool>,
    /// Einträge, die bisher nur Server 2 hat, siehe
    /// [`Snapshot::saved_on_second`](ep_web_store::Snapshot::saved_on_second).
    pub on_second: RwSignal<BTreeSet<Id>>,
    /// Woran der Abgleich scheitert, falls die Person davon wissen muss.
    pub problem: RwSignal<Option<String>>,
    /// Nur in der Desktop-App. Im Browser bleibt es beim Hauptserver.
    pub temp_server: RwSignal<TempServer>,
    /// Nur bei Admins und erst, wenn der Server geantwortet hat.
    pub backups: RwSignal<Option<BackupReport>>,
}

impl Session {
    /// Nimmt der Server gerade Dateien an? Solange Server 2 einspringt, tut er das
    /// nicht.
    pub fn can_upload(&self) -> bool {
        self.connection.get() == Connection::Online && !self.is_provisional.get()
    }

    /// `None` heißt, dass es keinen Server gibt.
    pub fn start(account: Option<Account>) -> Self {
        if account.is_some() {
            // Nach dem Abmelden soll auch in anderen Tabs nichts mehr zu sehen sein.
            let _ = window_event_listener(ev::storage, move |event| {
                if event.key().as_deref() == Some(SIGNED_OUT) {
                    let _ = window().location().reload();
                }
            });
        }
        Self {
            connection: RwSignal::new(match account {
                Some(_) => Connection::Connecting,
                None => Connection::NoServer,
            }),
            server: RwSignal::new(if is_desktop_app() {
                String::new()
            } else {
                servers::own()
            }),
            servers: RwSignal::default(),
            // In der Desktop-App gilt die Anmeldung immer für beide.
            can_switch: RwSignal::new(is_desktop_app()),
            is_provisional: RwSignal::new(false),
            on_second: RwSignal::default(),
            is_admin: RwSignal::new(account.is_some() && read(ACCOUNT_IS_ADMIN).is_some()),
            may_share: RwSignal::new(account.is_some() && read(ACCOUNT_MAY_SHARE).is_some()),
            account: StoredValue::new(account),
            problem: RwSignal::new(None),
            temp_server: RwSignal::new(TempServer::default()),
            backups: RwSignal::new(None),
        }
    }

    pub fn account(self) -> Option<Account> {
        self.account.get_value()
    }

    pub fn account_id(self) -> Option<Id> {
        self.account().map(|account| account.id)
    }
}

pub fn use_session() -> Session {
    expect_context()
}

/// Merkt sich das Konto, damit die Seite auch ohne Netz startet.
pub fn remember(account: &Account, is_admin: bool, may_share: bool) {
    write(ACCOUNT_MAY_SHARE, may_share.then_some("1"));
    write(ACCOUNT_IS_ADMIN, is_admin.then_some("1"));
    write(ACCOUNT_ID, Some(&account.id.to_string()));
    write(ACCOUNT_NAME, Some(&account.name));
    write(NO_SERVER, None);
}

/// Beim nächsten Start ist wieder die Anmeldung nötig. Die Einträge bleiben.
pub fn forget() {
    write(ACCOUNT_ID, None);
    write(ACCOUNT_NAME, None);
    write(ACCOUNT_IS_ADMIN, None);
    write(ACCOUNT_MAY_SHARE, None);
}

/// Wie [`forget`], beendet aber auch die Arbeit in den anderen Tabs.
pub fn forget_everywhere() {
    forget();
    write(SIGNED_OUT, Some(&js_sys::Date::now().to_string()));
}

/// In der Desktop-App weiß die App, wer angemeldet ist.
pub fn remembered() -> Option<Account> {
    if is_desktop_app() {
        return None;
    }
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

pub fn read(key: &str) -> Option<String> {
    window().local_storage().ok()??.get_item(key).ok()?
}

/// Verbietet der Browser das Merken, fragt die Seite beim nächsten Start wieder
/// den Server.
pub fn write(key: &str, value: Option<&str>) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = match value {
            Some(value) => storage.set_item(key, value),
            None => storage.remove_item(key),
        };
    }
}
