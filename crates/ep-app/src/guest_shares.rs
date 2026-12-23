//! Tempshares anderer Geräte, solange dieser PC der temporäre Server ist.
//!
//! Er reicht ihre Dateien genauso weiter wie der Hauptserver und speichert nichts
//! davon. Die Empfänger kommen über denselben Zugang wie bei den eigenen Tempshares,
//! siehe `direct_share.rs`.

use std::{net::IpAddr, sync::Arc, time::Duration};

use axum::body::Bytes;
use ep_core::TempShare;
use ep_discovery::{Guest, GuestStream};
use ep_share_relay::{ConnectionId, Device, PasswordGate, Relay, is_valid_offer, safe_name};
use ep_sync::temp_share::{
    DeviceMessage, Link, OfferedFile, Refusal, ServerMessage, ShareKey, lan_times, limits,
};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout, timeout_at},
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

use crate::{
    direct_share::{Sender, checksum},
    workspace::local_time,
};

/// So lange darf ein Gerät fehlen, etwa beim Wechsel des WLANs. Laufende Downloads
/// warten so lange.
const DEVICE_GRACE: Duration = Duration::from_secs(60);
/// Nach dem letzten Byte fragt eine App vielleicht noch nach einer Prüfsumme.
const LAST_QUESTIONS: Duration = Duration::from_secs(5);
/// So oft sieht der PC nach, ob die letzten Downloads fertig oder abgelaufen sind.
const CHECK_LAST_DOWNLOADS: Duration = Duration::from_millis(250);
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);

/// Nimmt Tempshares anderer Geräte an.
#[derive(Clone)]
pub struct GuestShares {
    relay: Arc<Relay<Sender>>,
    /// Meldet, dass sich etwas geändert hat. Dann geht der Zugang auf oder zu.
    changed: watch::Sender<()>,
    /// Der Anschluss, solange der Zugang offen ist.
    port: watch::Receiver<Option<u16>>,
}

impl GuestShares {
    pub const fn new(
        relay: Arc<Relay<Sender>>,
        changed: watch::Sender<()>,
        port: watch::Receiver<Option<u16>>,
    ) -> Self {
        Self {
            relay,
            changed,
            port,
        }
    }

    /// Lädt gerade jemand etwas über diesen Rechner?
    pub fn is_loading(&self) -> bool {
        self.relay.is_loading()
    }

    /// Bedient ein angenommenes Gerät, bis es zu lange weg ist oder gehen muss. Danach
    /// sind seine Tempshares beendet, auch wenn der Aufrufer vorher aufhört.
    ///
    /// Nach `closing` läuft nur noch zu Ende, was gerade jemand lädt, höchstens bis der
    /// Tempshare abläuft.
    pub async fn serve(&self, guest: Guest, closing: CancellationToken) {
        let Guest {
            pass,
            own_address,
            stream,
            ..
        } = guest;
        let (sender, messages) = mpsc::unbounded_channel();
        let mut session = Session {
            guests: self,
            device: Device {
                connection: self.relay.new_connection(),
                owner: Arc::new(Sender {
                    account: pass.account,
                    name: pass.name.as_str().to_owned(),
                }),
                sender,
            },
            may_share: pass.may_share_temporarily(),
            own_address: own_address.ip(),
            last_sign: Instant::now(),
            closing,
        };
        let permit = stream.permit();
        tokio::select! {
            () = permit.ended() => {}
            () = session.run(stream, messages) => {}
        }
    }
}

struct Session<'a> {
    guests: &'a GuestShares,
    device: Device<Sender>,
    may_share: bool,
    /// Unter dieser Adresse hat das Gerät den PC gefunden. Dort erreichen ihn auch die
    /// Empfänger im selben Netz.
    own_address: IpAddr,
    /// Das letzte Lebenszeichen des Geräts.
    last_sign: Instant,
    /// Dieser PC ist nicht mehr der temporäre Server.
    closing: CancellationToken,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.guests.relay.end_connection(self.device.connection);
        self.guests.changed.send_replace(());
    }
}

