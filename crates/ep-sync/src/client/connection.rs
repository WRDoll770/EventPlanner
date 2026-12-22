//! Eine einzelne Verbindung vom Aufbau bis zum Abbruch.

use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    error::Error,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ep_core::{Change, ClockOffset, Confirmation, Entry, Id, Refusal, WallTime};
use ep_store::{Delivery, MainServer};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use tokio::{
    net::TcpStream,
    sync::{Mutex, Notify},
    time::timeout,
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        self, Message,
        client::IntoClientRequest,
        http::{HeaderValue, StatusCode, header::COOKIE},
        protocol::WebSocketConfig,
    },
};
use tracing::info;

use super::{Problem, Runner, address::Address, random_bytes};
use crate::{
    ClientMessage, EntryDigest, Fault, Handshake, Hello, LastKnown, Proof, PublicKey, Receipt,
    RefusalReceipt, SUPPORTED_VERSIONS, ServerMessage, SignedEntry, Standing, Welcome, limits,
};

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// So lange darf jeder Schritt beim Verbinden dauern.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// Der Server meldet sich alle 20 Sekunden. Bleibt er so lange still, ist die
/// Verbindung tot, auch wenn das System davon noch nichts weiß.
pub const SILENCE_TIMEOUT: Duration = Duration::from_secs(50);
pub const SEND_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Connection<'a> {
    runner: &'a Runner,
    socket: Socket,
    server: PublicKey,
    account: Id,
    /// Nummer der letzten gespeicherten Bestätigung.
    known: u64,
}

/// Was auf dieser Verbindung unterwegs ist.
#[derive(Default)]
struct Transit {
    /// Bleibt gesperrt, während das Gerät den Postausgang liest oder eine
    /// Antwort speichert. Sonst könnte ein Eintrag gerade bestätigt werden und
    /// danach noch als unterwegs gelten. Auf seine Antwort würde das Gerät dann
    /// für immer warten.
    entries: Mutex<TransitEntries>,
    answered: Notify,
}

#[derive(Default)]
struct TransitEntries {
    /// Gesendet, aber noch ohne Antwort.
    in_flight: HashMap<EntryDigest, Entry>,
    /// Vorläufig bestätigt. Das merkt sich das Gerät nur bis zum nächsten
    /// Verbinden, weil ein einspringender Server seine Daten verlieren kann.
    provisional: HashSet<EntryDigest>,
}

impl<'a> Connection<'a> {
    /// Baut die Verbindung auf, prüft den Server und weist das Gerät aus.
    pub async fn open(runner: &'a Runner, address: &Address) -> Result<Self, Problem> {
        let socket = timeout(SETUP_TIMEOUT, connect(address, &runner.session))
            .await
            .map_err(|error| Problem::Unreachable(error.into()))??;
        timeout(SETUP_TIMEOUT, Self::shake_hands(runner, socket))
            .await
            .map_err(|_| Problem::Lost)?
    }

    async fn shake_hands(runner: &'a Runner, mut socket: Socket) -> Result<Self, Problem> {
        let nonce = random_bytes();
        let hello = ClientMessage::Hello(Hello {
            versions: SUPPORTED_VERSIONS.to_vec(),
            device: runner.key.public(),
            nonce,
        });
        send(&mut socket, &hello).await?;
        let ServerMessage::Welcome(welcome) = receive(&mut socket).await? else {
            return Err(Problem::Protocol("keine Begrüßung"));
        };
        let received_at = now();
        if !SUPPORTED_VERSIONS.contains(&welcome.version) {
            return Err(Problem::Fault(Fault::Version));
        }
        let handshake = Handshake {
            offered: SUPPORTED_VERSIONS.to_vec(),
            version: welcome.version,
            device: runner.key.public(),
            device_nonce: nonce,
            server: welcome.server,
            server_nonce: welcome.nonce,
            standing: welcome.standing,
            term: welcome.term,
            time: welcome.time,
            account: welcome.account,
        };
        handshake.verify_server(&welcome.signature)?;
        trust(runner, &welcome).await?;

        let last = runner.store.last_confirmation().await?;
        let mut known = last.as_ref().map_or(0, |last| last.place.number);
        let proof = ClientMessage::Proof(Proof {
            signature: handshake.sign_as_device(&runner.key),
            last: last.map(|last| LastKnown {
                place: last.place,
                signature: last.server_signature,
            }),
        });
        send(&mut socket, &proof).await?;
        let ServerMessage::Ready { resumed } = receive(&mut socket).await? else {
            return Err(Problem::Protocol("keine Freigabe"));
        };
        if !resumed {
            info!("Der Server kennt den Stand dieses Geräts nicht. Der Abgleich beginnt von vorn");
            runner.store.forget_confirmations().await?;
            runner.data_changed();
            known = 0;
        }
        let clock = ClockOffset::from_server_reply(welcome.time, received_at);
        runner
            .status
            .send_modify(|status| status.clock = Some(clock));
        Ok(Self {
            runner,
            socket,
            server: welcome.server,
            account: welcome.account,
            known,
        })
    }

