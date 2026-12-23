//! Bietet Tempshares im lokalen Netz selbst an, wenn dort kein Server steht oder wenn
//! dieser Rechner der temporäre Server ist. Dann auch die anderer Geräte.
//!
//! Erreichbar sind nur die Seiten der laufenden Tempshares und ihre Dateien. Sie
//! kommen aus `ep-share-relay`, genau wie beim Hauptserver. Ob geteilt werden darf
//! und bis wann, entscheidet weiterhin er, ohne ihn der temporäre Server. Andere Apps
//! laden hier verschlüsselt, Browser nicht, siehe `entrance.rs`. Siehe
//! `docs/ARCHITEKTUR.md`, „Tempshare“.

use std::{
    collections::HashMap,
    future::pending,
    io,
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    body::Bytes,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{Next, from_fn_with_state},
    response::Response,
    routing::get,
    serve,
};
use ep_core::{Id, TempShare, WallTime};
use ep_share_relay::{
    self as share_relay, CHECKSUM, Device, FILE, Host, Owner, PAGE, PasswordGate, Relay, download,
    enter_password, safe_name, show,
};
use ep_sync::{
    client::DirectShares,
    temp_share::{Approved, DirectAccess, DirectAddress, Link, ServerMessage},
};
use sha2::{Digest, Sha256};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet, spawn_blocking},
    time::{MissedTickBehavior, interval, sleep},
};

use crate::{
    LocalNetwork, OwnNetwork,
    entrance::{Entrance, Visitor},
    guest_shares::GuestShares,
    workspace::local_time,
};

/// Fest, damit ein Code nach dem Verlängern noch stimmt und eine Ausnahme in der
/// Firewall beim nächsten Mal weiter passt. Ist er belegt, nimmt die App irgendeinen
/// freien.
const PORT: u16 = 8481;
const CHECK_NETWORKS: Duration = Duration::from_secs(5);

/// Endet, sobald dieser Wert verschwindet. Dann brechen auch alle direkten
/// Downloads ab, und der Zugang ist zu.
pub struct DirectShare {
    guests: GuestShares,
    task: JoinHandle<()>,
}

impl DirectShare {
    /// `name` sehen die Empfänger.
    pub fn start(
        shares: DirectShares,
        network: Arc<dyn LocalNetwork>,
        account: Id,
        name: String,
    ) -> Self {
        let (sender, messages) = mpsc::unbounded_channel();
        let relay = Arc::<Relay<Sender>>::default();
        let guests_changed = watch::Sender::new(());
        let own_port = watch::Sender::new(None);
        let guests = GuestShares::new(
            Arc::clone(&relay),
            guests_changed.clone(),
            own_port.subscribe(),
        );
        let device = Device {
            connection: relay.new_connection(),
            owner: Arc::new(Sender { account, name }),
            sender,
        };
        let running = Running {
            access: Access {
                shares,
                relay,
                device,
                offered: HashMap::new(),
            },
            network,
            port: PORT,
            open_port: own_port,
            guests: guests_changed.subscribe(),
        };
        Self {
            guests,
            task: tokio::spawn(running.run(messages)),
        }
    }

    /// Damit reicht dieser Rechner als temporärer Server auch Dateien anderer Geräte
    /// weiter.
    pub fn guests(&self) -> GuestShares {
        self.guests.clone()
    }
}

