//! Was die App neben dem Abgleich im Blick behält.

use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use ep_sync::client::{self, Status};
use tokio::{
    sync::{Notify, watch},
    time::{Interval, MissedTickBehavior, interval},
};

use super::Shared;
use crate::{
    lan_files::LanFiles, pass, server::Http, temp_server::corrected_time, workspace::Workspace,
};

/// So oft fragt die App nach Rechten und Namen.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// Beim Verbinden fragt der Server bei Keycloak nach, ob sich Rollen geändert haben.
/// Das Ergebnis holt die App kurz danach.
const FIRST_CHECK: Duration = Duration::from_secs(3);

/// Meldet der Oberfläche, was sich beim Abgleich tut, und hält Rechte, Namen und
/// Ausweis aktuell.
pub(super) async fn watch_sync(
    shared: Weak<Shared>,
    workspace: Workspace,
    mut status: watch::Receiver<Status>,
    http: Http,
    session: String,
    lan_files: Arc<LanFiles>,
    lan_stock: Arc<Notify>,
) {
    let mut revision = 0;
    let mut was_online = false;
    let mut next_check = regular_checks();
    loop {
        let is_check = tokio::select! {
            changed = status.changed() => match changed {
                Ok(()) => false,
                Err(_) => return,
            },
            _ = next_check.tick() => true,
        };
        let (is_connected, new_revision, is_online, address, servers) = {
            let status = status.borrow_and_update();
            let is_connected = matches!(status.link, client::Link::Online);
            // Manchmal läuft über einen Umweg nur der Abgleich, keine andere Anfrage.
            let is_online = is_connected && !status.is_sync_only;
            (
                is_connected,
                status.revision,
                is_online,
                status.address.clone(),
                status.servers.clone(),
            )
        };
        if !is_check {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            shared.announce(new_revision != revision);
        }
        revision = new_revision;
        if is_connected
            && let Some(shared) = shared.upgrade()
            && let Some(online) = &shared.current.read().await.online
        {
            // Geteilt wird immer über den Server, mit dem auch der Abgleich arbeitet.
            let _ = online.sharing.shares.use_server(&address);
            if is_online && !was_online {
                online.sharing.shares.wake();
            }
        }
        if is_check || (is_online && !was_online) {
            // Eine Anfrage kann lange dauern. Hielte sie `shared` fest, liefen Abgleich
            // und temporärer Server nach dem Schließen weiter.
            let account = http.account(&address, &session).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            // Ohne Netz bleibt der letzte bekannte Stand.
            if let Ok(Some(account)) = account {
                shared.update_account(&session, account).await;
            }
            drop(shared);
            // Klappt es nicht, gilt der bisherige Ausweis bis zu seinem Ablauf.
            let Workspace { store, author, .. } = &workspace;
            let _ = pass::refresh(&http, store, *author, &address, &session).await;
            let now = corrected_time(&status);
            // Ebenso gilt die bisherige Schlüsselliste weiter.
            let _ =
                pass::refresh_message_keys(&http, store, *author, &address, &session, now).await;
            // Und die bisherigen Dateilisten.
            let _ = lan_files.refresh(&http, &address, &session).await;
            lan_stock.notify_one();
        }
        if is_online && !was_online {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            shared.save_servers(&session, &servers).await;
            next_check.reset_after(FIRST_CHECK);
        }
        was_online = is_online;
    }
}

/// Holt Versäumtes nicht nach. Sonst fragte die App nach dem Ruhezustand den Server
/// hundertfach ohne Pause.
fn regular_checks() -> Interval {
    let mut checks = interval(CHECK_EVERY);
    checks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    checks
}

#[cfg(test)]
mod tests {
    use tokio::time::{advance, timeout};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn missed_checks_are_not_made_up_for() {
        let mut checks = regular_checks();
        checks.tick().await;
        advance(100 * CHECK_EVERY).await;
        checks.tick().await;
        let next = timeout(CHECK_EVERY / 2, checks.tick()).await;
        assert!(next.is_err());
    }
}
