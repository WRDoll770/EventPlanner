//! Die Verbindung zu einem Originalgerät.

use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    response::Response,
};
use ep_sync::{
    Fault,
    temp_share::{DeviceMessage, Link, OfferedFile, Refusal, ServerMessage, ShareKey, limits},
};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::{
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval, sleep_until, timeout, timeout_at},
};
use tracing::debug;

use super::{
    may_share,
    relay::{Device, PasswordGate},
};
use crate::{
    auth::{Password, SignedIn, hex},
    error::ApiError,
    server::AppState,
};

/// So lange darf ein Gerät fehlen, bevor seine Tempshares enden und laufende
/// Downloads abbrechen.
const DEVICE_GRACE: Duration = Duration::from_secs(60);
const PING_EVERY: Duration = Duration::from_secs(20);
/// Kürzer als [`DEVICE_GRACE`], damit sich das Gerät noch neu verbinden kann.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(50);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
/// So lange wartet der Server am Ende darauf, dass auch das Gerät auflegt.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

pub async fn connect(
    State(state): State<AppState>,
    signed_in: SignedIn,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|_| ApiError::NeedsWebSocket)?;
    Ok(upgrade
        .max_message_size(limits::MESSAGE)
        .max_frame_size(limits::MESSAGE)
        .on_upgrade(async move |socket| {
            let (sender, messages) = mpsc::unbounded_channel();
            let device = Device {
                connection: state.temp_shares.new_connection(),
                owner: Arc::new(signed_in),
                sender,
            };
            let mut connection = Connection {
                state: &state,
                device,
                last_sign: Instant::now(),
            };
            connection.run(socket, messages).await;
            connection.wait_for_return().await;
        }))
}

/// Warum eine Verbindung endet. Ohne Grund ist das Gerät weg.
struct End(Option<Fault>);

struct Connection<'a> {
    state: &'a AppState,
    device: Device,
    /// Das letzte Lebenszeichen des Geräts.
    last_sign: Instant,
}

