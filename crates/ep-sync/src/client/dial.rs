//! Verbindet auch dann schnell, wenn ein Teil der Adressen eines Servers nie antwortet.
//!
//! Oft ist das IPv6: Der Name hat eine Adresse, aber das Netz in Hotel oder Halle leitet
//! nichts dorthin weiter. Eine Adresse nach der anderen zu versuchen, dauert dann länger,
//! als der Abgleich wartet. Deshalb laufen die Versuche kurz versetzt nebeneinander
//! („Happy Eyeballs“, RFC 8305).

use std::{io, net::SocketAddr, time::Duration};

use futures_util::{StreamExt, stream::FuturesUnordered};
use tokio::{
    net::{TcpSocket, TcpStream, lookup_host},
    time::sleep,
};

/// So lange hat eine Adresse Zeit, bevor die nächste dazukommt.
const HEAD_START: Duration = Duration::from_millis(250);

/// `host_and_port` ist zum Beispiel `planer.example.com:443`.
pub(super) async fn dial(host_and_port: String) -> io::Result<TcpStream> {
    let addresses = lookup_host(host_and_port).await?.collect();
    first_connected(alternating(addresses), TcpStream::connect).await
}

/// Ebenso, aber höchstens `waiting` Bytes warten in jeder Richtung im System.
pub(super) async fn dial_with_buffer(host_and_port: String, waiting: u32) -> io::Result<TcpStream> {
    let addresses = lookup_host(host_and_port).await?.collect();
    let connect = |address: SocketAddr| async move {
        let socket = if address.is_ipv4() {
            TcpSocket::new_v4()?
        } else {
            TcpSocket::new_v6()?
        };
        socket.set_send_buffer_size(waiting)?;
        // Ebenso beim Herunterladen: Mehr schickt der Server nicht voraus.
        socket.set_recv_buffer_size(waiting)?;
        socket.connect(address).await
    };
    first_connected(alternating(addresses), connect).await
}

/// Wechselt zwischen IPv6 und IPv4 ab, damit eine tote Sorte die andere nur einmal
/// aufhält. Womit es losgeht, entscheidet wie bisher das Betriebssystem.
fn alternating(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first) = addresses.first() else {
        return addresses;
    };
    let starts_with_ipv6 = first.is_ipv6();
    let (preferred, other): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| address.is_ipv6() == starts_with_ipv6);
    let (mut preferred, mut other) = (preferred.into_iter(), other.into_iter());
    let mut sorted = Vec::new();
    loop {
        let pair = [preferred.next(), other.next()];
        if pair == [None, None] {
            return sorted;
        }
        sorted.extend(pair.into_iter().flatten());
    }
}

/// Nimmt, was zuerst verbindet. Die übrigen Versuche enden damit.
async fn first_connected<T, F>(
    addresses: Vec<SocketAddr>,
    connect: impl Fn(SocketAddr) -> F,
) -> io::Result<T>
where
    F: Future<Output = io::Result<T>>,
{
    let mut waiting = addresses.into_iter();
    let mut running = FuturesUnordered::new();
    let mut error = io::Error::new(io::ErrorKind::NotFound, "Der Name hat keine Adresse");
    loop {
        // Auch gleich nach einer Absage, ohne den Rest des Vorsprungs abzuwarten.
        if let Some(address) = waiting.next() {
            running.push(connect(address));
        }
        tokio::select! {
            finished = running.next() => match finished {
                Some(Ok(connected)) => return Ok(connected),
                Some(Err(failed)) => error = failed,
                None => return Err(error),
            },
            () = sleep(HEAD_START), if waiting.len() > 0 => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, future::pending};

    use tokio::{
        net::TcpListener,
        time::{Instant, timeout},
    };

    use super::*;

    const IPV6: &str = "[2001:db8::1]:443";
    const IPV4: &str = "192.0.2.1:443";

    fn addresses(texts: &[&str]) -> Vec<SocketAddr> {
        texts.iter().map(|text| text.parse().unwrap()).collect()
    }

    /// Verbindet nur mit `good`. `refusing` lehnt sofort ab, alle anderen antworten nie.
    async fn connect(address: SocketAddr, good: &str, refusing: &[&str]) -> io::Result<SocketAddr> {
        if address == good.parse().unwrap() {
            Ok(address)
        } else if addresses(refusing).contains(&address) {
            Err(io::ErrorKind::ConnectionRefused.into())
        } else {
            pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_that_never_answers_hardly_delays() {
        for (dead, good) in [(IPV6, IPV4), (IPV4, IPV6)] {
            for order in [[dead, good], [good, dead]] {
                let started = Instant::now();
                let connected =
                    first_connected(addresses(&order), |address| connect(address, good, &[]))
                        .await
                        .unwrap();
                assert_eq!(connected, good.parse().unwrap());
                assert!(started.elapsed() < Duration::from_millis(300), "{order:?}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_makes_room_for_the_next_address_at_once() {
        let started = Instant::now();
        first_connected(addresses(&[IPV6, IPV4]), |address| {
            connect(address, IPV4, &[IPV6])
        })
        .await
        .unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_address_still_wins_when_the_others_refuse() {
        let connected = first_connected(addresses(&[IPV6, IPV4]), |address| async move {
            if address.is_ipv4() {
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
            sleep(Duration::from_secs(2)).await;
            Ok(address)
        })
        .await
        .unwrap();
        assert!(connected.is_ipv6());
    }

    #[tokio::test(start_paused = true)]
    async fn only_dead_addresses_end_with_an_error() {
        let tried = RefCell::new(Vec::new());
        let error = first_connected::<(), _>(addresses(&[IPV6, IPV4]), |address| {
            tried.borrow_mut().push(address);
            async {
                sleep(Duration::from_secs(20)).await;
                Err(io::ErrorKind::TimedOut.into())
            }
        })
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(tried.into_inner(), addresses(&[IPV6, IPV4]));

        let nothing = first_connected(Vec::new(), |address| connect(address, IPV4, &[])).await;
        assert_eq!(nothing.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn both_kinds_take_turns() {
        let sorted = |texts: &[&str]| alternating(addresses(texts));
        assert_eq!(
            sorted(&["[::1]:1", "[::2]:1", "[::3]:1", "10.0.0.1:1", "10.0.0.2:1"]),
            addresses(&["[::1]:1", "10.0.0.1:1", "[::2]:1", "10.0.0.2:1", "[::3]:1"])
        );
        assert_eq!(
            sorted(&["10.0.0.1:1", "10.0.0.2:1", "[::1]:1"]),
            addresses(&["10.0.0.1:1", "[::1]:1", "10.0.0.2:1"])
        );
        assert_eq!(sorted(&["10.0.0.1:1"]), addresses(&["10.0.0.1:1"]));
        assert_eq!(sorted(&[]), []);
    }

    #[tokio::test]
    async fn a_name_with_a_dead_kind_connects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connected = timeout(Duration::from_secs(8), dial(format!("localhost:{port}")));
        connected.await.unwrap().unwrap();
        let connecting = dial_with_buffer(format!("localhost:{port}"), 256 * 1024);
        let connected = timeout(Duration::from_secs(8), connecting);
        connected.await.unwrap().unwrap();
    }
}