impl Drop for DirectShare {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Wem die Dateien gehören: der Person an diesem Rechner oder der an einem Gerät, für
/// das er sie als temporärer Server weiterreicht.
pub struct Sender {
    pub account: Id,
    pub name: String,
}

impl Owner for Sender {
    fn account(&self) -> Id {
        self.account
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// Die geteilten Dateien, wie sie der Hauptserver erlaubt hat.
struct Access {
    shares: DirectShares,
    relay: Arc<Relay<Sender>>,
    device: Device<Sender>,
    /// Was der Relay kennt, und bis wann es gilt.
    offered: HashMap<Link, WallTime>,
}

impl Access {
    /// Übernimmt den Stand des Hauptservers. Liefert die Zeit, bis zu der sich
    /// hier etwas laden lässt.
    fn update(&mut self) -> Option<WallTime> {
        let approved = self.shares.approved();
        let account = self.device.owner.account;
        self.offered.retain(|link, _| {
            let is_running = approved.iter().any(|share| share.link == *link);
            if !is_running {
                self.relay.end(account, *link);
            }
            is_running
        });
        for share in approved {
            let (link, until) = (share.link, share.until);
            let is_offered = match self.offered.get(&link) {
                Some(known) if *known == until => continue,
                Some(_) => self.relay.set_expiry(link, until),
                None => self.offer(share),
            };
            if is_offered {
                self.offered.insert(link, until);
            }
        }
        // Dazu gehört auch, was andere Geräte über diesen Rechner teilen. Das gibt es
        // nur, solange er der temporäre Server ist, und danach, bis die letzten
        // Downloads fertig sind.
        let last = if self.shares.are_needed() {
            self.relay.open_until()
        } else {
            // Bekommt der Server eine Adresse im lokalen Netz, geht der Zugang für
            // Eigenes zu. Laufende Downloads werden trotzdem fertig.
            self.relay.closing_until()
        };
        last.filter(|until| *until > local_time())
    }

    fn offer(&self, share: Approved) -> bool {
        let Approved {
            link,
            mut files,
            until,
            password,
        } = share;
        for file in &mut files {
            file.name = safe_name(&file.name);
        }
        let gate = password.map(|password| PasswordGate {
            hash: checksum(password.password.as_bytes()),
            access: checksum(&password.access),
        });
        let rules = TempShare::approved(local_time(), until, gate.is_some());
        // Hier antwortet diese App selbst.
        let has_checksums = true;
        let relay = &self.relay;
        let result = relay.insert(&self.device, link, files, has_checksums, gate, rules);
        result.is_ok()
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        self.relay.end_connection(self.device.connection);
        self.shares.closed();
    }
}

pub fn checksum(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Running {
    access: Access,
    network: Arc<dyn LocalNetwork>,
    /// Der zuletzt benutzte Anschluss.
    port: u16,
    /// Derselbe, aber nur, solange der Zugang offen ist.
    open_port: watch::Sender<Option<u16>>,
    /// Meldet Änderungen an den Tempshares anderer Geräte.
    guests: watch::Receiver<()>,
}

impl Running {
    async fn run(mut self, mut messages: mpsc::UnboundedReceiver<ServerMessage>) {
        let mut overview = self.access.shares.overview();
        let mut reading = JoinSet::new();
        let mut door = None::<Door>;
        let mut check = interval(CHECK_NETWORKS);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            overview.borrow_and_update();
            self.guests.borrow_and_update();
            let open_until = self.access.update();
            match open_until {
                Some(_) if door.is_none() => door = self.open().await,
                Some(_) => {}
                None => door = None,
            }
            let port = door.as_ref().map(|door| door.port);
            self.open_port.send_if_modified(|open| {
                let is_new = *open != port;
                *open = port;
                is_new
            });
            let is_needed = self.access.shares.are_needed();
            let access = door.as_ref().filter(|_| is_needed).map(Door::describe);
            self.access.shares.show_access(access);
            tokio::select! {
                changed = overview.changed() => if changed.is_err() { return },
                Ok(()) = self.guests.changed() => {}
                Some(message) = messages.recv() => self.answer(&message, &mut reading),
                Some(_) = reading.join_next() => {}
                () = visited(&mut door) => {}
                () = passed(open_until) => {}
                // Klappt das Öffnen nicht, versucht es die App hier noch einmal.
                _ = check.tick(), if open_until.is_some() => if let Some(door) = &mut door {
                    door.networks = self.networks().await;
                },
            }
        }
    }

    fn answer(&self, message: &ServerMessage, reading: &mut JoinSet<()>) {
        let (ServerMessage::Read {
            request,
            link,
            file,
            start,
            length,
        }
        | ServerMessage::Checksum {
            request,
            link,
            file,
            start,
            length,
        }) = *message
        else {
            self.access.shares.show_download(message);
            return;
        };
        let wants_content = matches!(message, ServerMessage::Read { .. });
        let shares = self.access.shares.clone();
        let relay = Arc::clone(&self.access.relay);
        let connection = self.access.device.connection;
        reading.spawn(async move {
            let part = if wants_content {
                shares.read(link, file, start, length).await
            } else {
                shares.checksum(link, file, start, length).await
            };
            let part = part.map(|(stamp, content)| (stamp, Bytes::from(content)));
            relay.answer(connection, request, part);
        });
    }

    async fn open(&mut self) -> Option<Door> {
        let listener = match bind(self.port).await {
            Ok(listener) => listener,
            Err(_) => bind(0).await.ok()?,
        };
        let port = listener.local_addr().ok()?.port();
        self.port = port;
        let (close, closed) = oneshot::channel();
        let (visitor, visitors) = watch::channel(None);
        let router = router(Arc::clone(&self.access.relay), Arc::new(visitor));
        let relay = Arc::clone(&self.access.relay);
        let entrance = Entrance::new(listener, move || relay.all_links());
        tokio::spawn(async move {
            let service = router.into_make_service_with_connect_info::<Visitor>();
            // Danach nimmt der Rechner sofort nichts Neues mehr an. Laufende
            // Downloads dürfen nach dem Ablauf noch fertig werden.
            let stopping = async { drop(closed.await) };
            let _ = serve(entrance, service)
                .with_graceful_shutdown(stopping)
                .await;
        });
        Some(Door {
            port,
            networks: self.networks().await,
            visitors,
            was_reached: false,
            _close: close,
        })
    }

    async fn networks(&self) -> Vec<OwnNetwork> {
        let network = Arc::clone(&self.network);
        let own = spawn_blocking(move || network.own_networks()).await;
        own.unwrap_or_default()
    }
}

async fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
}

/// Der offene Zugang. Er geht zu, sobald dieser Wert verschwindet.
struct Door {
    port: u16,
    networks: Vec<OwnNetwork>,
    /// Woher die letzte Anfrage kam.
    visitors: watch::Receiver<Option<IpAddr>>,
    was_reached: bool,
    _close: oneshot::Sender<()>,
}

impl Door {
    fn describe(&self) -> DirectAccess {
        let networks = self.networks.iter();
        DirectAccess {
            addresses: networks
                .map(|own| DirectAddress {
                    server: format!("http://{}:{}", own.address, self.port),
                    network: own.name.clone(),
                })
                .collect(),
            was_reached: self.was_reached,
        }
    }
}

/// Wartet auf die nächste Anfrage. Kommt sie von einem anderen Gerät, hält keine
/// Firewall es auf.
async fn visited(door: &mut Option<Door>) {
    let Some(door) = door else {
        return pending().await;
    };
    if door.visitors.changed().await.is_err() {
        return pending().await;
    }
    let visitor = *door.visitors.borrow_and_update();
    door.was_reached |= visitor.is_some_and(|visitor| {
        let is_own = |own: &OwnNetwork| IpAddr::V4(own.address) == visitor;
        !visitor.is_loopback() && !door.networks.iter().any(is_own)
    });
}

async fn passed(time: Option<WallTime>) {
    let Some(time) = time else {
        return pending().await;
    };
    let left = time.as_unix_millis();
    let left = left.saturating_sub(local_time().as_unix_millis());
    sleep(Duration::from_millis(left)).await;
}

#[derive(Clone)]
struct Website(Arc<Relay<Sender>>);

impl Host for Website {
    type Owner = Sender;

