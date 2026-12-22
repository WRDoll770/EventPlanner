//! Abgleich mit den Geräten über einen WebSocket. Den Ablauf beschreibt
//! `docs/ABGLEICH.md`.

use std::{convert::Infallible, time::Duration};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    http::Method,
    response::Response,
};
use ep_core::{Accepted, Entry, Known, NotAccepted, Place, Signature, Term, judge};
use ep_store::StoreError;
use ep_sync::{
    ClientMessage, Fault, Handshake, Hello, LastKnown, PublicKey, Receipt, RefusalReceipt,
    SUPPORTED_VERSIONS, SecretKey, ServerMessage, SignedEntry, Standing, Welcome, choose_version,
    limits,
};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::{
    sync::{OnceCell, mpsc, watch},
    time::{MissedTickBehavior, interval, timeout},
};
use tracing::{debug, error};

use crate::{
    auth::{SignedIn, now, random_bytes},
    error::ApiError,
    server::{AppState, Endpoint},
};

/// Nummer der ersten Serverliste. Solange dieser Server keinen zweiten kennt,
/// ändert sie sich nicht. Das Einrichten kommt mit #80.
const TERM: Term = Term {
    promotions: 0,
    revision: 0,
};
/// Dieser Server ist immer Hauptserver 1 und bestätigt deshalb endgültig.
const STANDING: Standing = Standing::Final;

/// So lange darf jeder Schritt beim Verbinden dauern.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// So oft bekommt jedes Gerät ein Lebenszeichen und muss darauf antworten.
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(50);
/// So lange wartet der Server am Ende darauf, dass auch das Gerät auflegt.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
/// So viele Bestätigungen lädt der Server höchstens auf einmal.
const LOAD_AT_ONCE: u32 = 100;

pub fn endpoint() -> Endpoint {
    Endpoint::new(Method::GET, "/api/sync", connect)
}

/// Was alle Verbindungen gemeinsam haben.
pub struct SyncState {
    key: OnceCell<SecretKey>,
    /// Ändert sich, sobald es neue Bestätigungen gibt.
    news: watch::Sender<()>,
    /// Ändert sich, sobald Sitzungen vorzeitig enden.
    sign_ins: watch::Sender<()>,
}

impl SyncState {
    pub fn new() -> Self {
        Self {
            key: OnceCell::new(),
            news: watch::Sender::new(()),
            sign_ins: watch::Sender::new(()),
        }
    }

    /// Trennt alle Geräte, deren Sitzung nicht mehr gilt, ohne auf das nächste
    /// Lebenszeichen zu warten.
    pub fn recheck_sign_ins(&self) {
        self.sign_ins.send_replace(());
    }
}

/// Der Schlüssel des Servers. Er entsteht beim ersten Verbinden und liegt danach
/// in der Datenbank, damit ihn auch ein Backup enthält.
async fn server_key(state: &AppState) -> Result<&SecretKey, StoreError> {
    let create = async || {
        let secret = state.store.own_secret(random_bytes()).await?;
        Ok(SecretKey::from_bytes(&secret))
    };
    state.sync.key.get_or_try_init(create).await
}

async fn connect(
    State(state): State<AppState>,
    signed_in: SignedIn,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|_| ApiError::NeedsWebSocket)?;
    Ok(upgrade
        .max_message_size(limits::MESSAGE)
        .max_frame_size(limits::MESSAGE)
        .on_upgrade(async move |mut socket| {
            let accepted = timeout(SETUP_TIMEOUT, shake_hands(&state, &signed_in, &mut socket))
                .await
                .unwrap_or(Err(End::Gone));
            let session = match accepted {
                Ok((device, sent)) => Session {
                    state: &state,
                    signed_in,
                    device,
                    sent,
                },
                Err(End::Gone) => return,
                Err(End::Fault(fault)) => {
                    let _ = send(&mut socket, &ServerMessage::Fault(fault)).await;
                    let _ = timeout(CLOSE_TIMEOUT, async {
                        let _ = socket.close().await;
                        drain(&mut socket).await;
                    })
                    .await;
                    return;
                }
            };
            session.run(socket).await;
        }))
}

