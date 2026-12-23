use std::{
    fmt, io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll},
};

use ep_core::{DevicePass, Id, SessionToken};
use ep_sync::join::Purpose;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    time::{Instant, sleep_until},
};
use tokio_rustls::server::TlsStream;

use crate::desk::Seat;

/// Ein angenommenes Gerät am temporären Server.
#[derive(Debug)]
pub struct Guest {
    pub device: Id,
    /// Geprüft. Die Annahme allein gibt keine Rechte, die stehen hier.
    pub pass: DevicePass,
    /// Mit welcher Version der Beitritt lief, siehe [`ep_sync::join::VERSIONS`].
    pub version: u32,
    pub purpose: Purpose,
    /// Unter dieser Adresse hat das Gerät den PC erreicht.
    pub own_address: SocketAddr,
    pub stream: GuestStream,
}

type Ended = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Die Verbindung zu einem angenommenen Gerät.
///
/// Nimmt der lokale Admin die Annahme zurück oder läuft der Ausweis ab, schlägt
/// jedes Lesen und Schreiben fehl, auch ein schon wartendes. Der Aufrufer muss
/// daran nicht denken.
pub struct GuestStream {
    stream: TlsStream<TcpStream>,
    seat: Seat,
    /// Fehlt, wenn das Gerät ohne Annahme hier ist, siehe [`crate::Host::as_gateway`].
    token: Option<SessionToken>,
    expires: Instant,
    // Lesen und Schreiben warten oft in verschiedenen Aufgaben. Ein gemeinsames
    // Warten würde nur die letzte davon wecken.
    reading: Ended,
    writing: Ended,
}

impl GuestStream {
    pub(crate) fn new(
        stream: TlsStream<TcpStream>,
        seat: Seat,
        token: Option<SessionToken>,
        expires: Instant,
    ) -> Self {
        Self {
            stream,
            reading: ended(seat.clone(), token, expires),
            writing: ended(seat.clone(), token, expires),
            seat,
            token,
            expires,
        }
    }

    /// Damit erfährt auch jemand ohne die Verbindung selbst, wann das Gerät gehen
    /// muss.
    pub fn permit(&self) -> Permit {
        Permit(ended(self.seat.clone(), self.token, self.expires))
    }

    fn check(&mut self, cx: &mut Context<'_>, is_reading: bool) -> io::Result<()> {
        // Die direkte Prüfung entscheidet. Das Warten sorgt nur fürs Wecken.
        if !self.seat.allows(self.token.as_ref()) || Instant::now() >= self.expires {
            return Err(no_longer_allowed());
        }
        let ended = if is_reading {
            &mut self.reading
        } else {
            &mut self.writing
        };
        match ended.as_mut().poll(cx) {
            Poll::Ready(()) => {
                // Ein fertiges Warten darf niemand noch einmal befragen.
                self.expires = Instant::now();
                Err(no_longer_allowed())
            }
            Poll::Pending => Ok(()),
        }
    }
}

/// Die Annahme eines Geräts, solange sie gilt.
pub struct Permit(Ended);

impl Permit {
    /// Wartet, bis der lokale Admin die Annahme zurücknimmt oder der Ausweis abläuft.
    /// Eine abgerissene Verbindung ändert daran nichts.
    pub async fn ended(self) {
        self.0.await;
    }
}

fn ended(seat: Seat, token: Option<SessionToken>, expires: Instant) -> Ended {
    Box::pin(async move {
        tokio::select! {
            () = seat.revoked(token) => {}
            () = sleep_until(expires) => {}
        }
    })
}

fn no_longer_allowed() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "Das Gerät ist nicht mehr angenommen",
    )
}

impl fmt::Debug for GuestStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestStream")
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl AsyncRead for GuestStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(cx, true)?;
        Pin::new(&mut self.stream).poll_read(cx, buffer)
    }
}

impl AsyncWrite for GuestStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx, false)?;
        Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx, false)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    /// Geht auch nach dem Rauswerfen, damit die Gegenseite das Ende bemerkt.
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
