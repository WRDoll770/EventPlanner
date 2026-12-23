//! Alles außer dem Abgleich über den festgelegten PC leiten, wenn dieses Gerät selbst
//! kein Internet hat.
//!
//! `reqwest` nimmt keine eigenen Leitungen an, nur einen Proxy. Darum gibt es hier einen
//! auf diesem Rechner, der jede Verbindung auf den Umweg legt. Verschlüsselt wird vorher.

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ep_sync::client::{Detour, Link, Opening, Status, Way, splice};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

/// So lange darf die Anfrage an den Proxy brauchen. Sie kommt vom selben Rechner.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const LONGEST_REQUEST: usize = 4096;

/// Der Weg, den alles außer dem Abgleich gerade nimmt: über den festgelegten PC, wenn
/// das geht, sonst direkt.
#[derive(Clone)]
pub struct CurrentWay {
    direct: Arc<dyn Way>,
    detour: Arc<Mutex<Option<Detour>>>,
    small_files: Arc<Mutex<Option<SmallFiles>>>,
}

#[derive(Clone)]
struct SmallFiles {
    detour: Detour,
    /// Sagt, ob das Gerät den Umweg gerade braucht.
    main_server: watch::Receiver<Status>,
}

/// Der Umweg, den alles nimmt, was über denselben Proxy geht.
#[derive(Clone, Copy, Debug)]
pub enum Through {
    /// Der festgelegte PC mit eigenem Internet.
    Pc,
    /// Das Gerät einer anderen Person. Dort gehen nur kleine Dateien darüber.
    Bridge,
}

impl CurrentWay {
    pub fn new(direct: Arc<dyn Way>) -> Self {
        Self {
            direct,
            detour: Arc::default(),
            small_files: Arc::default(),
        }
    }

    /// Folgt ab jetzt diesem Umweg statt dem bisherigen.
    pub fn follow(&self, detour: Detour) {
        *self.lock() = Some(detour);
    }

    /// Ebenso für kleine Dateien. `main_server` sagt, ob das Gerät den Umweg braucht.
    pub fn follow_for_files(&self, detour: Detour, main_server: watch::Receiver<Status>) {
        let known = self.small_files.lock();
        *known.unwrap_or_else(PoisonError::into_inner) = Some(SmallFiles {
            detour,
            main_server,
        });
    }