/// Warum eine Verbindung endet.
#[derive(Debug)]
enum End {
    /// Das Gerät ist weg oder antwortet nicht mehr.
    Gone,
    /// Das Gerät erfährt noch den Grund.
    Fault(Fault),
}

impl From<Fault> for End {
    fn from(fault: Fault) -> Self {
        Self::Fault(fault)
    }
}

impl From<StoreError> for End {
    fn from(error: StoreError) -> Self {
        // Die Ursache steht nur im Protokoll.
        error!(error = &error as &dyn std::error::Error, "Abgleich");
        Self::Fault(Fault::Internal)
    }
}

impl From<ApiError> for End {
    fn from(error: ApiError) -> Self {
        Self::Fault(match error {
            ApiError::NotSignedIn => Fault::NotSignedIn,
            _ => Fault::Internal,
        })
    }
}

/// Einigt sich mit dem Gerät und prüft, dass es seinen Schlüssel hat.
///
/// Liefert den Schlüssel und die Nummer, bis zu der das Gerät alles kennt.
async fn shake_hands(
    state: &AppState,
    signed_in: &SignedIn,
    socket: &mut WebSocket,
) -> Result<(PublicKey, u64), End> {
    let ClientMessage::Hello(hello) = receive(socket).await? else {
        return Err(Fault::BadMessage.into());
    };
    let Hello {
        versions,
        device,
        nonce,
    } = hello;
    let version = choose_version(SUPPORTED_VERSIONS, &versions).ok_or(Fault::Version)?;
    let key = server_key(state).await?;
    let handshake = Handshake {
        offered: versions,
        version,
        device,
        device_nonce: nonce,
        server: key.public(),
        server_nonce: random_bytes(),
        standing: STANDING,
        term: TERM,
        time: now(),
        account: signed_in.person.account().id(),
    };
    let welcome = ServerMessage::Welcome(Welcome {
        version,
        server: handshake.server,
        nonce: handshake.server_nonce,
        standing: handshake.standing,
        term: handshake.term,
        time: handshake.time,
        account: handshake.account,
        signature: handshake.sign_as_server(key),
    });
    send(socket, &welcome).await?;

    let ClientMessage::Proof(proof) = receive(socket).await? else {
        return Err(Fault::BadMessage.into());
    };
    handshake
        .verify_device(&proof.signature)
        .map_err(|_| Fault::BadSignature)?;
    let store = &state.store;
    store
        .remember_device(device.id(), &device.to_bytes())
        .await?;
    let resumed = match &proof.last {
        Some(last) => is_known(state, last).await?,
        None => true,
    };
    send(socket, &ServerMessage::Ready { resumed }).await?;
    let sent = proof.last.filter(|_| resumed);
    Ok((device, sent.map_or(0, |last| last.place.number)))
}

/// Hat dieser Server die letzte Bestätigung des Geräts wirklich ausgestellt?
async fn is_known(state: &AppState, last: &LastKnown) -> Result<bool, StoreError> {
    let Some(before) = last.place.number.checked_sub(1) else {
        return Ok(false);
    };
    let stored = state.store.confirmations_after(before, 1).await?;
    Ok(stored.first().is_some_and(|stored| {
        stored.place == last.place && stored.server_signature == last.signature
    }))
}

/// Eine Verbindung, auf der sich beide Seiten ausgewiesen haben.
struct Session<'a> {
    state: &'a AppState,
    signed_in: SignedIn,
    device: PublicKey,
    /// Bis zu dieser Nummer hat das Gerät alles bekommen.
    sent: u64,
}

