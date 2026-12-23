//! Der festgelegte PC erreicht selbst einen Hauptserver und reicht andere Geräte
//! dorthin weiter.
//!
//! Er ist dann kein temporärer Server: Geräte bekommen von ihm keine Daten, nur eine
//! Leitung zum Hauptserver. Siehe `docs/TEMPORAERER-SERVER.md`, Abschnitt „Wenn der PC
//! selbst Internet hat“.

use std::sync::Arc;

use ep_discovery::Guest;
use ep_sync::{
    PublicKey,
    client::{
        Status, Way,
        lan::{BridgeTalk, Lan},
        splice,
    },
    join::Purpose,
    lan::BridgeOrder,
};
use tokio::{
    sync::{Semaphore, mpsc, watch},
    task::JoinSet,
    time::{MissedTickBehavior, interval, timeout},
};

use super::{HELP_EVERY, Helping, MAX_CARRIED, Role, Runner, TALK_AHEAD, is_direct, news};
use crate::bridge::{OPEN_TIMEOUT, allowed_server};

impl Runner {
    /// Reicht andere weiter, bis der Ausweis dieses Geräts etwas anderes sagt oder es
    /// nicht klappt. Der Aufrufer versucht es dann von vorn.
    pub(super) async fn pass_on(&self, lan: Lan, name: String, servers: &[PublicKey]) {
        // Unverschlüsselt könnte der PC mitlesen. Dann reicht er nichts weiter.
        if !has_encrypted_server(&self.main_server.borrow()) {
            return;
        }
        let _state = IsGateway::new(&self.helping);
        let pc = lan.pc.key;
        tokio::select! {
            () = self.until_other_pass(pc, servers) => {}
            () = self.serve_while_allowed(lan, &name, servers) => {}
        }
    }

    async fn serve_while_allowed(&self, lan: Lan, name: &str, servers: &[PublicKey]) {
        let lan = lan.without_projects();
        loop {
            self.until_closed(false).await;
            tokio::select! {
                () = self.until_closed(true) => {}
                () = self.serve_all(&lan, name, servers) => return,
            }
        }
    }

    async fn until_closed(&self, is_closed: bool) {
        let mut helping = self.helping.subscribe();
        let changed = helping.wait_for(|now| now.is_closed == is_closed);
        let is_gone = changed.await.is_err();
        if is_gone {
            std::future::pending().await
        }
    }

    /// Ein Admin kann einen anderen PC festlegen, und ein Ausweis läuft ab.
    async fn until_other_pass(&self, pc: ep_core::PublicKey, servers: &[PublicKey]) {
        let mut next_look = interval(HELP_EVERY);
        next_look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            next_look.tick().await;
            match self.role().await {
                Ok(Some((now, Role::Pc { lan, .. }))) if lan.pc.key == pc && now == servers => {}
                _ => return,
            }
        }
    }

    /// Endet nur, wenn es nicht klappt.
    async fn serve_all(&self, lan: &Lan, name: &str, servers: &[PublicKey]) {
        let Ok((host, _announced)) = self.open_door(servers).await else {
            return;
        };
        let (sender, mut guests) = mpsc::channel(8);
        // Endet diese Funktion, enden damit auch alle Leitungen.
        let mut lines = self.passing_on(lan.clone(), name.to_owned());
        let devices = Arc::clone(&lines.devices);
        let mut count = devices.subscribe();
        let main_server = self.main_server.clone();
        let host = host.as_gateway();
        lines.spawn(host.run(move || super::corrected_time(&main_server), sender));
        let mut browsers = std::pin::pin!(self.carry_browsers(&devices));
        loop {
            let guest = tokio::select! {
                never = &mut browsers => match never {},
                guest = guests.recv() => guest,
                () = news(&mut count) => {
                    let count = *count.borrow_and_update();
                    self.helping.send_modify(|now| now.gateway = Some(count));
                    continue;
                }
                () = lines.ended() => continue,
            };
            let Some(guest) = guest else {
                return;
            };
            lines.serve(guest);
        }
    }

    /// `name` erfahren die Geräte, die weitergereicht werden.
    pub(super) fn passing_on(&self, lan: Lan, name: String) -> PassingOn {
        PassingOn {
            lan,
            name,
            status: self.main_server.clone(),
            way: self.network.way(),
            places: Arc::new(Semaphore::new(MAX_CARRIED)),
            devices: Arc::new(watch::Sender::new(0)),
            running: JoinSet::new(),
        }
    }
}