    fn lock(&self) -> MutexGuard<'_, Option<Detour>> {
        self.detour.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None`, solange es keinen Umweg gibt oder über ihn nur der Abgleich darf.
    pub fn detour(&self) -> Option<Arc<dyn Way>> {
        let detour = self.lock().as_ref()?.borrow().clone();
        detour.filter(|way| way.carries_everything())
    }

    /// Der Umweg nur für kleine Dateien. `None`, solange es ihn nicht gibt oder dieses
    /// Gerät ihn nicht braucht.
    pub fn for_small_files(&self) -> Option<Arc<dyn Way>> {
        let known = self.small_files.lock();
        let known = known.unwrap_or_else(PoisonError::into_inner).clone();
        let SmallFiles {
            detour,
            main_server,
        } = known?;
        let is_needed = {
            let status = main_server.borrow();
            matches!(status.link, Link::Online) && status.is_sync_only
        };
        is_needed.then(|| detour.borrow().clone()).flatten()
    }

    pub fn through(&self, through: Through) -> Option<Arc<dyn Way>> {
        match through {
            Through::Pc => self.detour(),
            Through::Bridge => self.for_small_files(),
        }
    }
}

impl Way for CurrentWay {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(async move {
            match self.detour() {
                Some(way) if server.starts_with("https://") => way.open(server).await,
                _ => self.direct.open(server).await,
            }
        })
    }
}

/// Nimmt nur Verbindungen an, die das Geheimnis kennen. Sonst käme jedes Programm auf
/// diesem Rechner über den PC.
pub struct Proxy {
    address: SocketAddr,
    secret: String,
    task: JoinHandle<()>,
}

impl Proxy {
    pub async fn start(way: CurrentWay, through: Through) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let secret = format!("EventPlanner {:032x}", u128::from_ne_bytes(bytes));
        Ok(Self {
            address: listener.local_addr()?,
            secret: secret.clone(),
            task: tokio::spawn(run(listener, way, through, secret)),
        })
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// Gehört in `Proxy-Authorization`.
    pub fn secret(&self) -> &str {
        &self.secret
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(listener: TcpListener, way: CurrentWay, through: Through, secret: String) {
    // Endet diese Funktion, enden damit auch alle Verbindungen.
    let mut running = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let (way, secret) = (way.clone(), secret.clone());
                    running.spawn(async move {
                        // Ein Fehler betrifft nur diese Verbindung, `reqwest` meldet ihn.
                        let _ = serve(stream, &way, through, &secret).await;
                    });
                }
                // Etwa zu viele offene Dateien. Kurz warten statt im Kreis zu laufen.
                Err(_) => sleep(Duration::from_millis(100)).await,
            },
            Some(_) = running.join_next() => {}
        }
    }
}

async fn serve(
    mut stream: TcpStream,
    way: &CurrentWay,
    through: Through,
    secret: &str,
) -> io::Result<()> {
    let request = timeout(REQUEST_TIMEOUT, read_request(&mut stream)).await??;
    let Some(target) = target(&request, secret) else {
        return stream.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
    };
    // Ein Umweg, der gerade endet, soll nicht unbemerkt zu einem direkten Weg werden.
    let line = match way.through(through) {
        Some(way) => way.open(&format!("https://{target}")).await,
        None => Err(io::ErrorKind::HostUnreachable.into()),
    };
    match line {
        Ok(line) => {
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
            splice(stream, line).await;
            Ok(())
        }
        Err(_) => stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await,
    }
}

/// Liest bis zur Leerzeile. Danach schickt die andere Seite erst nach der Antwort etwas.
pub async fn read_request(stream: &mut TcpStream) -> io::Result<String> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut part = [0; 512];
        let count = stream.read(&mut part).await?;
        request.extend_from_slice(&part[..count]);
        if count == 0 || request.len() > LONGEST_REQUEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    String::from_utf8(request).map_err(io::Error::other)
}

/// Wohin die Anfrage möchte, zum Beispiel `planer.example.com:443`.
fn target<'a>(request: &'a str, secret: &str) -> Option<&'a str> {
    let mut lines = request.split("\r\n");
    let mut words = lines.next()?.split(' ');
    let (method, target) = (words.next()?, words.next()?);
    let is_allowed = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("proxy-authorization") && value.trim() == secret
        })
    });
    (method == "CONNECT" && is_allowed).then_some(target)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use ep_sync::client::Direct;

    #[test]
    fn only_this_app_gets_through() {
        let request = |method: &str, secret: &str| {
            format!(
                "{method} planer.example.com:443 HTTP/1.1\r\nHost: planer.example.com:443\r\n\
                 Proxy-Authorization: {secret}\r\n\r\n"
            )
        };
        let good = request("CONNECT", "EventPlanner 12");
        assert_eq!(
            target(&good, "EventPlanner 12"),
            Some("planer.example.com:443")
        );
        assert_eq!(target(&good, "EventPlanner 13"), None);
        assert_eq!(
            target(&request("GET", "EventPlanner 12"), "EventPlanner 12"),
            None
        );
        let without = "CONNECT planer.example.com:443 HTTP/1.1\r\n\r\n";
        assert_eq!(target(without, "EventPlanner 12"), None);
        assert_eq!(target("", "EventPlanner 12"), None);
    }

    struct OnlySync;

    impl Way for OnlySync {
        fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
            Direct.open(server)
        }

        fn carries_everything(&self) -> bool {
            false
        }
    }

    #[test]
    fn small_files_take_the_detour_only_when_the_sync_needs_it() {
        let status = |link, is_sync_only| Status {
            link,
            address: "https://planer.example.com".to_owned(),
            servers: Vec::new(),
            is_provisional: false,
            is_detour: is_sync_only,
            is_sync_only,
            on_second: BTreeSet::new(),
            clock: None,
            revision: 0,
        };
        let current = CurrentWay::new(Arc::new(Direct));
        assert!(current.for_small_files().is_none());
        let (main_server, status_now) = watch::channel(status(Link::Online, true));
        let (sender, detour) = watch::channel::<Option<Arc<dyn Way>>>(None);
        current.follow_for_files(detour, status_now);
        assert!(current.for_small_files().is_none());
        sender.send_replace(Some(Arc::new(OnlySync)));
        assert!(current.for_small_files().is_some());
        // Für alles andere gibt es den Weg nicht.
        assert!(current.detour().is_none());
        // Das Gerät erreicht den Hauptserver selbst, oder niemand tut es.
        for (link, is_sync_only) in [(Link::Online, false), (Link::Connecting, true)] {
            main_server.send_replace(status(link, is_sync_only));
            assert!(current.for_small_files().is_none());
        }
    }

    #[test]
    fn device_that_allows_only_the_sync_gets_nothing_else() {
        let current = CurrentWay::new(Arc::new(Direct));
        assert!(current.detour().is_none());
        let (sender, detour) = watch::channel::<Option<Arc<dyn Way>>>(None);
        current.follow(detour);
        assert!(current.detour().is_none());
        sender.send_replace(Some(Arc::new(OnlySync)));
        assert!(current.detour().is_none());
        sender.send_replace(Some(Arc::new(Direct)));
        assert!(current.detour().is_some());
    }
}