impl Session<'_> {
    async fn run(self, socket: WebSocket) {
        let (sink, mut stream) = socket.split();
        // Senden und Empfangen laufen unabhängig, sonst könnten sich Gerät und
        // Server bei vollen Puffern gegenseitig sperren.
        let (answers, waiting) = mpsc::channel(1);
        let receiving = async {
            let Err(end) = self.receive_all(&mut stream, &answers).await;
            match end {
                // Die Seite, die sendet, beendet danach die Verbindung.
                End::Fault(fault) => {
                    let _ = answers.send(ServerMessage::Fault(fault)).await;
                }
                End::Gone if answers.is_closed() => {}
                End::Gone => return,
            }
            drain(&mut stream).await;
        };
        let sending = async {
            self.send_all(sink, waiting).await;
            tokio::time::sleep(CLOSE_TIMEOUT).await;
        };
        tokio::select! {
            () = receiving => {}
            () = sending => {}
            () = self.state.store.closed() => {}
        }
        debug!("Ein Gerät ist getrennt");
    }

    async fn receive_all(
        &self,
        stream: &mut SplitStream<WebSocket>,
        answers: &mpsc::Sender<ServerMessage>,
    ) -> Result<Infallible, End> {
        loop {
            let ClientMessage::Push(entries) = receive(stream).await? else {
                return Err(Fault::BadMessage.into());
            };
            for answer in self.accept(entries).await? {
                answers.send(answer).await.map_err(|_| End::Gone)?;
            }
        }
    }

    /// Prüft und speichert, was das Gerät schickt.
    ///
    /// Neues bestätigt nicht diese Antwort, sondern [`Session::send_all`] in der
    /// allgemeinen Reihenfolge. Hier stehen nur Ablehnungen und Bestätigungen,
    /// die das Gerät schon einmal bekommen haben müsste.
    async fn accept(&self, entries: Vec<SignedEntry>) -> Result<Vec<ServerMessage>, End> {
        let device = self.device.id();
        for signed in &entries {
            if signed.entry.timestamp().device() != device {
                return Err(Fault::WrongSender.into());
            }
            signed
                .verify(self.device)
                .map_err(|_| Fault::BadSignature)?;
            if signed.json_size() > limits::ENTRY {
                return Err(Fault::BadMessage.into());
            }
        }
        // Rechte und Anmeldung können sich seit dem Verbinden geändert haben.
        let person = self.signed_in.reload(self.state).await?.person;
        let key = server_key(self.state).await?;
        let judge = |entry: Entry, known: Known<'_>| judge(person, entry, now(), known);
        let sign = |accepted: &Accepted, device_signature: &Signature, place: Place| {
            Receipt::sign(key, STANDING, accepted, device_signature, place)
        };
        let signed: Vec<_> = entries
            .into_iter()
            .map(|signed| (signed.entry, signed.signature))
            .collect();
        let outcomes = self
            .state
            .store
            .accept(&signed, TERM, &judge, &sign)
            .await?;
        self.state.sync.news.send_replace(());

        let mut answers = Vec::new();
        let mut refusals = Vec::new();
        for ((entry, _), outcome) in signed.iter().zip(outcomes) {
            match outcome {
                Ok(confirmation) if confirmation.place.number <= self.sent => {
                    let receipt = Receipt {
                        standing: STANDING,
                        confirmation,
                    };
                    answers.push(ServerMessage::Confirmed(vec![receipt]));
                }
                Ok(_) => {}
                Err(NotAccepted::Refused(refusal)) => {
                    refusals.push(RefusalReceipt::new(key, STANDING, entry, refusal));
                }
                Err(NotAccepted::WrongAuthor) => return Err(Fault::WrongSender.into()),
                Err(error @ NotAccepted::TimestampsExhausted) => {
                    error!(error = &error as &dyn std::error::Error, "Abgleich");
                    return Err(Fault::Internal.into());
                }
            }
        }
        if !refusals.is_empty() {
            answers.push(ServerMessage::Refused(refusals));
        }
        Ok(answers)
    }

    /// Sendet alles Bestätigte der Reihe nach, dazu Antworten und Lebenszeichen.
    async fn send_all(
        &self,
        mut sink: SplitSink<WebSocket, Message>,
        mut answers: mpsc::Receiver<ServerMessage>,
    ) {
        let result = self.send_until_end(&mut sink, &mut answers).await;
        let Err(end) = result;
        if let End::Fault(fault) = end {
            let _ = send(&mut sink, &ServerMessage::Fault(fault)).await;
        }
        let _ = timeout(SETUP_TIMEOUT, sink.close()).await;
    }

    async fn send_until_end(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        answers: &mut mpsc::Receiver<ServerMessage>,
    ) -> Result<Infallible, End> {
        let mut news = self.state.sync.news.subscribe();
        let mut sign_ins = self.state.sync.sign_ins.subscribe();
        let mut ping = interval(PING_EVERY);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut sent = self.sent;
        loop {
            sent = self.send_confirmations(sink, sent).await?;
            tokio::select! {
                changed = news.changed() => changed.map_err(|_| End::Gone)?,
                changed = sign_ins.changed() => {
                    changed.map_err(|_| End::Gone)?;
                    self.signed_in.reload(self.state).await?;
                }
                answer = answers.recv() => match answer.ok_or(End::Gone)? {
                    ServerMessage::Fault(fault) => return Err(fault.into()),
                    answer => send(sink, &answer).await?,
                },
                _ = ping.tick() => {
                    // Wer abgemeldet wurde, bekommt auch nichts Neues mehr.
                    self.signed_in.reload(self.state).await?;
                    send_raw(sink, Message::Ping(Vec::new().into())).await?;
                }
            }
        }
    }

    /// Sendet alles nach `sent` und liefert die Nummer des Letzten.
    async fn send_confirmations(
        &self,
        sink: &mut SplitSink<WebSocket, Message>,
        mut sent: u64,
    ) -> Result<u64, End> {
        loop {
            let confirmations = self
                .state
                .store
                .confirmations_after(sent, LOAD_AT_ONCE)
                .await?;
            let Some(last) = confirmations.last() else {
                return Ok(sent);
            };
            sent = last.place.number;
            let mut batch = Vec::new();
            let mut size = 0;
            for confirmation in confirmations {
                let receipt = Receipt {
                    standing: STANDING,
                    confirmation,
                };
                size += receipt.json_size();
                batch.push(receipt);
                if size >= limits::BATCH {
                    let batch = std::mem::take(&mut batch);
                    send(sink, &ServerMessage::Confirmed(batch)).await?;
                    size = 0;
                }
            }
            if !batch.is_empty() {
                send(sink, &ServerMessage::Confirmed(batch)).await?;
            }
        }
    }
}

