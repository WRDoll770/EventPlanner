//! Eine einzelne Verbindung vom Aufbau bis zum Abbruch.

use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    error::Error,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ep_core::{
    Change, ChangeContent, ClockOffset, Confirmation, Entry, HiddenBooking, Id, Refusal, WallTime,
};
use ep_store::{Delivery, SignedPlace, WithheldPlace};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use tokio::{
    sync::{Mutex, Notify, watch},
    time::timeout,
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, client_async_tls_with_config,
    tungstenite::{
        self, Message,
        client::IntoClientRequest,
        http::{HeaderValue, StatusCode, header::COOKIE},
        protocol::WebSocketConfig,
    },
};
use tracing::info;

use super::{
    Problem, Runner,
    address::Address,
    random_bytes,
    servers::Servers,
    way::{Line, Way},
};
use crate::{
    ClientMessage, DataState, EntryDigest, Fault, Handshake, Hello, LastKnown, Proof, PublicKey,
    Receipt, RefusalReceipt, SUPPORTED_VERSIONS, ServerMessage, SignedEntry, Standing, Withheld,
    limits,
};

pub type Socket = WebSocketStream<MaybeTlsStream<Box<dyn Line>>>;

/// So lange darf jeder Schritt beim Verbinden dauern.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// Der Server meldet sich alle 20 Sekunden. Bleibt er so lange still, ist die
/// Verbindung tot, auch wenn das System davon noch nichts weiß.
pub const SILENCE_TIMEOUT: Duration = Duration::from_secs(50);
/// So lange darf ein Server brauchen, um [`is_answering`] zu beantworten.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
pub const SEND_TIMEOUT: Duration = Duration::from_secs(60);
/// So viele frühere Bestätigungen lädt das Gerät höchstens auf einmal.
const RETURN_AT_ONCE: u32 = 100;
/// Nach so vielen Änderungen fragt das Gerät höchstens in einer Nachricht.
const ASK_AT_ONCE: usize = 10_000;

pub struct Connection<'a> {
    runner: &'a Runner,
    socket: Socket,
    server: PublicKey,
    standing: Standing,
    servers: Servers,
    account: Id,
    /// Nummer des letzten bekannten Platzes in der Reihenfolge des Servers.
    known: u64,
    /// Fehlt bei älteren Servern.
    data_state: Option<DataState>,
    remembers_refusals: bool,
}

/// Was auf dieser Verbindung unterwegs ist.
struct Transit {
    /// Bleibt gesperrt, während das Gerät den Postausgang liest oder eine
    /// Antwort speichert. Sonst könnte ein Eintrag gerade bestätigt werden und
    /// danach noch als unterwegs gelten. Auf seine Antwort würde das Gerät dann
    /// für immer warten.
    entries: Mutex<TransitEntries>,
    answered: Notify,
    /// Nummer des letzten bekannten Platzes in der Reihenfolge des Servers.
    known: watch::Sender<u64>,
}

#[derive(Default)]
struct TransitEntries {
    /// Gesendet, aber noch ohne Antwort.
    in_flight: HashMap<EntryDigest, Entry>,
    /// Vorläufig bestätigt. Das merkt sich das Gerät nur bis zum nächsten
    /// Verbinden, weil ein einspringender Server seine Daten verlieren kann.
    provisional: HashSet<EntryDigest>,
    /// Fremde unbestätigte Änderungen, nach denen das Gerät den Server gefragt hat.
    asked: HashMap<EntryDigest, ChangeContent>,
}

