//! Die Seite des PCs: nimmt Verbindungen an und lässt nur herein, wen der lokale
//! Admin angenommen hat.

use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use ep_core::{PassRejected, WallTime};
use ep_sync::{
    DeviceCard, PublicKey, choose_version, frame,
    join::{Answer, Hello, MAX_MESSAGE, Purpose, VERSIONS},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{Guest, GuestStream, Identity, JoinDesk, desk::Decision, link};

/// So lange darf ein Gerät für Schlüssel und Ausweis brauchen.
const GREETING_TIMEOUT: Duration = Duration::from_secs(5);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// So oft hört ein wartendes Gerät, dass es noch warten muss.
pub(crate) const WAITING_EVERY: Duration = Duration::from_secs(10);
/// Verbindungen ohne geprüften Ausweis. Sie haben eine eigene Grenze, damit Fremde
/// den wartenden Geräten keine Plätze wegnehmen.
const MAX_STRANGERS: usize = 64;
const MAX_WAITING: usize = 256;

/// Nimmt am temporären Server Verbindungen aus dem lokalen Netz an.
///
/// Der Aufrufer stellt sicher, dass dieser PC der festgelegte ist, siehe
/// [`ep_core::DevicePass::check_temp_server`].
pub struct Host {
    listener: TcpListener,
    door: Door,
}

/// Was jede Verbindung braucht.
#[derive(Clone)]
struct Door {
    acceptor: TlsAcceptor,
    main_servers: Arc<[PublicKey]>,
    desk: JoinDesk,
    waiting: Arc<Semaphore>,
    is_gateway: bool,
    /// Nur wenn dieses Gerät nicht der festgelegte PC ist, siehe [`Host::as_neighbour`].
    card: Option<DeviceCard>,
}

impl Host {
    /// `main_servers` sind die Hauptserver, deren Ausweise gelten.
    pub async fn bind(
        address: SocketAddr,
        own: &Identity,
        main_servers: &[PublicKey],
        desk: JoinDesk,
    ) -> io::Result<Self> {
        Ok(Self {
            listener: TcpListener::bind(address).await?,
            door: Door {
                acceptor: link::acceptor(own)?,
                main_servers: main_servers.into(),
                desk,
                waiting: Arc::new(Semaphore::new(MAX_WAITING)),
                is_gateway: false,
                card: None,
            },
        })
    }

    /// Dieser PC erreicht selbst einen Hauptserver und reicht andere nur dorthin weiter.
    ///
    /// Dafür genügt ein gültiger Ausweis, denn Daten bekommt hier niemand. Nur wer
    /// gesperrt ist, bleibt draußen. Der lokale Admin muss nichts entscheiden.
    pub fn as_gateway(mut self) -> Self {
        self.door.is_gateway = true;
        self
    }

    /// Wie [`Self::as_gateway`], für ein Gerät, das nicht der festgelegte PC ist.
    ///
    /// Im Ausweis der anderen steht sein Schlüssel nicht. Darum zeigen sich beide zuerst
    /// ihre Karten. Wer keine passende hat, bekommt gar keine Antwort. `card` ist die
    /// eigene.
    pub fn as_neighbour(mut self, card: DeviceCard) -> Self {
        self.door.card = Some(card);
        self.as_gateway()
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Schickt angenommene Geräte an `guests`, bis dort niemand mehr zuhört.
    ///
    /// `now` liefert die Uhrzeit, gegen die der Ablauf der Ausweise geprüft wird.
    pub async fn run(
        self,
        now: impl Fn() -> WallTime + Clone + Send + 'static,
        guests: mpsc::Sender<Guest>,
    ) {
        let strangers = Arc::new(Semaphore::new(MAX_STRANGERS));
        // Endet `run`, enden mit der Liste auch alle offenen Verbindungen darin.
        let mut connections = JoinSet::new();
        loop {
            let stream = tokio::select! {
                () = guests.closed() => return,
                Some(_) = connections.join_next() => continue,
                accepted = self.listener.accept() => accepted,
            };
            let Ok((stream, _)) = stream else {
                // Etwa zu viele offene Dateien. Kurz warten statt im Kreis zu laufen.
                sleep(Duration::from_millis(100)).await;
                continue;
            };
            let Ok(place) = Arc::clone(&strangers).try_acquire_owned() else {
                continue;
            };
            let door = self.door.clone();
            let (now, guests) = (now.clone(), guests.clone());
            connections.spawn(async move {
                // Ein Fehler betrifft nur diese eine Verbindung.
                if let Ok(Some(guest)) = door.receive(stream, place, now).await {
                    let _ = guests.send(guest).await;
                }
            });
        }
    }
}

impl Door {
    async fn receive(
        self,
        stream: TcpStream,
        place: OwnedSemaphorePermit,
        now: impl Fn() -> WallTime,
    ) -> io::Result<Option<Guest>> {
        let arrived = now();
        let greeting = async {
            let (mut stream, key) = link::accept(&self.acceptor, stream).await?;
            if let Some(own) = &self.card {
                let shown = frame::read(&mut stream, MAX_MESSAGE).await?;
                let shown = DeviceCard::from_json(&shown).map_err(io::Error::other)?;
                if !shown.is_genuine(key, &self.main_servers, arrived) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                frame::write(&mut stream, &own.to_json(), MAX_MESSAGE).await?;
            }
            let hello = frame::read(&mut stream, MAX_MESSAGE).await?;
            io::Result::Ok((stream, key, hello))
        };
        let (mut stream, key, hello) = timeout(GREETING_TIMEOUT, greeting).await??;
        let hello = Hello::from_json(&hello).map_err(io::Error::other)?;
        let own_address = stream.get_ref().0.local_addr()?;

        let version = choose_version(VERSIONS, &hello.versions);
        let Some(version) = version.filter(|_| hello.purpose != Purpose::Unknown) else {
            return refuse(stream, Answer::Version).await;
        };
        let Ok(pass) = hello.pass.open_from(&self.main_servers) else {
            return refuse(stream, Answer::BadPass).await;
        };
        let now = now();
        match pass.check_holder(key.into(), now) {
            Ok(()) => {}
            Err(PassRejected::Expired) => return refuse(stream, Answer::PassExpired).await,
            Err(PassRejected::OtherDevice | PassRejected::NotTempServer) => {
                return refuse(stream, Answer::BadPass).await;
            }
        }
        let expires = Instant::now() + time_between(now, pass.valid_until);

        let Ok(_waiting) = Arc::clone(&self.waiting).try_acquire_owned() else {
            return Ok(None);
        };
        drop(place);

        let device = key.id();
        let is_gateway = self.is_gateway;
        let is_for_gateway = matches!(hello.purpose, Purpose::Sync | Purpose::Reach(_));
        let mut seat = self.desk.arrive(device, &pass, hello.ask && !is_gateway);
        let accept = async move |mut stream, seat, token| {
            let answer = Answer::Accepted {
                version,
                is_gateway,
            };
            send(&mut stream, answer).await?;
            Ok(Some(Guest {
                device,
                pass,
                version,
                purpose: hello.purpose,
                own_address,
                stream: GuestStream::new(stream, seat, token, expires),
            }))
        };
        if is_gateway {
            if !is_for_gateway {
                return refuse(stream, Answer::NotNeeded).await;
            }
            // Ältere Geräte wissen nicht, wie es über den PC weitergeht.
            if version < 2 {
                return refuse(stream, Answer::Version).await;
            }
            // Ohne Anfrage. Sie bliebe sonst beim lokalen Admin stehen.
            return match seat.decision() {
                Decision::Blocked => refuse(stream, Answer::Blocked).await,
                _ => accept(stream, seat, None).await,
            };
        }
        loop {
            match seat.decision() {
                Decision::Open => send(&mut stream, Answer::Waiting).await?,
                Decision::Accepted(token) => return accept(stream, seat, Some(token)).await,
                Decision::Rejected => return refuse(stream, Answer::Rejected).await,
                Decision::Blocked => return refuse(stream, Answer::Blocked).await,
                Decision::NotAsked => return refuse(stream, Answer::NotAsked).await,
            }
            let mut unexpected = [0];
            tokio::select! {
                () = seat.decided() => {}
                () = sleep(WAITING_EVERY) => {}
                () = sleep_until(expires) => return refuse(stream, Answer::PassExpired).await,
                // Bis zur Antwort hat das Gerät nichts zu sagen. Meist ist es weg.
                _ = stream.read(&mut unexpected) => return Ok(None),
            }
        }
    }
}

fn time_between(from: WallTime, to: WallTime) -> Duration {
    Duration::from_millis(to.as_unix_millis().saturating_sub(from.as_unix_millis()))
        // Mehr gibt es bei einem echten Ausweis nicht, und `Instant` hat ein Ende.
        .min(ep_core::DevicePass::LIFETIME)
}

async fn send(stream: &mut TlsStream<TcpStream>, answer: Answer) -> io::Result<()> {
    timeout(
        SEND_TIMEOUT,
        frame::write(stream, &answer.to_json(), MAX_MESSAGE),
    )
    .await?
}

async fn refuse(mut stream: TlsStream<TcpStream>, answer: Answer) -> io::Result<Option<Guest>> {
    send(&mut stream, answer).await?;
    timeout(SEND_TIMEOUT, stream.shutdown()).await??;
    Ok(None)
}