/// Liest bis zum Ende, ohne etwas davon zu beachten.
///
/// Legt der Server auf, solange noch etwas vom Gerät ankommt, verwirft dessen
/// System unter Umständen auch die letzte Nachricht mit dem Grund.
async fn drain(stream: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin)) {
    while let Some(Ok(_)) = stream.next().await {}
}

async fn send(
    sink: &mut (impl SinkExt<Message> + Unpin),
    message: &ServerMessage,
) -> Result<(), End> {
    send_raw(sink, Message::text(message.to_json())).await
}

async fn send_raw(sink: &mut (impl SinkExt<Message> + Unpin), message: Message) -> Result<(), End> {
    timeout(SEND_TIMEOUT, sink.send(message))
        .await
        .map_err(|_| End::Gone)?
        .map_err(|_| End::Gone)
}

/// Wartet auf die nächste Nachricht. Auch jedes Lebenszeichen beginnt die Frist
/// von vorn.
async fn receive(
    stream: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin),
) -> Result<ClientMessage, End> {
    loop {
        let next = timeout(SILENCE_TIMEOUT, stream.next())
            .await
            .map_err(|_| End::Gone)?;
        match next {
            Some(Ok(Message::Text(text))) => {
                return ClientMessage::from_json(&text).map_err(|_| Fault::BadMessage.into());
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Binary(_))) => return Err(Fault::BadMessage.into()),
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(End::Gone),
        }
    }
}