impl<'a> Connection<'a> {
    /// Baut die Verbindung auf, prüft den Server und weist das Gerät aus.
    pub async fn open(
        runner: &'a Runner,
        address: &Address,
        way: &dyn Way,
    ) -> Result<Self, Problem> {
        let socket = timeout(SETUP_TIMEOUT, connect_over(way, address, &runner.session))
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
        Servers::check(&runner.store, &welcome).await?;

        let last = runner.store.last_place().await?;
        let mut known = last.as_ref().map_or(0, |last| last.place.number);
        let proof = ClientMessage::Proof(Proof {
            signature: handshake.sign_as_device(&runner.key),
            last: last.map(|last| LastKnown {
                place: last.place,
                signature: last.signature,
            }),
            data_state: runner.store.data_state().await?,
            withheld: Some(runner.store.withheld().await?),
            understands_lists: true,
            understands_hidden_bookings: true,
        });
        send(&mut socket, &proof).await?;
        let ServerMessage::Ready {
            resumed,
            data_state,
            lists,
            remembers_refusals,
        } = receive(&mut socket).await?
        else {
            return Err(Problem::Protocol("keine Freigabe"));
        };
        let servers = Servers::accept(&runner.store, &welcome, lists).await?;
        let id = data_state.map(|state| state.id);
        if !resumed {
            info!("Der Server kennt den Stand dieses Geräts nicht. Der Abgleich beginnt von vorn");
            runner.store.start_over(id).await?;
            runner.data_changed();
            known = 0;
        } else if let Some(id) = id
            && runner.store.data_state().await? != Some(id)
        {
            runner.store.follow_data_state(id).await?;
        }
        let clock = ClockOffset::from_server_reply(welcome.time, received_at);
        runner
            .status
            .send_modify(|status| status.clock = Some(clock));
        Ok(Self {
            runner,
            socket,
            server: welcome.server,
            standing: welcome.standing,
            servers,
            account: welcome.account,
            known,
            data_state,
            remembers_refusals,
        })
    }

    pub fn standing(&self) -> Standing {
        self.standing
    }

