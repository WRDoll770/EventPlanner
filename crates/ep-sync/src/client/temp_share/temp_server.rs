//! Dieselben Tempshares am temporären Server.
//!
//! Der Weg über den Hauptserver läuft daneben unverändert weiter. Fällt einer aus,
//! gilt der Code des anderen trotzdem.

use std::{collections::HashSet, convert::Infallible, future::pending, pin::pin, sync::Arc};

use futures_util::StreamExt;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Semaphore, mpsc},
    task::JoinSet,
    time::{Instant, timeout, timeout_at},
};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

use super::{
    Answers, Extension, Nudge, Peer, READS_AT_ONCE, READY_PARTS, SETUP_TIMEOUT, Shared, now,
    send_all,
};
use crate::{
    client::way::OnlineWay,
    lan::Wish,
    temp_share::{
        DeviceMessage, Link, ServerMessage, ShareOverview, TempServerAccess, lan_times, limits,
        millis,
    },
};

/// Nur der Form halber, denn die Verbindung steht schon.
const ADDRESS: &str = "ws://temp-server/";

/// Der Blick auf alles Geteilte für den temporären Server.
#[derive(Clone)]
pub struct TempServerShares {
    pub(super) shared: Arc<Shared>,
    pub(super) nudges: mpsc::UnboundedSender<Nudge>,
}

impl TempServerShares {
    /// Teilt über den temporären Server, bis die Verbindung endet. `stream` gehört zu
    /// einem angenommenen Gerät.
    pub async fn visit(&self, stream: impl AsyncRead + AsyncWrite + Unpin) {
        let config = WebSocketConfig::default()
            .max_message_size(Some(limits::MESSAGE))
            .max_frame_size(Some(limits::MESSAGE));
        let opening = client_async_with_config(ADDRESS, stream, Some(config));
        let Ok(Ok((socket, _))) = timeout(SETUP_TIMEOUT, opening).await else {
            return;
        };
        let (sink, stream) = socket.split();
        let (messages, waiting_messages) = mpsc::unbounded_channel();
        let (parts, waiting_parts) = mpsc::channel(READY_PARTS);
        let answers = Answers {
            shared: Arc::clone(&self.shared),
            peer: Peer::TempServer,
            messages,
            parts,
            permits: Arc::new(Semaphore::new(READS_AT_ONCE)),
            running: JoinSet::new(),
        };
        let (_present, extensions) =
            Present::enter(&self.shared, TempServerAccess::Connected { address: None });
        let sending = pin!(send_all(sink, waiting_messages, waiting_parts));
        tokio::select! {
            () = self.follow(stream, answers, extensions) => {}
            () = sending => {}
        }
    }

    async fn follow<E>(
        &self,
        mut stream: impl StreamExt<Item = Result<Message, E>> + Unpin,
        mut answers: Answers,
        mut extensions: mpsc::UnboundedReceiver<Extension>,
    ) {
        let mut overview = self.shared.overview.subscribe();
        let mut offered = HashSet::new();
        let mut deadline = Instant::now() + lan_times::SILENCE;
        loop {
            // Was dazukommt oder endet, egal warum, erfährt der temporäre Server hier.
            let wanted = overview.borrow_and_update().shares.for_temp_server(now());
            offered.retain(|link: &Link| {
                let is_wanted = wanted.iter().any(|(wanted, _)| wanted == link);
                if !is_wanted {
                    answers.send(&DeviceMessage::End { link: *link });
                }
                is_wanted
            });
            for (link, offer) in wanted {
                if offered.insert(link) {
                    answers.send(&offer);
                }
            }
            tokio::select! {
                next = timeout_at(deadline, stream.next()) => {
                    match next {
                        Ok(Some(Ok(Message::Text(text)))) => {
                            let Ok(message) = ServerMessage::from_json(&text) else {
                                return;
                            };
                            answers.handle(&message);
                        }
                        Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                        _ => return,
                    }
                    deadline = Instant::now() + lan_times::SILENCE;
                }
                Ok(()) = overview.changed() => {}
                Some(Extension { link, duration }) = extensions.recv() => {
                    let duration_ms = millis(duration);
                    answers.send(&DeviceMessage::Extend { link, duration_ms });
                }
            }
        }
    }