impl Session<'_> {
    async fn run(&mut self, stream: GuestStream, messages: mpsc::UnboundedReceiver<ServerMessage>) {
        self.exchange(stream, messages).await;
        // Meldet es sich mit einer neuen Verbindung, gehen die Tempshares auf sie über.
        self.guests.relay.disconnect(self.device.connection);
        tokio::select! {
            () = sleep_until(self.last_sign + DEVICE_GRACE) => {}
            // Eine neue nimmt der PC dann nicht mehr an.
            () = self.closing.cancelled() => {}
        }
    }

    async fn exchange(
        &mut self,
        stream: GuestStream,
        mut messages: mpsc::UnboundedReceiver<ServerMessage>,
    ) {
        let config = WebSocketConfig::default()
            .max_message_size(Some(limits::MESSAGE))
            .max_frame_size(Some(limits::MESSAGE));
        let opening = accept_async_with_config(stream, Some(config));
        let Ok(Ok(socket)) = timeout(SETUP_TIMEOUT, opening).await else {
            return;
        };
        let (mut sink, mut stream) = socket.split();
        let mut port = self.guests.port.clone();
        port.mark_changed();
        let own_address = self.own_address;
        let closing = self.closing.clone();
        let finishing = finish(self.guests, self.device.connection, &closing);
        // Senden und Empfangen laufen unabhängig, sonst könnten sich beide Seiten bei
        // vollen Puffern gegenseitig sperren.
        let sending = async {
            let mut ping = interval(lan_times::PING_EVERY);
            ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut is_closing = false;
            loop {
                let message = tokio::select! {
                    message = messages.recv() => match message {
                        Some(message) => Message::text(message.to_json()),
                        None => return,
                    },
                    () = closing.cancelled(), if !is_closing => {
                        is_closing = true;
                        Message::text(ServerMessage::Closing.to_json())
                    }
                    Ok(()) = port.changed(), if !is_closing => {
                        let port = *port.borrow_and_update();
                        let address = port.map(|port| format!("http://{own_address}:{port}"));
                        Message::text(ServerMessage::LocalAddress { address }.to_json())
                    }
                    _ = ping.tick() => Message::Ping(Bytes::new()),
                };
                if !matches!(timeout(SEND_TIMEOUT, sink.send(message)).await, Ok(Ok(()))) {
                    return;
                }
            }
        };
        let receiving = async {
            loop {
                let next = timeout_at(self.last_sign + lan_times::SILENCE, stream.next()).await;
                let Ok(Some(Ok(message))) = next else {
                    return;
                };
                self.last_sign = Instant::now();
                let is_understood = match message {
                    Message::Text(text) => match DeviceMessage::from_json(&text) {
                        Ok(message) => {
                            self.handle(message);
                            true
                        }
                        Err(_) => false,
                    },
                    Message::Binary(frame) => {
                        let relay = &self.guests.relay;
                        relay.answer_frame(self.device.connection, &frame)
                    }
                    Message::Ping(_) | Message::Pong(_) => true,
                    Message::Close(_) | Message::Frame(_) => false,
                };
                if !is_understood {
                    return;
                }
            }
        };
        tokio::select! {
            () = sending => {}
            () = receiving => {}
            () = finishing => {}
        }
    }

    fn handle(&self, message: DeviceMessage) {
        let relay = &self.guests.relay;
        let account = self.device.owner.account;
        let answer = match message {
            DeviceMessage::Offer {
                key,
                files,
                password,
                duration_ms,
                has_checksums,
            } => {
                // Das Gerät hat es noch nicht erfahren. Beim Hauptserver meldet es ihn
                // ohnehin an, und eine Absage hier könnte den Tempshare beenden.
                if self.closing.is_cancelled() {
                    return;
                }
                let duration = Duration::from_millis(duration_ms);
                shared(
                    key.link(),
                    self.offer(&key, files, has_checksums, password, duration),
                )
            }
            DeviceMessage::Extend { link, duration_ms } => {
                let duration = Duration::from_millis(duration_ms);
                let result = match self.may_share {
                    true => relay.extend_approved(account, link, duration),
                    false => Err(Refusal::NotAllowed),
                };
                shared(link, result)
            }
            DeviceMessage::End { link } => {
                relay.end(account, link);
                self.guests.changed.send_replace(());
                return;
            }
            DeviceMessage::Failed { request, problem } => {
                relay.answer(self.device.connection, request, Err(problem));
                return;
            }
        };
        let _ = self.device.sender.send(answer);
        self.guests.changed.send_replace(());
    }

    fn offer(
        &self,
        key: &ShareKey,
        mut files: Vec<OfferedFile>,
        has_checksums: bool,
        password: Option<String>,
        duration: Duration,
    ) -> Result<u64, Refusal> {
        if !self.may_share {
            return Err(Refusal::NotAllowed);
        }
        if !is_valid_offer(&files, password.as_deref()) {
            return Err(Refusal::BadOffer);
        }
        for file in &mut files {
            file.name = safe_name(&file.name);
        }
        let relay = &self.guests.relay;
        let link = key.link();
        if let Some(resumed) = relay.resume(&self.device, link, &files, has_checksums) {
            let remaining = Duration::from_millis(resumed?);
            // Vielleicht hat die Person inzwischen über den Hauptserver verlängert.
            let missing = duration.saturating_sub(remaining);
            return relay.extend_approved(self.device.owner.account, link, missing);
        }
        let gate = password.map(|password| PasswordGate {
            hash: checksum(password.as_bytes()),
            access: checksum(&key.local_access(&password)),
        });
        let now = local_time();
        let mut rules = TempShare::approved(now, now, gate.is_some());
        rules
            .extend_approved(now, duration)
            .map_err(|_| Refusal::BadOffer)?;
        relay.insert(&self.device, link, files, has_checksums, gate, rules)
    }
}

/// Lässt nach `closing` zu Ende laufen, was gerade jemand lädt.
async fn finish(guests: &GuestShares, connection: ConnectionId, closing: &CancellationToken) {
    closing.cancelled().await;
    let relay = &guests.relay;
    relay.close(connection);
    guests.changed.send_replace(());
    let mut last_use = None;
    loop {
        relay.stop_expired(connection);
        if relay.is_in_use(connection) {
            last_use = Some(Instant::now());
        } else if last_use.is_none_or(|last| last.elapsed() >= LAST_QUESTIONS) {
            return;
        }
        sleep(CHECK_LAST_DOWNLOADS).await;
    }
}

fn shared(link: Link, result: Result<u64, Refusal>) -> ServerMessage {
    match result {
        Ok(remaining_ms) => ServerMessage::Shared { link, remaining_ms },
        Err(reason) => ServerMessage::Refused { link, reason },
    }
}