    /// Gleicht ab, bis die Verbindung endet.
    pub async fn run(self) -> Problem {
        let transit = Transit {
            entries: Mutex::default(),
            answered: Notify::new(),
            known: watch::Sender::new(self.known),
        };
        let (sink, stream) = self.socket.split();
        // Beides läuft unabhängig. Müsste das Senden auf das Empfangen warten,
        // könnten sich Gerät und Server bei vollen Puffern gegenseitig sperren.
        let sending = async {
            let mut sink = sink;
            if let Some(state) = self.data_state {
                return_former(self.runner, state, &self.servers, &transit, &mut sink).await?;
            }
            // Erst danach steht fest, was der Server wirklich nicht bestätigt hat.
            let ask_after = self
                .data_state
                .filter(|_| self.remembers_refusals)
                .map(|state| state.newest);
            push_outbox(self.runner, self.account, ask_after, &transit, &mut sink).await
        };
        let receiving = Receiver {
            runner: self.runner,
            transit: &transit,
            server: self.server,
            servers: &self.servers,
            former: None,
            hidden_bookings: Vec::new(),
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

/// Bringt dem Server zurück, was er seit dem Einspielen eines Backups nicht mehr
/// kennt.
///
/// Das geschieht vor dem Postausgang, denn Neues kann darauf aufbauen.
async fn return_former(
    runner: &Runner,
    data_state: DataState,
    servers: &Servers,
    transit: &Transit,
    sink: &mut SplitSink<Socket, Message>,
) -> Result<(), Problem> {
    if runner.store.former_confirmations(1).await?.is_empty() {
        return Ok(());
    }
    // Danach ist nur noch übrig, was dem Server wirklich fehlt.
    let mut known = transit.known.subscribe();
    let caught_up = known.wait_for(|known| *known >= data_state.newest).await;
    caught_up.map_err(|_| Problem::Lost)?;
    loop {
        let mut batch = Vec::new();
        let mut foreign = Vec::new();
        let mut size = 0;
        let mut transit_entries = transit.entries.lock().await;
        let former = runner.store.former_confirmations(RETURN_AT_ONCE).await?;
        if former.is_empty() {
            return Ok(());
        }
        for confirmation in former {
            let receipt = Receipt {
                standing: Standing::Final,
                confirmation,
            };
            let signer = servers.signer(receipt.confirmation.place.term);
            if receipt.verify(signer).is_err() {
                // Die Person hat inzwischen einem anderen Server zugestimmt.
                foreign.push(receipt.confirmation);
                continue;
            }
            let original = receipt.confirmation.accepted.original();
            size += receipt.json_size();
            transit_entries
                .in_flight
                .insert(EntryDigest::of(&original), original);
            batch.push(receipt);
            if size >= limits::BATCH {
                break;
            }
        }
        if !foreign.is_empty() {
            runner.store.drop_former(&foreign).await?;
            runner.data_changed();
        }
        drop(transit_entries);
        if !batch.is_empty() {
            info!(count = batch.len(), "Einträge gehen zurück an den Server");
            send(sink, &ClientMessage::Return(batch)).await?;
            transit.all_answered().await;
        }
    }
}

impl Transit {
    async fn all_answered(&self) {
        while !self.entries.lock().await.in_flight.is_empty() {
            self.answered.notified().await;
        }
    }
}

/// Sendet den Postausgang in kleinen Gruppen und wartet auf jede Antwort.
async fn push_outbox(
    runner: &Runner,
    account: Id,
    ask_after: Option<u64>,
    transit: &Transit,
    sink: &mut SplitSink<Socket, Message>,
) -> Result<Infallible, Problem> {
    let device = runner.key.public().id();
    let mut saved = runner.store.saved();
    let mut known = transit.known.subscribe();
    loop {
        saved.borrow_and_update();
        let known_number = *known.borrow_and_update();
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
            if ask_after.is_some_and(|newest| known_number >= newest) {
                ask_refused(runner, transit, sink).await?;
            }
            tokio::select! {
                () = runner.wake.notified() => {}
                // Über das lokale Netz kommen auch Änderungen anderer dazu.
                changed = saved.changed() => changed.map_err(|_| Problem::Lost)?,
                changed = known.changed() => changed.map_err(|_| Problem::Lost)?,
            }
            continue;
        }
        send(sink, &ClientMessage::Push(batch)).await?;
        transit.all_answered().await;
    }
}

/// Fragt nach allen fremden unbestätigten Änderungen, nach denen das Gerät auf
/// dieser Verbindung noch nicht gefragt hat.
///
/// Sie kamen über den temporären Server oder von Server 2. Lehnt Server 1 sie ab,
/// erfährt das sonst nur ihr eigenes Gerät.
async fn ask_refused(
    runner: &Runner,
    transit: &Transit,
    sink: &mut SplitSink<Socket, Message>,
) -> Result<(), Problem> {
    let own_device = runner.key.public().id();
    let mut new = Vec::new();
    {
        let mut transit = transit.entries.lock().await;
        for Change { content, .. } in runner.store.outbox().await? {
            // Nach dem Rest fragt das Gerät beim nächsten Verbinden.
            if transit.asked.len() >= limits::ASKED {
                break;
            }
            if content.timestamp.device() == own_device {
                continue;
            }
            let digest = EntryDigest::of(&Entry::Change(content.clone()));
            if transit.asked.insert(digest, content).is_none() {
                new.push(digest);
            }
        }
    }
    for digests in new.chunks(ASK_AT_ONCE) {
        send(sink, &ClientMessage::AskRefused(digests.to_vec())).await?;
    }
    Ok(())
}

struct Receiver<'a> {
    runner: &'a Runner,
    transit: &'a Transit,
    server: PublicKey,
    servers: &'a Servers,
    /// Einträge aus der Zeit vor dem letzten Neubeginn. Das Gerät liest sie erst,
    /// wenn der Server etwas davon vorenthält.
    former: Option<HashMap<EntryDigest, Entry>>,
    /// Angekommen, aber es folgen noch weitere.
    hidden_bookings: Vec<HiddenBooking>,
}

impl Receiver<'_> {
    async fn run(mut self, mut stream: SplitStream<Socket>) -> Result<Infallible, Problem> {
        loop {
            match receive(&mut stream).await? {
                ServerMessage::Confirmed(receipts) => self.confirmed(receipts).await?,
                ServerMessage::Withheld(places) => self.withheld(places).await?,
                ServerMessage::Refused(refusals) => self.refused(refusals).await?,
                ServerMessage::HiddenBookings { bookings, has_more } => {
                    self.hidden_bookings.extend(bookings);
                    if !has_more {
                        let all = std::mem::take(&mut self.hidden_bookings);
                        if self.runner.store.save_hidden_bookings(&all).await? {
                            self.runner.data_changed();
                        }
                    }
                }
                ServerMessage::Welcome(_) | ServerMessage::Ready { .. } => {
                    return Err(Problem::Protocol("Begrüßung zur falschen Zeit"));
                }
                ServerMessage::Fault(fault) => return Err(Problem::Fault(fault)),
            }
        }
    }

