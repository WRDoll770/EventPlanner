//! Mit welchem Hauptserver die Website gerade spricht.
//!
//! Die Seite bleibt immer auf der Adresse, von der sie stammt, denn nur dort gibt der
//! Browser ihre Daten heraus. Fällt dieser Server aus, gehen alle Anfragen an den
//! anderen. Die Regeln dafür stehen in [`ServerChoice`].

use std::{cell::RefCell, time::Duration};

use ep_core::{Connection as Role, ServerList, SwitchTimes};
use ep_sync::{ServerChoice, is_same_address};
use futures_util::future::{Either, select};
use leptos::prelude::*;

use crate::{
    api::{self, ApiError},
    browser::sleep,
    session::Session,
};

/// So oft fragt die Seite, ob ein Hauptserver noch da ist. Nur nötig, wenn es zwei
/// gibt.
const PROBE_EVERY: Duration = Duration::from_secs(5);
/// So lange darf ein Server für diese Antwort brauchen.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Solange der andere Server noch nicht bereit ist, fragt die Seite ihn nur jedes
/// sechste Mal.
const ROUNDS_BETWEEN_OFFERS: u32 = 6;

thread_local! {
    /// `None` heißt: der Server, von dem die Seite stammt.
    static CURRENT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Von hier stammt die Seite, zum Beispiel `https://s1.example.com`.
pub fn own() -> String {
    window().location().origin().unwrap_or_default()
}

/// Ab jetzt gehen alle Anfragen an diesen Server.
pub fn use_server(address: &str) {
    let other = (!is_same_address(address, &own())).then(|| address.to_owned());
    CURRENT.set(other);
}

/// Der Server für die nächste Anfrage. `None`, wenn die Seite von ihm stammt.
pub fn current() -> Option<String> {
    CURRENT.with_borrow(Clone::clone)
}

/// Die ganze Adresse von `path` auf dem Server `address`.
pub fn url(address: Option<&str>, path: &str) -> String {
    match address {
        Some(address) => {
            let (address, path) = (address.trim_end_matches('/'), path.trim_start_matches('/'));
            format!("{address}/{path}")
        }
        None => path.to_owned(),
    }
}

/// Der Anfang für die eigene Adresse der Seite.
pub fn choice(list: Option<&ServerList>) -> ServerChoice {
    let list = list.filter(|list| knows_page(list));
    ServerChoice::new(vec![own()], list, SwitchTimes::default(), now())
}

/// Nach jedem Verbinden mit `address`.
pub fn connected(choice: &mut ServerChoice, list: Option<&ServerList>, address: &str) {
    match list {
        // Diese Adresse ist keinem der Server bekannt. Der andere ließe die Seite
        // nicht zu.
        Some(list) if !knows_page(list) => *choice = self::choice(None),
        list => choice.connected(list, address, now()),
    }
}

fn knows_page(list: &ServerList) -> bool {
    addresses(list)
        .iter()
        .any(|address| is_same_address(address, &own()))
}

/// Adressen beider Server, zuerst die von Server 1.
pub fn addresses(list: &ServerList) -> Vec<String> {
    let servers = [Some(list.first()), list.second()].into_iter().flatten();
    servers.map(|server| server.address.clone()).collect()
}

/// Zeit seit dem Laden der Seite. Anders als die Uhrzeit springt sie nie.
pub fn now() -> Duration {
    let millis = window().performance().map_or(0.0, |clock| clock.now());
    Duration::from_millis(millis as u64)
}

/// Kehrt zurück, sobald die Seite zum anderen Hauptserver wechseln soll. Läuft
/// neben einer offenen Verbindung.
pub async fn watch(session: Session, choice: &mut ServerChoice) {
    if choice.other().is_none() {
        return std::future::pending().await;
    }
    // Dafür müssen beide erreichbar sein, also nicht erst beim Ausfall.
    ask_other(session, choice, true).await;
    for round in 1.. {
        sleep(PROBE_EVERY).await;
        let asked = now();
        let is_answering = within(api::server_info()).await.is_ok();
        choice.observe(choice.current(), is_answering, asked);
        let is_due = !session.can_switch.get_untracked() && round % ROUNDS_BETWEEN_OFFERS == 0;
        if !is_answering || is_due || choice.current() == Role::Second {
            ask_other(session, choice, is_answering).await;
        }
        if choice.choose(now()) {
            return;
        }
    }
}

/// Fragt den anderen Server, ob die Seite dort weiterarbeiten könnte.
///
/// Mit `may_hand_over` nimmt sie dabei ihre Anmeldung mit, falls er sie noch nicht
/// kennt. Das geht nur über den Server, mit dem sie gerade arbeitet.
pub async fn ask_other(session: Session, choice: &mut ServerChoice, may_hand_over: bool) {
    let Some((server, address)) = choice.other() else {
        return;
    };
    let asked = now();
    let knows_account = async || {
        let info = within(api::session_at(address)).await?;
        if Some(info.account.id) == session.account_id() {
            Ok(())
        } else {
            Err(ApiError::NotSignedIn)
        }
    };
    let mut result = knows_account().await;
    if may_hand_over && result == Err(ApiError::NotSignedIn) {
        result = match within(api::hand_over_session(address)).await {
            // Ob der Browser das Cookie genommen hat, zeigt erst die nächste Frage.
            Ok(()) => knows_account().await,
            Err(error) => Err(error),
        };
    }
    // Ist er nur gerade aus, kann die Seite später trotzdem zu ihm.
    if result.is_ok() || result == Err(ApiError::NotSignedIn) {
        session.can_switch.set(result.is_ok());
    }
    let time = if result.is_ok() { now() } else { asked };
    choice.observe(server, result.is_ok(), time);
}

async fn within<T>(work: impl Future<Output = Result<T, ApiError>>) -> Result<T, ApiError> {
    match select(Box::pin(work), Box::pin(sleep(PROBE_TIMEOUT))).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(ApiError::Unreachable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_belong_to_the_chosen_server() {
        for path in ["api/session", "/api/session"] {
            assert_eq!(url(None, path), path);
            for address in ["https://s2.example.com", "https://s2.example.com/"] {
                let expected = "https://s2.example.com/api/session";
                assert_eq!(url(Some(address), path), expected);
            }
        }
    }
}