    /// Dieser Rechner ist der temporäre Server, bis der Aufrufer aufhört zu warten.
    /// Den eigenen Tempshares stimmt er selbst zu, wenn die Person es darf.
    pub async fn host(&self, may_share: bool) -> Infallible {
        let (_present, mut extensions) = Present::enter(&self.shared, TempServerAccess::Here);
        let mut overview = self.shared.overview.subscribe();
        loop {
            if overview.borrow_and_update().shares.wait_for_temp_server() {
                self.shared
                    .update(|overview| overview.shares.approve_here(now(), may_share));
            }
            tokio::select! {
                Ok(()) = overview.changed() => {}
                Some(Extension { link, duration }) = extensions.recv(), if may_share => {
                    self.shared
                        .update(|overview| overview.shares.extend_here(link, now(), duration));
                }
                else => pending().await,
            }
        }
    }

    /// Über welches Gerät sich Dateien online anbieten lassen, und was die Person dort
    /// dazu gesagt hat. `None`, sobald es keins mehr gibt.
    pub fn set_online(&self, online: Option<OnlineWay>) {
        let through = online.as_ref().map(|online| online.name.clone());
        self.shared.overview.send_if_modified(|overview| {
            // Ohne das andere Gerät bleibt stehen, was die Person dort gesagt hat.
            let answers = online.as_ref().map(|online| &online.answers);
            let has_news = answers.is_some_and(|all| overview.shares.answer_wishes(all));
            let is_new = has_news || overview.online_through != through;
            overview.online_through = through;
            overview.version += u64::from(is_new);
            is_new
        });
        self.shared.online.send_replace(online);
    }

    /// Wartet, bis sich ändert, was die Person online anbieten möchte.
    pub async fn wishes_changed(&self, known: &[Wish]) -> Vec<Wish> {
        let mut overview = self.shared.overview.subscribe();
        let wishes = |overview: &ShareOverview| {
            let is_direct = overview.is_connected && !overview.is_detour;
            overview.shares.wishes(is_direct)
        };
        loop {
            let new = wishes(&overview.borrow_and_update());
            if new != known {
                return new;
            }
            // Der Sender lebt so lange wie `self`.
            if overview.changed().await.is_err() {
                pending::<()>().await;
            }
        }
    }

    /// Der temporäre Server lässt dieses Gerät nicht mehr herein.
    pub fn refused(&self) {
        self.shared
            .update(|overview| overview.shares.refused_by_temp_server());
    }

    /// Beendet alle eigenen Tempshares, wenn dieser Rechner der temporäre Server ist.
    pub fn end_all(&self) {
        let is_here = self.shared.overview.borrow().temp_server == Some(TempServerAccess::Here);
        if is_here {
            self.shared.update(|overview| overview.shares.end_all());
            // Vielleicht ist der Hauptserver gerade zurück.
            let _ = self.nudges.send(Nudge::Ended);
        }
    }
}

/// Solange es diesen Wert gibt, zeigt die App den Weg über den temporären Server.
struct Present<'a>(&'a Shared);

impl<'a> Present<'a> {
    fn enter(
        shared: &'a Shared,
        access: TempServerAccess,
    ) -> (Self, mpsc::UnboundedReceiver<Extension>) {
        let (sender, extensions) = mpsc::unbounded_channel();
        *shared.temp_server() = Some(sender);
        shared.update(|overview| overview.temp_server = Some(access));
        (Self(shared), extensions)
    }
}

impl Drop for Present<'_> {
    fn drop(&mut self) {
        *self.0.temp_server() = None;
        self.0.update(|overview| {
            overview.temp_server = None;
            overview.shares.temp_server_disconnected();
        });
    }
}
