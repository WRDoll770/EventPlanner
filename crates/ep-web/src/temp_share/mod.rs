//! Tempshare: Dateien kurz weitergeben, solange die Seite offen ist. Die Dateien
//! bleiben auf diesem Gerät, der Server reicht sie nur durch.

mod card;
mod connection;
mod form;
mod local_address;
mod page;
mod place;
mod qr;
mod shares;

use std::{collections::HashMap, time::Duration};

use ep_sync::temp_share::{DeviceMessage, Link, ShareKey};
use ep_web_store::{StoreError, is_desktop_app, local_time, random_bytes};
use futures_channel::mpsc::{UnboundedSender, unbounded};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::session::{self, Connection, Session};
use shares::{Share, Shares, millis};

pub use page::SharePage;

/// Etwas Neues für die laufende Verbindung.
enum Nudge {
    /// Geht ohne Verbindung verloren, die nächste beginnt mit dem ganzen Stand.
    Send(DeviceMessage),
    /// Die Person hat etwas beendet.
    Ended,
    /// Das Netz war weg. Der alten Verbindung ist nicht mehr zu trauen.
    Reconnect,
}

/// Alles Geteilte. Es gehört zur ganzen App, damit es beim Wechsel der Seite
/// weiterläuft.
#[derive(Clone, Copy)]
pub struct Sharing {
    pub shares: RwSignal<Shares>,
    // Dateien des Browsers sind an diesen Thread gebunden.
    files: StoredValue<HashMap<Link, Vec<web_sys::File>>, LocalStorage>,
    is_connected: RwSignal<bool>,
    /// Ist die Verbindung weg oder gar nicht erst zustande gekommen?
    is_broken: RwSignal<bool>,
    /// Woran die Verbindung scheitert, falls es nicht am Netz liegt.
    problem: RwSignal<Option<String>>,
    /// Adresse des Servers im lokalen Netz, falls ein Admin eine eingetragen hat.
    local_address: RwSignal<Option<String>>,
    nudges: StoredValue<UnboundedSender<Nudge>>,
}

pub fn use_sharing() -> Sharing {
    expect_context()
}

impl Sharing {
    /// Verbindet sich erst, wenn es etwas zu teilen gibt.
    pub fn start(session: Session) -> Self {
        let (sender, nudges) = unbounded();
        let sharing = Self {
            shares: RwSignal::new(Shares::default()),
            files: StoredValue::new_local(HashMap::new()),
            is_connected: RwSignal::new(false),
            is_broken: RwSignal::new(false),
            problem: RwSignal::new(None),
            local_address: RwSignal::new(None),
            nudges: StoredValue::new(sender),
        };
        if is_desktop_app() || session.account().is_none() {
            return sharing;
        }
        spawn_local(connection::run(sharing, session, nudges));
        let server = Memo::new(move |_| session.server.get());
        Effect::new(move |previous: Option<()>| {
            server.track();
            // Der neue Server kennt die Links noch nicht.
            if previous.is_some() {
                sharing.nudge(Nudge::Reconnect);
            }
        });
        Effect::new(move |was_online: Option<bool>| {
            let is_online = session.connection.get() == Connection::Online;
            if is_online && was_online == Some(false) {
                sharing.nudge(Nudge::Reconnect);
            }
            is_online
        });
        let warning = window_event_listener(ev::beforeunload, move |event| {
            // Nach dem Abmelden lädt die Seite neu, dann ist nichts mehr zu retten.
            if sharing.is_busy() && session::remembered().is_some() {
                event.prevent_default();
                // Ältere Browser fragen nur hiermit nach.
                event.set_return_value("Dateien werden noch geteilt");
            }
        });
        on_cleanup(move || warning.remove());
        sharing
    }

    /// Bräche beim Schließen der Seite etwas ab?
    pub fn is_busy(self) -> bool {
        self.shares.read_untracked().is_busy(local_time())
    }

    fn add(
        self,
        files: Vec<web_sys::File>,
        password: Option<String>,
        duration: Duration,
    ) -> Result<Link, StoreError> {
        let key = ShareKey::from_bytes(random_bytes()?);
        let offered = files.iter().map(connection::describe).collect();
        let share = Share::new(key, offered, password, duration);
        let link = share.link;
        self.files.update_value(|all| {
            all.insert(link, files);
        });
        self.shares.update(|shares| shares.add(share));
        let offer = self.shares.read_untracked().offer(link, local_time());
        if let Some(offer) = offer {
            self.nudge(Nudge::Send(offer));
        }
        Ok(link)
    }

    fn extend(self, link: Link, duration: Duration) {
        let duration_ms = millis(duration);
        self.nudge(Nudge::Send(DeviceMessage::Extend { link, duration_ms }));
    }

    /// Beendet das Teilen, falls es noch läuft, und nimmt es aus der Liste.
    fn remove(self, link: Link) {
        self.shares.update(|shares| shares.remove(link));
        self.files.update_value(|all| {
            all.remove(&link);
        });
        self.nudge(Nudge::Ended);
    }

    fn file(self, link: Link, number: usize) -> Option<web_sys::File> {
        self.files
            .with_value(|all| all.get(&link)?.get(number).cloned())
    }

    fn nudge(self, nudge: Nudge) {
        self.nudges.with_value(|nudges| {
            let _ = nudges.unbounded_send(nudge);
        });
    }
}