    fn relay(&self) -> &Arc<Relay<Sender>> {
        &self.0
    }

    async fn matches(&self, password: String, hash: String) -> Result<bool, Response> {
        // Eine langsame Prüfsumme wie beim Server nützt hier nichts: Das Passwort
        // kennt die App ohnehin, und Versuche bremst der Relay.
        Ok(checksum(password.as_bytes()) == hash)
    }

    fn is_protected(&self, _: &HeaderMap) -> bool {
        false
    }
}

fn router(relay: Arc<Relay<Sender>>, visitor: Arc<watch::Sender<Option<IpAddr>>>) -> Router {
    Router::new()
        .route(PAGE, get(show::<Website>).post(enter_password::<Website>))
        .route(FILE, get(download::<Website>))
        .route(CHECKSUM, get(share_relay::checksum::<Website>))
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(from_fn_with_state(visitor, notice))
        .with_state(Website(relay))
}

async fn notice(
    State(visitor): State<Arc<watch::Sender<Option<IpAddr>>>>,
    ConnectInfo(Visitor(from)): ConnectInfo<Visitor>,
    request: Request,
    next: Next,
) -> Response {
    let new = Some(from.ip());
    visitor.send_if_modified(|last| std::mem::replace(last, new) != new);
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn only_other_devices_prove_that_the_firewall_is_open() {
        let own = Ipv4Addr::new(192, 0, 2, 7);
        let (visitor, visitors) = watch::channel(None);
        let mut door = Some(Door {
            port: 1,
            networks: vec![OwnNetwork {
                name: "WLAN".to_owned(),
                address: own,
            }],
            visitors,
            was_reached: false,
            _close: oneshot::channel().0,
        });
        let mut visits = async |from: Ipv4Addr| {
            visitor.send_replace(Some(from.into()));
            visited(&mut door).await;
            door.as_ref().unwrap().describe().was_reached
        };
        assert!(!visits(Ipv4Addr::LOCALHOST).await);
        assert!(!visits(own).await);
        assert!(visits(Ipv4Addr::new(192, 0, 2, 8)).await);
        // Einmal reicht.
        assert!(visits(own).await);
        let access = door.as_ref().unwrap().describe();
        assert_eq!(access.addresses[0].server, "http://192.0.2.7:1");
        let nobody = timeout(Duration::from_millis(20), visited(&mut door));
        assert!(nobody.await.is_err());
    }
}
