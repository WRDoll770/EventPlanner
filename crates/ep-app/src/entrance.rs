//! Der offene Anschluss für Tempshares: für Browser ohne und für andere Apps mit
//! Verschlüsselung.
//!
//! Beides läuft über denselben Anschluss, damit eine Ausnahme in der Firewall für
//! beides gilt. Eine verschlüsselte Verbindung beginnt mit einem festen Byte, mit dem
//! keine Anfrage eines Browsers beginnen kann.

use std::{io, net::SocketAddr, time::Duration};

use axum::{
    extract::connect_info::Connected,
    serve::{IncomingStream, Listener},
};
use ep_discovery::accept_recipient;
use ep_sync::temp_share::Link;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{sleep, timeout},
};

/// So beginnt jede verschlüsselte Verbindung (RFC 8446, „handshake“).
const TLS_HANDSHAKE: u8 = 22;
/// So lange darf der Aufbau einer Verbindung dauern.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// So viele Verbindungen dürfen gleichzeitig im Aufbau sein. Weitere warten.
const MOST_IN_SETUP: usize = 256;

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Woher eine Anfrage kommt.
#[derive(Clone, Copy, Debug)]
pub struct Visitor(pub SocketAddr);

pub struct Entrance<L> {
    listener: TcpListener,
    /// Alle Links, zu denen es hier gerade etwas gibt.
    links: L,
    in_setup: JoinSet<io::Result<(Box<dyn Stream>, SocketAddr)>>,
}

impl<L: Fn() -> Vec<Link> + Send + 'static> Entrance<L> {
    pub fn new(listener: TcpListener, links: L) -> Self {
        Self {
            listener,
            links,
            in_setup: JoinSet::new(),
        }
    }
}

impl<L: Fn() -> Vec<Link> + Send + 'static> Listener for Entrance<L> {
    type Io = Box<dyn Stream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let has_room = self.in_setup.len() < MOST_IN_SETUP;
            tokio::select! {
                Some(done) = self.in_setup.join_next() => {
                    // Ein Fehler betrifft nur diese eine Verbindung.
                    if let Ok(Ok(ready)) = done {
                        return ready;
                    }
                }
                accepted = self.listener.accept(), if has_room => match accepted {
                    Ok((stream, from)) => {
                        let links = (self.links)();
                        self.in_setup.spawn(async move { Ok((open(stream, links).await?, from)) });
                    }
                    // Etwa zu viele offene Dateien. Kurz warten statt im Kreis zu laufen.
                    Err(_) => sleep(Duration::from_millis(100)).await,
                },
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

async fn open(stream: TcpStream, links: Vec<Link>) -> io::Result<Box<dyn Stream>> {
    let mut first = [0];
    // Browser verbinden sich manchmal auf Vorrat und fragen erst später etwas.
    let peeked = timeout(SETUP_TIMEOUT, stream.peek(&mut first)).await;
    if !matches!(peeked, Ok(Ok(1))) || first != [TLS_HANDSHAKE] {
        return Ok(Box::new(stream));
    }
    stream.set_nodelay(true)?;
    let accepting = timeout(SETUP_TIMEOUT, accept_recipient(stream, links));
    Ok(Box::new(accepting.await??))
}

impl<L: Fn() -> Vec<Link> + Send + 'static> Connected<IncomingStream<'_, Entrance<L>>> for Visitor {
    fn connect_info(stream: IncomingStream<'_, Entrance<L>>) -> Self {
        Self(*stream.remote_addr())
    }
}
