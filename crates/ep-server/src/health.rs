use std::{
    error::Error,
    fmt, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

/// Länger als die Wartezeit des Servers auf seine Datenbank, damit er noch
/// selbst antworten kann.
const TIMEOUT: Duration = Duration::from_secs(4);

/// Fragt einen laufenden Server auf diesem Rechner, ob er bereit ist.
///
/// Das Containerbild enthält weder Shell noch `curl`. Deshalb prüft sich der
/// Server mit seinem eigenen Programm.
pub async fn query_health(listen: SocketAddr) -> Result<(), HealthError> {
    let response = timeout(TIMEOUT, request(reachable(listen)))
        .await
        .map_err(|_| HealthError::NoConnection(io::ErrorKind::TimedOut.into()))?
        .map_err(HealthError::NoConnection)?;
    if response.starts_with(b"HTTP/1.1 200 ") {
        Ok(())
    } else {
        Err(HealthError::NotReady)
    }
}

async fn request(address: SocketAddr) -> io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut response = Vec::new();
    // Für die Statuszeile reicht der Anfang.
    stream.take(1024).read_to_end(&mut response).await?;
    Ok(response)
}

/// `0.0.0.0` und `::` heißen „alle Adressen“ und sind selbst kein Ziel.
fn reachable(listen: SocketAddr) -> SocketAddr {
    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    SocketAddr::new(ip, listen.port())
}

/// Der Server ist nicht bereit.
#[derive(Debug)]
pub enum HealthError {
    NoConnection(io::Error),
    NotReady,
}

impl fmt::Display for HealthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoConnection(_) => write!(f, "Der Server antwortet nicht"),
            Self::NotReady => write!(f, "Der Server läuft, ist aber nicht bereit"),
        }
    }
}

impl Error for HealthError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NoConnection(error) => Some(error),
            Self::NotReady => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_addresses_are_queried_on_this_machine() {
        for (listen, expected) in [
            ("0.0.0.0:8080", "127.0.0.1:8080"),
            ("[::]:8080", "[::1]:8080"),
            ("192.0.2.1:80", "192.0.2.1:80"),
        ] {
            assert_eq!(
                reachable(listen.parse().unwrap()),
                expected.parse().unwrap()
            );
        }
    }
}