    /// Gleicht ab, bis die Verbindung endet.
    pub async fn run(self) -> Problem {
        let transit = Transit::default();
        let (sink, stream) = self.socket.split();
        // Beides läuft unabhängig. Müsste das Senden auf das Empfangen warten,
        // könnten sich Gerät und Server bei vollen Puffern gegenseitig sperren.
        let sending = push_outbox(self.runner, self.account, &transit, sink);
        let receiving = Receiver {
            runner: self.runner,
            transit: &transit,
            server: self.server,
            known: self.known,
        }
        .run(stream);
        let result = tokio::select! {
            result = sending => result,
            result = receiving => result,
        };
        let Err(problem) = result;
        problem
    }
}

/// Vertraut beim ersten Verbinden dem Schlüssel des Servers und danach nur noch
/// diesem. Beim ersten Mal bürgt die Verschlüsselung für die Adresse.
async fn trust(runner: &Runner, welcome: &Welcome) -> Result<(), Problem> {
    let current = MainServer {
        public_key: welcome.server.to_bytes(),
        term: welcome.term,
    };
    match runner.store.main_server().await? {
        Some(known) if known.public_key != current.public_key => Err(Problem::OtherServer),
        Some(known) if known.term > current.term => Err(Problem::OutdatedServer),
        Some(known) if known == current => Ok(()),
        _ => Ok(runner.store.save_main_server(&current).await?),
    }
}

/// Sendet den Postausgang in kleinen Gruppen und wartet auf jede Antwort.
async fn push_outbox(
    runner: &Runner,
    account: Id,
    transit: &Transit,
    mut sink: SplitSink<Socket, Message>,
) -> Result<Infallible, Problem> {
    let device = runner.key.public().id();
    loop {
        let mut batch = Vec::new();
        let mut size = 0;
        let mut transit_entries = transit.entries.lock().await;
        for entry in runner.store.outgoing(account, device).await? {
            let digest = EntryDigest::of(&entry);
            if transit_entries.provisional.contains(&digest) {
                continue;
            }
            let signed = SignedEntry::new(entry, &runner.key);
            let entry_size = signed.json_size();
            if entry_size > limits::ENTRY {
                // Der Server nähme die Nachricht nie an, und alles dahinter
                // bliebe für immer liegen.
                let refusal = Refusal::TooLarge;
                runner.store.refuse(&signed.entry, refusal).await?;
                runner.data_changed();
                continue;
            }
            size += entry_size;
            transit_entries
                .in_flight
                .insert(digest, signed.entry.clone());
            batch.push(signed);
            if size >= limits::BATCH {
                break;
            }
        }
        drop(transit_entries);
        if batch.is_empty() {
            runner.wake.notified().await;
            continue;
        }
        send(&mut sink, &ClientMessage::Push(batch)).await?;
        while !transit.entries.lock().await.in_flight.is_empty() {
            transit.answered.notified().await;
        }
    }
}

struct Receiver<'a> {
    runner: &'a Runner,
    transit: &'a Transit,
    server: PublicKey,
    known: u64,
}