impl Connection<'_> {
    async fn run(
        &mut self,
        socket: WebSocket,
        mut messages: mpsc::UnboundedReceiver<ServerMessage>,
    ) {
        let (mut sink, mut stream) = socket.split();
        let state = self.state;
        let owner = Arc::clone(&self.device.owner);
        // Senden und Empfangen laufen unabhängig, sonst könnten sich Gerät und
        // Server bei vollen Puffern gegenseitig sperren.
        let end = tokio::select! {
            Err(end) = self.receive_all(&mut stream) => end,
            Err(end) = send_all(state, &owner, &mut sink, &mut messages) => end,
            () = state.store.closed() => End(None),
        };
        self.state.temp_shares.disconnect(self.device.connection);
        if let End(Some(fault)) = end {
            if fault == Fault::NotSignedIn {
                self.state
                    .temp_shares
                    .end_connection(self.device.connection);
            }
            let _ = timeout(CLOSE_TIMEOUT, async {
                let _ = send(&mut sink, &ServerMessage::Fault { fault }).await;
                let _ = sink.close().await;
                // Legt der Server auf, solange noch etwas ankommt, verwirft das
                // System des Geräts unter Umständen auch den Grund.
                while let Some(Ok(_)) = stream.next().await {}
            })
            .await;
        }
        debug!("Ein Originalgerät ist getrennt");
    }

    /// Meldet sich das Gerät nicht rechtzeitig wieder, enden seine Tempshares.
    async fn wait_for_return(&self) {
        tokio::select! {
            () = sleep_until(self.last_sign + DEVICE_GRACE) => {}
            () = self.state.store.closed() => {}
        }
        self.state
            .temp_shares
            .end_connection(self.device.connection);
    }

    async fn receive_all(
        &mut self,
        stream: &mut SplitStream<WebSocket>,
    ) -> Result<Infallible, End> {
        loop {
            let next = timeout_at(self.last_sign + SILENCE_TIMEOUT, stream.next())
                .await
                .map_err(|_| End(None))?;
            self.last_sign = Instant::now();
            match next {
                Some(Ok(Message::Text(text))) => {
                    let message = DeviceMessage::from_json(&text)
                        .map_err(|_| End(Some(Fault::BadMessage)))?;
                    self.handle(message).await?;
                }
                Some(Ok(Message::Binary(frame))) => {
                    let relay = &self.state.temp_shares;
                    if !relay.answer_frame(self.device.connection, &frame) {
                        return Err(End(Some(Fault::BadMessage)));
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(End(None)),
            }
        }
    }

    async fn handle(&self, message: DeviceMessage) -> Result<(), End> {
        let relay = &self.state.temp_shares;
        let account = self.device.owner.person.account().id();
        let answer = match message {
            DeviceMessage::Offer {
                key,
                files,
                password,
                duration_ms,
            } => {
                let duration = Duration::from_millis(duration_ms);
                let result = self.offer(&key, files, password, duration).await?;
                shared(key.link(), result)
            }
            DeviceMessage::Extend { link, duration_ms } => {
                let owner = self.device.owner.reload(self.state).await?;
                let duration = Duration::from_millis(duration_ms);
                shared(link, relay.extend(owner.person, link, duration))
            }
            DeviceMessage::End { link } => {
                relay.end(account, link);
                return Ok(());
            }
            DeviceMessage::Failed { request, problem } => {
                relay.answer(self.device.connection, request, Err(problem));
                return Ok(());
            }
        };
        let _ = self.device.sender.send(answer);
        Ok(())
    }

    async fn offer(
        &self,
        key: &ShareKey,
        mut files: Vec<OfferedFile>,
        password: Option<String>,
        duration: Duration,
    ) -> Result<Result<u64, Refusal>, End> {
        let owner = self.device.owner.reload(self.state).await?;
        if !may_share(&owner) {
            // Vielleicht läuft noch einer von vor dem Verbindungsabbruch.
            super::recheck(self.state).await;
            return Ok(Err(Refusal::NotAllowed));
        }
        if !is_valid(&files, password.as_deref()) {
            return Ok(Err(Refusal::BadOffer));
        }
        for file in &mut files {
            file.name = safe_name(&file.name);
        }
        let relay = &self.state.temp_shares;
        let link = key.link();
        let result = match relay.resume(&self.device, link, &files) {
            Some(result) => result,
            None => {
                let gate = match password {
                    None => None,
                    Some(password) => Some(PasswordGate {
                        // Daraus berechnet, damit das Cookie auch nach einem
                        // Neustart des Servers noch gilt.
                        access: hex(&key.derive(&format!("access {password}"))),
                        hash: self.state.auth.hash(Password::from(password)).await?,
                    }),
                };
                relay.insert(&self.device, link, files, gate, duration)
            }
        };
        // Wurde das Recht genau währenddessen entzogen, hat die Prüfung diesen
        // Tempshare noch nicht gesehen.
        if result.is_ok() && !may_share(&self.device.owner.reload(self.state).await?) {
            relay.end(owner.person.account().id(), link);
            return Ok(Err(Refusal::NotAllowed));
        }
        Ok(result)
    }
}

fn shared(link: Link, result: Result<u64, Refusal>) -> ServerMessage {
    match result {
        Ok(remaining_ms) => ServerMessage::Shared { link, remaining_ms },
        Err(reason) => ServerMessage::Refused { link, reason },
    }
}

fn is_valid(files: &[OfferedFile], password: Option<&str>) -> bool {
    let is_length = |text: &str, longest| (1..=longest).contains(&text.chars().count());
    (1..=limits::FILES).contains(&files.len())
        && files
            .iter()
            .all(|file| is_length(file.name.trim(), limits::NAME))
        && password.is_none_or(|password| is_length(password, limits::PASSWORD))
}

/// Ersetzt, was einen Pfad ergäbe oder den Namen anders aussehen ließe, als er
/// ist. Mit umgekehrter Schreibrichtung sähe `fdp.exe` sonst aus wie `exe.pdf`.
fn safe_name(name: &str) -> String {
    let is_unsafe = |character: char| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\'
                    | '\u{61c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{feff}'
            )
    };
    name.trim().replace(is_unsafe, "_")
}

impl From<ApiError> for End {
    fn from(error: ApiError) -> Self {
        Self(Some(match error {
            ApiError::NotSignedIn => Fault::NotSignedIn,
            _ => Fault::Internal,
        }))
    }
}

async fn send_all(
    state: &AppState,
    owner: &SignedIn,
    sink: &mut SplitSink<WebSocket, Message>,
    messages: &mut mpsc::UnboundedReceiver<ServerMessage>,
) -> Result<Infallible, End> {
    let mut local_address = state.temp_shares.watch_local_address();
    // Jedes Gerät erfährt die Adresse gleich zu Beginn und bei jeder Änderung.
    local_address.mark_changed();
    let mut ping = interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            // Die Adresse zuerst. Sonst zeigt das Gerät kurz einen falschen Code.
            biased;
            Ok(()) = local_address.changed() => {
                let address = state.store.local_address().await.map_err(ApiError::from)?;
                send(sink, &ServerMessage::LocalAddress { address }).await?;
            }
            message = messages.recv() => send(sink, &message.ok_or(End(None))?).await?,
            _ = ping.tick() => {
                // Hier fällt auf, wer abgemeldet wurde oder über Keycloak die Rolle
                // verloren hat. Schaltet ein Admin das Recht ab, wirkt das sofort.
                if !may_share(&owner.reload(state).await?) {
                    super::recheck(state).await;
                }
                send_raw(sink, Message::Ping(Vec::new().into())).await?;
            }
        }
    }
}

async fn send(
    sink: &mut SplitSink<WebSocket, Message>,
    message: &ServerMessage,
) -> Result<(), End> {
    send_raw(sink, Message::text(message.to_json())).await
}

async fn send_raw(sink: &mut SplitSink<WebSocket, Message>, message: Message) -> Result<(), End> {
    timeout(SEND_TIMEOUT, sink.send(message))
        .await
        .map_err(|_| End(None))?
        .map_err(|_| End(None))
}
