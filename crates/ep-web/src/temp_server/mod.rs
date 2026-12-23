//! Der PC, der ohne Hauptserver einspringt: ihn festlegen, an ihm Geräte
//! hereinlassen und sehen, womit man gerade verbunden ist.

mod choice;
mod devices;
mod hint;
mod website;

use ep_web_store::app::{LocalDeviceState, TempServer, TempServerState};
use leptos::prelude::*;

use crate::{
    access::Locked,
    session::{Connection, use_session},
};
use choice::Choice;
use devices::Devices;
use website::Website;

pub use hint::TempServerHint;

/// Gibt es an diesem PC etwas über Geräte zu entscheiden?
pub fn has_devices(temp_server: &TempServer) -> bool {
    temp_server.state == TempServerState::Hosting || !temp_server.devices.is_empty()
}

/// So viele Geräte möchten gerade herein. Ist der Hauptserver zurück, wartet
/// niemand mehr.
pub fn open_requests(temp_server: &TempServer) -> usize {
    if temp_server.state != TempServerState::Hosting {
        return 0;
    }
    let devices = temp_server.devices.iter().map(|device| device.state);
    let browsers = temp_server.website.browsers.iter();
    let states = devices.chain(browsers.map(|browser| browser.state));
    states
        .filter(|state| *state == LocalDeviceState::Requested)
        .count()
}

/// Was die Anzeige der Verbindung statt „Offline“ sagt.
pub fn place_text(connection: Connection, state: &TempServerState) -> Option<&'static str> {
    // Während die App den Hauptserver wieder versucht, ändert sich hier nichts.
    if !matches!(connection, Connection::Offline | Connection::Connecting) {
        return None;
    }
    match state {
        TempServerState::Unused | TempServerState::Failed(_) => None,
        TempServerState::Hosting => Some("Dieser PC ist der temporäre Server"),
        TempServerState::Searching => Some("Offline, sucht den temporären Server"),
        TempServerState::Waiting => Some("Offline, wartet auf Einlass"),
        TempServerState::Connected => Some("Über den temporären Server verbunden"),
        TempServerState::Refused(_) => Some("Offline, nicht eingelassen"),
    }
}

#[component]
pub fn TempServerPage() -> impl IntoView {
    document().set_title("Temporärer Server, Event Planner");
    let session = use_session();
    let has_devices = Memo::new(move |_| session.temp_server.with(has_devices));
    let is_hosting =
        Memo::new(move |_| session.temp_server.read().state == TempServerState::Hosting);
    let is_admin = session.is_admin;
    view! {
        <h1>"Temporärer Server"</h1>
        <p class="soft">
            "Ist kein Hauptserver erreichbar, übernimmt nach 30 Sekunden ein PC im lokalen Netz. "
            "Die Desktop-Apps im selben Netz finden ihn von selbst und arbeiten über ihn weiter."
        </p>
        <Show when=move || has_devices.get()>
            <Devices />
        </Show>
        <Show when=move || is_hosting.get()>
            <Website />
        </Show>
        <Show
            when=move || is_admin.get()
            fallback=move || {
                (!has_devices.get())
                    .then(|| view! { <Locked text="Welcher PC einspringt, legen nur Admins fest." /> })
            }
        >
            <Choice />
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use ep_web_store::app::{LanWebsite, LocalBrowser, LocalDevice};

    use super::*;

    fn with_devices(state: TempServerState, states: &[LocalDeviceState]) -> TempServer {
        let devices = states.iter().map(|state| LocalDevice {
            id: "7".to_owned(),
            name: "Alex".to_owned(),
            state: *state,
        });
        TempServer {
            state,
            devices: devices.collect(),
            website: LanWebsite::default(),
        }
    }

    #[test]
    fn only_open_requests_at_the_running_pc_count() {
        use LocalDeviceState::{Accepted, Blocked, Rejected, Requested};
        let all = [Requested, Accepted, Rejected, Blocked, Requested];
        let mut hosting = with_devices(TempServerState::Hosting, &all);
        assert_eq!(open_requests(&hosting), 2);
        hosting.website.browsers = vec![LocalBrowser {
            id: "8".to_owned(),
            name: "Handy".to_owned(),
            code: "0412".to_owned(),
            state: Requested,
        }];
        assert_eq!(open_requests(&hosting), 3);
        assert!(has_devices(&hosting));
        let over = with_devices(TempServerState::Unused, &all);
        assert_eq!(open_requests(&over), 0);
        // Entsperren geht auch zwischen zwei Ausfällen.
        assert!(has_devices(&over));
        assert!(has_devices(&with_devices(TempServerState::Hosting, &[])));
        assert!(!has_devices(&TempServer::default()));
    }

    #[test]
    fn main_server_goes_before_the_temporary_one() {
        let connected = TempServerState::Connected;
        for connection in [
            Connection::Online,
            Connection::Expired,
            Connection::OtherServer,
            Connection::Failing,
            Connection::NoServer,
        ] {
            assert_eq!(place_text(connection, &connected), None);
        }
        for connection in [Connection::Offline, Connection::Connecting] {
            assert!(place_text(connection, &connected).is_some());
            assert_eq!(place_text(connection, &TempServerState::Unused), None);
        }
    }
}