    async fn confirmed(&self, receipts: Vec<Receipt>) -> Result<(), Problem> {
        let mut transit = self.transit.entries.lock().await;
        let mut confirmations: Vec<Confirmation> = Vec::with_capacity(receipts.len());
        let mut known = *self.transit.known.borrow();
        let mut provisional = Vec::new();
        for receipt in receipts {
            receipt.verify(match receipt.standing {
                // Springt Server 2 nur ein, gibt er weiter, was Server 1 früher
                // unterschrieben hat.
                Standing::Final => self.servers.signer(receipt.confirmation.place.term),
                Standing::Provisional => self.server,
            })?;
            let original = receipt.confirmation.accepted.original();
            let digest = EntryDigest::of(&original);
            match receipt.standing {
                Standing::Final => {
                    let number = receipt.confirmation.place.number;
                    // Eine Lücke darf nicht unbemerkt bleiben: Das Gerät fragt
                    // später nur nach dem, was auf die letzte Nummer folgt.
                    if number > known + 1 {
                        return Err(Problem::Protocol("Lücke in den Bestätigungen"));
                    }
                    known = known.max(number);
                    confirmations.push(receipt.confirmation);
                }
                Standing::Provisional => {
                    self.save_provisional(receipt.confirmation).await?;
                    transit.provisional.insert(digest);
                    provisional.push(original.key());
                }
            }
            transit.in_flight.remove(&digest);
        }
        self.runner.store.confirm(&confirmations).await?;
        self.transit.known.send_replace(known);
        drop(transit);
        if !provisional.is_empty() {
            let status = &self.runner.status;
            status.send_modify(|status| status.on_second.extend(provisional));
        }
        self.answered();
        Ok(())
    }

    /// Löscht, was die Person nicht mehr sehen darf, und merkt sich die Plätze.
    async fn withheld(&mut self, withheld: Vec<Withheld>) -> Result<(), Problem> {
        let mut transit = self.transit.entries.lock().await;
        let mut known = *self.transit.known.borrow();
        let mut places = Vec::with_capacity(withheld.len());
        let mut entries = Vec::new();
        // Was über den temporären Server kam, liegt hier noch unbestätigt.
        let mut foreign = self.foreign_unconfirmed().await?;
        for withheld in withheld {
            withheld.verify(self.server)?;
            let number = withheld.place.number;
            if number > known + 1 {
                return Err(Problem::Protocol("Lücke in den Bestätigungen"));
            }
            known = known.max(number);
            if let Some(entry) = transit.in_flight.remove(&withheld.entry) {
                entries.push(entry);
            } else if let Some(entry) = foreign.remove(&withheld.entry) {
                entries.push(entry);
            } else if let Some(entry) = self.former().await?.remove(&withheld.entry) {
                entries.push(entry);
            }
            places.push(WithheldPlace {
                place: SignedPlace {
                    place: withheld.place,
                    signature: withheld.confirmation,
                },
                entry: withheld.entry.to_bytes(),
            });
        }
        let store = &self.runner.store;
        store.withhold(&places, &entries).await?;
        // Kam etwas davon gerade noch über das lokale Netz, muss auch das weg. Ab jetzt
        // nimmt der Speicher es nicht mehr an.
        let mut foreign = self.foreign_unconfirmed().await?;
        let digests = places.iter().map(|one| EntryDigest::from_bytes(one.entry));
        let late: Vec<_> = digests.filter_map(|one| foreign.remove(&one)).collect();
        if !late.is_empty() {
            store.withhold(&[], &late).await?;
        }
        self.transit.known.send_replace(known);
        drop(transit);
        self.answered();
        Ok(())
    }