/// Alle, die gerade über dieses Gerät zum Hauptserver kommen. Verschwindet dieser Wert,
/// enden ihre Verbindungen.
pub(super) struct PassingOn {
    lan: Lan,
    name: String,
    status: watch::Receiver<Status>,
    way: Arc<dyn Way>,
    places: Arc<Semaphore>,
    devices: Arc<watch::Sender<u32>>,
    running: JoinSet<()>,
}

impl PassingOn {
    pub(super) fn serve(&mut self, guest: Guest) {
        let status = self.status.clone();
        match &guest.purpose {
            Purpose::Reach(server) => {
                let (server, places) = (server.clone(), Arc::clone(&self.places));
                let way = Arc::clone(&self.way);
                self.running.spawn(async move {
                    // Zu viele auf einmal. Das Gerät versucht es später wieder.
                    if let Ok(_place) = places.try_acquire() {
                        reach(guest, &status, &*way, &server).await;
                    }
                });
            }
            Purpose::Sync => {
                let (lan, name) = (self.lan.clone(), self.name.clone());
                let present = Present::new(&self.devices);
                self.running.spawn(async move {
                    let _present = present;
                    attend(guest, lan, status, name).await;
                });
            }
            // Alles andere lehnt schon der Beitritt ab.
            _ => {}
        }
    }

    /// Läuft daneben, solange dieser Wert besteht.
    pub(super) fn spawn(&mut self, task: impl Future<Output = ()> + Send + 'static) {
        self.running.spawn(task);
    }

    /// Räumt eine beendete Verbindung weg.
    pub(super) async fn ended(&mut self) {
        if self.running.join_next().await.is_none() {
            std::future::pending().await
        }
    }

    pub(super) fn devices(&self) -> u32 {
        *self.devices.borrow()
    }
}

/// Sagt dem Gerät, ob es gerade weitergeht, bis die Verbindung endet.
async fn attend(guest: Guest, lan: Lan, mut status: watch::Receiver<Status>, name: String) {
    let (orders, outgoing) = mpsc::channel(TALK_AHEAD);
    // Meldungen des Geräts spielen hier keine Rolle. Ohne Empfänger verfallen sie.
    let (incoming, _) = mpsc::channel(1);
    let talk = BridgeTalk { outgoing, incoming };
    let revision = watch::Sender::new(0);
    let telling = async {
        let mut told = None;
        loop {
            let through = is_direct(&status.borrow_and_update()).then(|| name.clone());
            if told.as_ref() != Some(&through) {
                if orders
                    .send(BridgeOrder::Through(through.clone()))
                    .await
                    .is_err()
                {
                    std::future::pending::<()>().await;
                }
                told = Some(through);
            }
            news(&mut status).await;
        }
    };
    tokio::select! {
        _ = lan.serve(guest.stream, &guest.pass, &revision, talk) => {}
        () = telling => {}
    }
}

/// Öffnet die Leitung zum Hauptserver `asked` und reicht alles unverändert weiter.
async fn reach(guest: Guest, status: &watch::Receiver<Status>, way: &dyn Way, asked: &str) {
    let Some(server) = allowed_server(&status.borrow(), asked) else {
        return;
    };
    if let Ok(Ok(line)) = timeout(OPEN_TIMEOUT, way.open(&server)).await {
        splice(guest.stream, line).await;
    }
}

pub(super) fn has_encrypted_server(status: &Status) -> bool {
    let mut known = status.servers.iter().chain([&status.address]);
    known.any(|known| known.starts_with("https://"))
}

/// Solange dieser Wert besteht, ist dieses Gerät der festgelegte PC und hat selbst eine
/// Verbindung.
struct IsGateway(Arc<watch::Sender<Helping>>);

impl IsGateway {
    fn new(helping: &Arc<watch::Sender<Helping>>) -> Self {
        helping.send_modify(|now| now.gateway = Some(0));
        Self(Arc::clone(helping))
    }
}

impl Drop for IsGateway {
    fn drop(&mut self) {
        self.0.send_modify(|now| now.gateway = None);
    }
}

/// Zählt ein verbundenes Gerät, bis dieser Wert verschwindet.
pub(super) struct Present(Arc<watch::Sender<u32>>);

impl Present {
    pub(super) fn new(devices: &Arc<watch::Sender<u32>>) -> Self {
        devices.send_modify(|devices| *devices += 1);
        Self(Arc::clone(devices))
    }
}

impl Drop for Present {
    fn drop(&mut self) {
        self.0.send_modify(|devices| *devices -= 1);
    }
}
