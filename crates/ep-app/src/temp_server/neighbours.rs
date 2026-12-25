//! Den Hauptserver über irgendeine andere App im Netz erreichen, wenn der festgelegte
//! PC fehlt.
//!
//! Wer keinen Hauptserver erreicht, meldet sich als suchend. Eine App mit Internet fragt
//! dann ihre Person, und erst nach dem Ja meldet sie sich selbst. Beide prüfen sich mit
//! ihren Karten, siehe [`ep_sync::DeviceCard`]. Siehe `docs/TEMPORAERER-SERVER.md`,
//! Abschnitt „Wenn der PC fehlt“.

use std::{
    collections::BTreeSet,
    convert::Infallible,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use ep_core::{Id, TempServerPc};
use ep_discovery::{Host, Identity, JoinDesk, PcStream, join_neighbour};
use ep_json::TempServerState;
use ep_sync::{
    PublicKey, SecretKey, SignedPass,
    client::{
        Line, Opening, Status, Way,
        lan::{BridgeTalk, Lan, LanStatus},
        splice,
    },
    join::Purpose,
    lan::BridgeOrder,
};
use tokio::{
    io::duplex,
    sync::{mpsc, watch},
    task::spawn_blocking,
    time::{MissedTickBehavior, interval, sleep, timeout},
};

use super::{
    FIRST_PAUSE, FORGET_AFTER_MS, HELP_EVERY, MainServer, NEXT_TRY, Nearness, Quietly, Runner,
    TALK_AHEAD, corrected_time, gateway::has_encrypted_server, news,
};

/// Unter diesen festen Kennungen melden sich Apps im Netz. Ihre eigene verraten sie damit
/// nicht.
const SEEKING: Id = Id::from_u128(0x6570_7365_656b_696e_675f_7631_0000_0001);
const HELPING: Id = Id::from_u128(0x6570_6865_6c70_696e_675f_7631_0000_0002);
/// Wer sucht, nimmt keine Verbindungen an. Eine Meldung braucht trotzdem einen Port, und
/// dieser ist dafür vorgesehen, dass nichts dahinter ist.
const NO_PORT: u16 = 9;
/// So lange wartet eine App höchstens, bis sie wieder nach einer mit Internet sucht.
/// Drüben muss erst jemand zustimmen.
const LONGEST_PAUSE: Duration = Duration::from_secs(10);

/// So viel hält eine Leitung höchstens zurück.
const LINE_BUFFER: usize = 64 * 1024;

/// Der eigene Ausweis, wenn er noch gilt und eine Karte hat.
struct OwnPass {
    servers: Vec<PublicKey>,
    signed: SignedPass,
    name: String,
}

impl Runner {
    /// Sucht eine App mit Internet, solange dieses Gerät keinen Hauptserver erreicht und
    /// auch der PC fehlt.
    pub(super) async fn seek_neighbours(&self) {
        let mut main = MainServer::new(self.main_server.clone(), self.times);
        loop {
            main.until_switch(false).await;
            tokio::select! {
                () = main.until_switch(true) => {}
                never = self.work_through_neighbours() => match never {},
            }
        }
    }

    async fn work_through_neighbours(&self) -> Infallible {
        loop {
            self.until_pc_is_missing().await;
            // Wer selbst der PC ist, springt ein. Das zeigt sich gleich danach.
            let Some(own) = self.own_pass().await else {
                sleep(NEXT_TRY).await;
                continue;
            };
            tokio::select! {
                () = self.search(&own) => {}
                () = self.until_pc_is_back() => {}
            }
        }
    }

    /// Endet, wenn eine gefundene App wieder weg ist.
    async fn search(&self, own: &OwnPass) {
        let announced = self.announce(SEEKING, NO_PORT).await;
        let mut pause = FIRST_PAUSE;
        loop {
            for address in self.look_for(HELPING).await {
                let now = self.now();
                let joining = join_neighbour(
                    address,
                    &self.key,
                    &own.signed,
                    &own.servers,
                    now,
                    Purpose::Sync,
                );
                // Antwortet dort jemand Fremdes, erfährt er nichts. Weiter zum nächsten.
                let Ok(stream) = joining.await else {
                    continue;
                };
                drop(announced);
                // Endet diese Funktion, enden damit auch alle Leitungen.
                let needed = watch::Sender::new(());
                let way: Arc<dyn Way> = Arc::new(ToNeighbour {
                    address,
                    key: self.key.clone(),
                    pass: own.signed.clone(),
                    servers: own.servers.clone(),
                    main_server: self.main_server.clone(),
                    needed: needed.subscribe(),
                });
                self.work_through(stream, way).await;
                return;
            }
            sleep(pause).await;
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    async fn work_through(&self, stream: PcStream, way: Arc<dyn Way>) {
        let through = ThroughNeighbour { runner: self, way };
        let lan = self.empty_lan();
        // Zu melden gibt es nichts, denn hier wählt niemand eine Brücke aus.
        let (_reports, outgoing) = mpsc::channel(1);
        let (incoming, mut orders) = mpsc::channel(TALK_AHEAD);
        let talk = BridgeTalk { outgoing, incoming };
        let status = watch::Sender::new(LanStatus::default());
        let mut following = std::pin::pin!(lan.follow(stream, self.account, &status, talk));
        loop {
            tokio::select! {
                _ = &mut following => return,
                Some(order) = orders.recv() => if let BridgeOrder::Through(name) = order {
                    through.set(name);
                },
            }
        }
    }

    /// Für die Verbindung zwischen zwei Apps, die sich keine Projekte geben.
    fn empty_lan(&self) -> Lan {
        Lan {
            store: self.store.clone(),
            key: self.key.clone(),
            pc: TempServerPc {
                key: self.key.public().into(),
                projects: BTreeSet::new(),
            },
            direct: None,
            files: None,
            has_libraries: false,
        }
    }

    async fn until_pc_is_missing(&self) {
        self.until_status(true).await;
        // Meistens findet sich der PC gleich. Dann braucht es niemand anderen.
        sleep(FIRST_PAUSE.min(self.times.to_temporary)).await;
        self.until_status(true).await;
    }

    async fn until_pc_is_back(&self) {
        self.until_status(false).await;
    }

    /// `Searching` heißt: Der PC ist festgelegt, aber nicht da. `Unused` gibt es auch,
    /// wenn keiner festgelegt ist oder er selbst Internet hat. Dann gibt es einen Umweg.
    async fn until_status(&self, is_missing: bool) {
        let mut status = self.status.subscribe();
        let mut detour = self.detour.subscribe();
        loop {
            let state = status.borrow_and_update().clone();
            let has_detour = detour.borrow_and_update().is_some();
            let is_through_neighbour = self.helping.borrow().is_through_neighbour;
            let missing = match state {
                TempServerState::Searching => true,
                TempServerState::Unused => !has_detour || is_through_neighbour,
                _ => false,
            };
            if missing == is_missing {
                return;
            }
            tokio::select! {
                () = news(&mut status) => {}
                () = news(&mut detour) => {}
            }
        }
    }

    /// Hilft anderen ohne Internet, solange dieses Gerät selbst einen Hauptserver
    /// erreicht, der PC nicht da ist und die Person zugestimmt hat.
    pub(super) async fn help_neighbours(&self) {
        let mut helping = self.helping.subscribe();
        loop {
            self.until_direct().await;
            let is_needed = self.is_needed().await;
            self.helping.send_if_modified(|now| {
                let known = std::mem::replace(&mut now.is_neighbour_needed, is_needed);
                known != is_needed
            });
            let allowed = helping.borrow_and_update().allowed;
            if is_needed && allowed == Some(true) {
                let mut main = MainServer::new(self.main_server.clone(), self.times);
                let mut now = self.helping.subscribe();
                let ended = now.wait_for(|now| {
                    now.allowed != Some(true)
                        || now.pc != Nearness::Unknown
                        || now.gateway.is_some()
                });
                tokio::select! {
                    () = self.serve_neighbours() => {}
                    _ = ended => {}
                    // Der Weg zum Hauptserver ist länger weg.
                    () = main.until_switch(false) => {}
                }
            }
            let is_answered = helping.wait_for(|now| now.allowed != allowed);
            let _ = timeout(HELP_EVERY.min(self.times.to_temporary), is_answered).await;
        }
    }

    /// Sucht hier jemand vergeblich nach dem PC?
    async fn is_needed(&self) -> bool {
        let is_possible = {
            let helping = self.helping.borrow();
            helping.pc == Nearness::Unknown && helping.gateway.is_none()
        };
        if !is_possible
            || !has_encrypted_server(&self.main_server.borrow())
            || self.own_pass().await.is_none()
            || self.look_for(SEEKING).await.is_empty()
        {
            return false;
        }
        self.forget_old_answer();
        self.saw_pc();
        true
    }

    /// Endet, wenn es nicht klappt oder lange niemand mehr da war.
    async fn serve_neighbours(&self) {
        let Some(own) = self.own_pass().await else {
            return;
        };
        let Some(card) = own.signed.card() else {
            return;
        };
        let Ok(identity) = Identity::from_secret_key(&self.key) else {
            return;
        };
        let everywhere = (Ipv4Addr::UNSPECIFIED, 0).into();
        // Gesperrt wird nur am festgelegten PC. Dort entscheidet ein Admin.
        let host = Host::bind(everywhere, &identity, &own.servers, JoinDesk::new()).await;
        let Ok(host) = host else {
            return;
        };
        let Ok(address) = host.local_addr() else {
            return;
        };
        let Some(_announced) = self.announce(HELPING, address.port()).await else {
            return;
        };
        let (sender, mut guests) = mpsc::channel(8);
        let main_server = self.main_server.clone();
        // Endet diese Funktion, enden damit auch alle Leitungen.
        let mut lines = self.passing_on(self.empty_lan(), own.name);
        let host = host.as_neighbour(card);
        lines.spawn(host.run(move || corrected_time(&main_server), sender));
        let mut still_there = interval(Duration::from_millis(FORGET_AFTER_MS / 2));
        still_there.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut was_used = true;
        loop {
            tokio::select! {
                guest = guests.recv() => match guest {
                    Some(guest) => {
                        was_used = true;
                        lines.serve(guest);
                    }
                    None => return,
                },
                () = lines.ended() => {}
                _ = still_there.tick() => {
                    was_used |= lines.devices() > 0;
                    if !was_used {
                        return;
                    }
                    was_used = false;
                    self.saw_pc();
                }
            }
        }
    }

    /// `None` ohne gültigen Ausweis mit Karte und am festgelegten PC, denn der hat eigene
    /// Wege.
    async fn own_pass(&self) -> Option<OwnPass> {
        let (servers, signed, pass) = self.valid_pass().await.ok()??;
        let own = self.key.public().into();
        let is_pc = pass.check_temp_server(own, self.now()).is_ok();
        if is_pc || signed.card().is_none() {
            return None;
        }
        Some(OwnPass {
            servers,
            signed,
            name: pass.name.as_str().to_owned(),
        })
    }

    async fn announce(&self, role: Id, port: u16) -> Option<Quietly> {
        let network = Arc::clone(&self.network);
        let announced = spawn_blocking(move || network.announce(role, port).map(Quietly)).await;
        announced.ok()?.ok()
    }

    async fn look_for(&self, role: Id) -> Vec<SocketAddr> {
        let network = Arc::clone(&self.network);
        let found = spawn_blocking(move || network.find(role)).await;
        found.ok().and_then(Result::ok).unwrap_or_default()
    }
}

/// Öffnet Leitungen zum Hauptserver über eine andere App.
struct ToNeighbour {
    address: SocketAddr,
    key: SecretKey,
    pass: SignedPass,
    servers: Vec<PublicKey>,
    main_server: watch::Receiver<Status>,
    /// Verschwindet der Absender, braucht niemand mehr diesen Umweg.
    needed: watch::Receiver<()>,
}

impl Way for ToNeighbour {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(async move {
            let now = corrected_time(&self.main_server);
            let purpose = Purpose::Reach(server.to_owned());
            let (key, pass) = (&self.key, &self.pass);
            let joining = join_neighbour(self.address, key, pass, &self.servers, now, purpose);
            let line = joining.await.map_err(io::Error::other)?;
            // Sonst liefe eine offene Leitung weiter, obwohl der PC wieder da ist.
            let (near, far) = duplex(LINE_BUFFER);
            let mut needed = self.needed.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = splice(line, far) => {}
                    _ = needed.wait_for(|()| false) => {}
                }
            });
            Ok(Box::new(near) as Box<dyn Line>)
        })
    }

    /// Die Person dort hat nur dem Abgleich zugestimmt, denn alles kostet ihr
    /// Datenvolumen.
    fn carries_everything(&self) -> bool {
        false
    }
}

/// Der Umweg über eine andere App. Kommt inzwischen der über den PC, bleibt dieser.
struct ThroughNeighbour<'a> {
    runner: &'a Runner,
    way: Arc<dyn Way>,
}

impl ThroughNeighbour<'_> {
    fn set(&self, name: Option<String>) {
        let way = name.is_some().then(|| Arc::clone(&self.way));
        self.runner.helping.send_modify(|helping| {
            helping.is_through_neighbour = name.is_some();
            helping.through = name;
        });
        self.runner.detour.send_replace(way);
    }
}

impl Drop for ThroughNeighbour<'_> {
    fn drop(&mut self) {
        let own = &self.way;
        let was_own = self.runner.detour.send_if_modified(|way| {
            let is_own = way.as_ref().is_some_and(|way| Arc::ptr_eq(way, own));
            if is_own {
                *way = None;
            }
            is_own
        });
        self.runner.helping.send_modify(|helping| {
            helping.is_through_neighbour = false;
            if was_own {
                helping.through = None;
            }
        });
    }
}