impl Receiver<'_> {
    async fn run(mut self, mut stream: SplitStream<Socket>) -> Result<Infallible, Problem> {
        loop {
            match receive(&mut stream).await? {
                ServerMessage::Confirmed(receipts) => self.confirmed(receipts).await?,
                ServerMessage::Refused(refusals) => self.refused(refusals).await?,
                ServerMessage::Welcome(_) | ServerMessage::Ready { .. } => {
                    return Err(Problem::Protocol("Begrüßung zur falschen Zeit"));
                }
                ServerMessage::Fault(fault) => return Err(Problem::Fault(fault)),
            }
        }
    }

    async fn confirmed(&mut self, receipts: Vec<Receipt>) -> Result<(), Problem> {
        let mut transit = self.transit.entries.lock().await;
        let mut confirmations: Vec<Confirmation> = Vec::with_capacity(receipts.len());
        for receipt in receipts {
            receipt.verify(self.server)?;
            let digest = EntryDigest::of(&receipt.confirmation.accepted.original());
            match receipt.standing {
                Standing::Final => {
                    let number = receipt.confirmation.place.number;
                    // Eine Lücke darf nicht unbemerkt bleiben: Das Gerät fragt
                    // später nur nach dem, was auf die letzte Nummer folgt.
                    if number > self.known + 1 {
                        return Err(Problem::Protocol("Lücke in den Bestätigungen"));
                    }
                    self.known = self.known.max(number);
                    confirmations.push(receipt.confirmation);
                }
                Standing::Provisional => {
                    self.save_provisional(receipt.confirmation).await?;
                    transit.provisional.insert(digest);
                }
            }
            transit.in_flight.remove(&digest);
        }
        self.runner.store.confirm(&confirmations).await?;
        drop(transit);
        self.answered();
        Ok(())
    }

    /// Bei einer vorläufigen Bestätigung bleibt Eigenes im Postausgang. Fremdes
    /// wird gespeichert, gilt aber ebenfalls noch nicht als gesichert.
    async fn save_provisional(&self, confirmation: Confirmation) -> Result<(), Problem> {
        let own_device = self.runner.key.public().id();
        match confirmation.accepted.original() {
            entry if entry.timestamp().device() == own_device => {}
            Entry::Change(content) => {
                let change = Change {
                    content,
                    signature: Some(confirmation.device_signature),
                };
                let store = &self.runner.store;
                store.save(&[change], Delivery::Pending).await?;
            }
            // Welche Entscheidung die erste war, weiß nur der Hauptserver.
            Entry::Decision(_) => {}
        }
        Ok(())
    }

    async fn refused(&self, refusals: Vec<RefusalReceipt>) -> Result<(), Problem> {
        let mut transit = self.transit.entries.lock().await;
        for refusal in refusals {
            refusal.verify(self.server)?;
            // Nur was wirklich unterwegs ist, darf den Postausgang verlassen.
            let Some(entry) = transit.in_flight.remove(&refusal.entry) else {
                return Err(Problem::Protocol("Ablehnung ohne Anfrage"));
            };
            match refusal.standing {
                Standing::Final => {
                    info!(reason = %refusal.refusal, "Der Server lehnt einen Eintrag ab");
                    self.runner.store.refuse(&entry, refusal.refusal).await?;
                }
                Standing::Provisional => {
                    transit.provisional.insert(refusal.entry);
                }
            }
        }
        drop(transit);
        self.answered();
        Ok(())
    }

    fn answered(&self) {
        self.transit.answered.notify_one();
        self.runner.data_changed();
    }
}

async fn connect(address: &Address, session: &str) -> Result<Socket, Problem> {
    let mut cookie = HeaderValue::try_from(session).map_err(|_| Problem::NotSignedIn)?;
    cookie.set_sensitive(true);
    match open_socket(address, Some(cookie)).await {
        Ok(socket) => Ok(socket),
        Err(error) => match error.downcast_ref() {
            Some(tungstenite::Error::Http(response))
                if response.status() == StatusCode::UNAUTHORIZED =>
            {
                Err(Problem::NotSignedIn)
            }
            _ => Err(Problem::Unreachable(error)),
        },
    }
}

/// Öffnet einen WebSocket, verschlüsselt oder zum eigenen Rechner.
pub async fn open_socket(
    address: &Address,
    cookie: Option<HeaderValue>,
) -> Result<Socket, Box<dyn Error + Send + Sync>> {
    let mut request = address.uri().clone().into_client_request()?;
    if let Some(cookie) = cookie {
        request.headers_mut().insert(COOKIE, cookie);
    }
    let connector = if address.uri().scheme_str() == Some("wss") {
        Connector::Rustls(tls_config()?)
    } else {
        Connector::Plain
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(limits::MESSAGE))
        .max_frame_size(Some(limits::MESSAGE));
    let (socket, _) =
        connect_async_tls_with_config(request, Some(config), true, Some(connector)).await?;
    Ok(socket)
}

/// Vertraut denselben Ausstellern wie das Betriebssystem. So gehen auch eigene
/// Zertifikate einer Firma.
fn tls_config() -> Result<Arc<ClientConfig>, rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

async fn send(
    sink: &mut (impl SinkExt<Message, Error = tungstenite::Error> + Unpin),
    message: &ClientMessage,
) -> Result<(), Problem> {
    timeout(SEND_TIMEOUT, sink.send(Message::text(message.to_json())))
        .await
        .map_err(|_| Problem::Lost)?
        .map_err(|_| Problem::Lost)
}

/// Wartet auf die nächste Nachricht. Auch jedes Lebenszeichen des Servers
/// beginnt die Frist von vorn.
async fn receive(
    stream: &mut (impl StreamExt<Item = Result<Message, tungstenite::Error>> + Unpin),
) -> Result<ServerMessage, Problem> {
    loop {
        let next = timeout(SILENCE_TIMEOUT, stream.next())
            .await
            .map_err(|_| Problem::Lost)?;
        match next {
            Some(Ok(Message::Text(text))) => {
                return ServerMessage::from_json(&text)
                    .map_err(|_| Problem::Protocol("unlesbare Nachricht"));
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                return Err(Problem::Protocol("unerwartete Nachricht"));
            }
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(Problem::Lost),
        }
    }
}

fn now() -> WallTime {
    // Eine Uhr vor 1970 ist verstellt. Dann gilt 1970.
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    WallTime::from_unix_millis(since_epoch.as_millis() as u64)
}
