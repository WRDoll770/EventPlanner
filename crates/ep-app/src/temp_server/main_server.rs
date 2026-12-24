//! Wann dieses Gerät ohne Hauptserver weitermacht und wann es zu ihm zurückkehrt.

use ep_core::{Contact, SwitchTimes, temporary_server_should_run};
use ep_sync::client::{Link, Problem, Status};
use tokio::{
    sync::watch,
    time::{Instant, sleep},
};

use super::news;

/// Wie lange schon ein Hauptserver da ist oder beide weg sind.
///
/// Zwischen Server 1 und 2 wählt nur der Abgleich. Er ist erst getrennt, wenn er
/// keinen von beiden erreicht, deshalb zählt hier allein sein Zustand.
pub(super) struct MainServer {
    status: watch::Receiver<Status>,
    times: SwitchTimes,
    is_reachable: bool,
    since: Instant,
}

impl MainServer {
    /// Bis zum ersten Kontakt gilt er als nicht erreichbar.
    pub(super) fn new(status: watch::Receiver<Status>, times: SwitchTimes) -> Self {
        Self {
            status,
            times,
            is_reachable: false,
            since: Instant::now(),
        }
    }

    /// Wartet, bis der temporäre Server laufen soll, oder mit `running`, bis er
    /// nicht mehr laufen soll. Abbrechen und neu aufrufen ist jederzeit möglich.
    pub(super) async fn until_switch(&mut self, running: bool) {
        loop {
            self.update();
            let time = self.since.elapsed();
            let contact = if self.is_reachable {
                Contact::ReachableFor(time)
            } else {
                Contact::UnreachableFor(time)
            };
            if temporary_server_should_run(running, contact, None, self.times) != running {
                return;
            }
            let needed = if running {
                self.times.back
            } else {
                self.times.to_temporary
            };
            let is_counting = self.is_reachable == running;
            tokio::select! {
                () = news(&mut self.status) => {}
                () = sleep(needed.saturating_sub(time)), if is_counting => {}
            }
        }
    }

    /// Wartet, bis der Hauptserver erreichbar ist, und sei es nur kurz.
    ///
    /// Dabei kann ein neuer Ausweis gekommen sein. Danach zählt die Zeit bis zum
    /// Einspringen von vorn.
    pub(super) async fn until_contact(&mut self) {
        loop {
            self.update();
            if self.is_reachable {
                return;
            }
            news(&mut self.status).await;
        }
    }

    fn update(&mut self) {
        let status = self.status.borrow_and_update();
        let is_reachable = match &status.link {
            // Ob der Versuch klappt, zeigt sich erst danach.
            Link::Connecting => return,
            // Über ein anderes Gerät erreicht es ihn nur, solange der PC läuft.
            Link::Online => !status.is_detour,
            // Wer eine Antwort bekommt, und sei es eine Ablehnung, hat keinen
            // Ausfall. Sonst käme ein gesperrtes Konto über den PC weiter.
            Link::Offline(problem) | Link::Stopped(problem) => {
                !matches!(**problem, Problem::Unreachable(_) | Problem::Lost)
            }
        };
        drop(status);
        if is_reachable != self.is_reachable {
            self.is_reachable = is_reachable;
            self.since = Instant::now();
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{collections::BTreeSet, sync::Arc, time::Duration};

    use ep_sync::Fault;
    use tokio::time::timeout;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    pub(in super::super) fn status(link: Link) -> Status {
        Status {
            link,
            address: "https://planer.example.com".to_owned(),
            servers: Vec::new(),
            is_provisional: false,
            is_detour: false,
            is_sync_only: false,
            on_second: BTreeSet::new(),
            clock: None,
            revision: 0,
        }
    }

    fn lost() -> Link {
        Link::Offline(Arc::new(Problem::Lost))
    }

    /// Ändert sich nichts, vergeht hier keine echte Zeit.
    async fn switches_within(main: &mut MainServer, running: bool, time: Duration) -> bool {
        timeout(time, main.until_switch(running)).await.is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn pc_takes_over_after_30_seconds_without_the_main_server() {
        let (sender, receiver) = watch::channel(status(Link::Connecting));
        let mut main = MainServer::new(receiver, SwitchTimes::default());
        assert!(!switches_within(&mut main, false, 29 * SECOND).await);
        // Weitere Versuche ändern nichts daran, dass er weg ist.
        for link in [lost(), Link::Connecting, lost()] {
            sender.send_replace(status(link));
        }
        assert!(switches_within(&mut main, false, 2 * SECOND).await);
    }

    #[tokio::test(start_paused = true)]
    async fn short_interruptions_change_nothing() {
        let (sender, receiver) = watch::channel(status(Link::Online));
        let mut main = MainServer::new(receiver, SwitchTimes::default());
        for _ in 0..10 {
            assert!(!switches_within(&mut main, false, 100 * SECOND).await);
            sender.send_replace(status(lost()));
            assert!(!switches_within(&mut main, false, 29 * SECOND).await);
            sender.send_replace(status(Link::Connecting));
            sender.send_replace(status(Link::Online));
        }
        // Zurück geht es erst nach 60 Sekunden am Stück.
        for _ in 0..3 {
            assert!(!switches_within(&mut main, true, 59 * SECOND).await);
            sender.send_replace(status(lost()));
            assert!(!switches_within(&mut main, true, 100 * SECOND).await);
            sender.send_replace(status(Link::Online));
        }
        assert!(switches_within(&mut main, true, 61 * SECOND).await);
    }

    #[tokio::test(start_paused = true)]
    async fn server_that_refuses_this_device_is_not_gone() {
        let problems = [
            Problem::NotSignedIn,
            Problem::OtherServer,
            Problem::Fault(Fault::Internal),
        ];
        for problem in problems {
            let (sender, receiver) = watch::channel(status(Link::Connecting));
            let mut main = MainServer::new(receiver, SwitchTimes::default());
            sender.send_replace(status(Link::Stopped(Arc::new(problem))));
            // Danach meldet sich der Abgleich nicht mehr.
            drop(sender);
            assert!(!switches_within(&mut main, false, 1_000 * SECOND).await);
            assert!(switches_within(&mut main, true, 61 * SECOND).await);
        }
    }
}
