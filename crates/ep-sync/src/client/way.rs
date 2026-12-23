//! Auf welchem Weg das Gerät zum Hauptserver kommt: direkt oder über ein anderes
//! Gerät im lokalen Netz.
//!
//! Der Weg liefert nur eine Leitung für Bytes. Verschlüsselt und geprüft wird immer
//! zwischen diesem Gerät und dem Hauptserver. Wer dazwischen liegt, kann deshalb
//! nichts lesen, und bei jeder Veränderung bricht die Verbindung ab.

use std::{io, pin::Pin, sync::Arc, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, copy, split},
    net::TcpStream,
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
}

/// Der Umweg über ein anderes Gerät. `None`, solange es keinen gibt.
pub type Detour = watch::Receiver<Option<Arc<dyn Way>>>;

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