    async fn foreign_unconfirmed(&self) -> Result<HashMap<EntryDigest, Entry>, Problem> {
        let own_device = self.runner.key.public().id();
        let outbox = self.runner.store.outbox().await?.into_iter();
        let foreign = outbox.filter(|change| change.content.timestamp.device() != own_device);
        let entries = foreign.map(|change| Entry::Change(change.content));
        Ok(entries
            .map(|entry| (EntryDigest::of(&entry), entry))
            .collect())
    }

    async fn former(&mut self) -> Result<&mut HashMap<EntryDigest, Entry>, Problem> {
        if self.former.is_none() {
            let former = self.runner.store.former_confirmations(u32::MAX).await?;
            let entries = former.into_iter().map(|former| former.accepted.original());
            let by_digest = entries.map(|entry| (EntryDigest::of(&entry), entry));
            self.former = Some(by_digest.collect());
        }
        Ok(self.former.get_or_insert_default())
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
                if refusal.standing == Standing::Final
                    && let Some(change) = transit.asked.remove(&refusal.entry)
                {
                    info!("Eine Änderung von einem anderen Gerät ist abgelehnt");
                    self.runner.store.remove_refused_foreign(&change).await?;
                    continue;
                }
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

/// Verbindet als angemeldete Person.
pub async fn connect_over(
    way: &dyn Way,
    address: &Address,
    session: &str,
) -> Result<Socket, Problem> {
    let mut cookie = HeaderValue::try_from(session).map_err(|_| Problem::NotSignedIn)?;
    cookie.set_sensitive(true);
    match open_socket_over(way, address, Some(cookie)).await {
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

/// Antwortet unter dieser Adresse ein Hauptserver, der Geräte annimmt?
///
/// Ohne Anmeldung lehnt er ab, aber erst, wenn er bereit ist. Leitet er weiter,
/// kommt die Ablehnung vom anderen. Das Cookie bekommt er dabei nicht.
pub async fn is_answering(way: &dyn Way, address: &Address) -> bool {
    match timeout(PROBE_TIMEOUT, open_socket_over(way, address, None)).await {
        Ok(Err(error)) => matches!(
            error.downcast_ref(),
            Some(tungstenite::Error::Http(response))
                if response.status() == StatusCode::UNAUTHORIZED
        ),
        _ => false,
    }
}

/// Öffnet einen WebSocket, verschlüsselt oder zum eigenen Rechner.
#[cfg(feature = "peer")]
pub async fn open_socket(
    address: &Address,
    cookie: Option<HeaderValue>,
) -> Result<Socket, Box<dyn Error + Send + Sync>> {
    open_socket_over(&super::Direct, address, cookie).await
}

async fn open_socket_over(
    way: &dyn Way,
    address: &Address,
    cookie: Option<HeaderValue>,
) -> Result<Socket, Box<dyn Error + Send + Sync>> {
    let mut request = address.uri().clone().into_client_request()?;
    if let Some(cookie) = cookie {
        request.headers_mut().insert(COOKIE, cookie);
    }
    let connector = if address.is_encrypted() {
        Connector::Rustls(tls_config()?)
    } else {
        Connector::Plain
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(limits::MESSAGE))
        .max_frame_size(Some(limits::MESSAGE));
    let line = way.open(&address.server()).await?;
    let (socket, _) =
        client_async_tls_with_config(request, line, Some(config), Some(connector)).await?;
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

pub fn now() -> WallTime {
    // Eine Uhr vor 1970 ist verstellt. Dann gilt 1970.
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    WallTime::from_unix_millis(since_epoch.as_millis() as u64)
}
