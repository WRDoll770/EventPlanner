//! Auf welchem Weg das Gerät zum Hauptserver kommt: direkt oder über ein anderes
//! Gerät im lokalen Netz.
//!
//! Der Weg liefert nur eine Leitung für Bytes. Verschlüsselt und geprüft wird immer
//! zwischen diesem Gerät und dem Hauptserver. Wer dazwischen liegt, kann deshalb
//! nichts lesen, und bei jeder Veränderung bricht die Verbindung ab.

use std::{collections::BTreeMap, io, net::SocketAddr, pin::Pin, sync::Arc, time::Duration};

use ep_core::Id;

use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, copy, split},
    net::{TcpSocket, TcpStream, lookup_host},
    sync::watch,
    time::timeout,
};

use super::address::Address;

/// Eine Leitung, auf der Bytes in beide Richtungen laufen.
pub trait Line: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Line for T {}

pub type Opening<'a> = Pin<Box<dyn Future<Output = io::Result<Box<dyn Line>>> + Send + 'a>>;

/// Öffnet Leitungen zu einem Hauptserver.
pub trait Way: Send + Sync {
    /// `server` ist zum Beispiel `https://planer.example.com`.
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a>;

    /// Ebenso, für große Mengen, die warten können. Von ihnen soll nie viel auf das
    /// Netz warten, denn alles andere müsste sich dahinter anstellen.
    fn open_for_files<'a>(&'a self, server: &'a str) -> Opening<'a> {
        self.open(server)
    }

    /// Darf außer dem Abgleich auch alles andere darüber, zum Beispiel Dateien?
    fn carries_everything(&self) -> bool {
        true
    }
}

/// Ohne Umweg, so wie jede andere Verbindung dieses Rechners.
#[derive(Clone, Copy, Debug)]
pub struct Direct;

impl Way for Direct {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(async move {
            let address = Address::parse(server).map_err(io::Error::other)?;
            let stream = TcpStream::connect(address.host_and_port()).await?;
            stream.set_nodelay(true)?;
            Ok(Box::new(stream) as Box<dyn Line>)
        })
    }

    fn open_for_files<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(async move {
            let address = Address::parse(server).map_err(io::Error::other)?;
            let mut last_error = io::ErrorKind::HostUnreachable.into();
            for address in lookup_host(address.host_and_port()).await? {
                match connect_for_files(address).await {
                    Ok(stream) => return Ok(Box::new(stream) as Box<dyn Line>),
                    Err(error) => last_error = error,
                }
            }
            Err(last_error)
        })
    }
}

/// So viel wartet bei [`Way::open_for_files`] höchstens im System auf das Netz. Bei 2
/// Mbit/s ist das nach einer Sekunde weg.
const WAITING_FILES: u32 = 256 * 1024;

async fn connect_for_files(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_send_buffer_size(WAITING_FILES)?;
    // Ebenso beim Herunterladen: Mehr schickt der Server nicht voraus.
    socket.set_recv_buffer_size(WAITING_FILES)?;
    let stream = socket.connect(address).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// Der Umweg über ein anderes Gerät. `None`, solange es keinen gibt.
pub type Detour = watch::Receiver<Option<Arc<dyn Way>>>;

/// Der Umweg für Tempshares. Er kostet das andere Gerät Datenvolumen, darum entscheidet
/// dort die Person über jeden einzelnen.
#[derive(Clone)]
pub struct OnlineWay {
    /// Wem das andere Gerät gehört.
    pub name: String,
    pub way: Arc<dyn Way>,
    /// Zu den Kennungen aus [`Wish::id`](crate::lan::Wish::id). Was fehlt, ist noch nicht
    /// entschieden.
    pub answers: BTreeMap<Id, bool>,
}

/// Die Wege, die einem Gerät offenstehen.
#[derive(Clone)]
pub struct Ways {
    /// Hat immer Vorrang.
    pub direct: Arc<dyn Way>,
    pub detour: Detour,
}

impl Default for Ways {
    fn default() -> Self {
        Self {
            direct: Arc::new(Direct),
            detour: watch::channel(None).1,
        }
    }
}

/// So lange darf es dauern, der anderen Seite das Ende zu melden.
const CLOSING_TIMEOUT: Duration = Duration::from_secs(5);

/// Reicht alles unverändert weiter, bis eine der beiden Leitungen endet.
pub async fn splice(one: impl Line, other: impl Line) {
    let (mut from_one, mut to_one) = split(one);
    let (mut from_other, mut to_other) = split(other);
    // Endet eine Richtung, ist die ganze Verbindung vorbei. Auf die andere zu warten,
    // hielte sie nach einem Ausfall für immer offen.
    let _ = tokio::select! {
        ended = copy(&mut from_one, &mut to_other) => ended,
        ended = copy(&mut from_other, &mut to_one) => ended,
    };
    let _ = timeout(CLOSING_TIMEOUT, async {
        let _ = to_one.shutdown().await;
        let _ = to_other.shutdown().await;
    })
    .await;
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, duplex};

    use super::*;

    #[tokio::test]
    async fn spliced_lines_pass_everything_on_and_end_together() {
        let (mut left, one) = duplex(8);
        let (mut right, other) = duplex(8);
        let running = tokio::spawn(splice(one, other));
        let sent = [7; 100];
        let mut received = [0; 100];
        let (written, read) = tokio::join!(left.write_all(&sent), right.read_exact(&mut received));
        written.unwrap();
        read.unwrap();
        assert_eq!(received, sent);
        right.write_all(b"zur").await.unwrap();
        let mut answer = [0; 3];
        left.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"zur");

        drop(left);
        assert_eq!(right.read(&mut received).await.unwrap(), 0);
        running.await.unwrap();
    }
}
