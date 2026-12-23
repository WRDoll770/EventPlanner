//! Browser im selben Netz über diesen PC zum Hauptserver bringen.
//!
//! Eine Website kann ihren Weg ins Netz nicht wählen, das Gerät schon: Im WLAN steht
//! dort die Adresse einer Proxy-Datei auf diesem PC. Siehe `docs/TEMPORAERER-SERVER.md`,
//! Abschnitt „Browser ohne Internet“.

use std::{
    collections::HashMap,
    convert::Infallible,
    fs, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use axum::http::Uri;
use ep_sync::{
    client::{Status, Way, splice},
    is_same_address,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{Semaphore, watch},
    task::{JoinSet, spawn_blocking},
    time::{sleep, timeout},
};

use super::{Runner, gateway::Present};
use crate::{
    AppError,
    bridge::{OPEN_TIMEOUT, allowed_server},
    detour::read_request,
    saved::write_private,
};

/// Fest, denn die Adresse steht dauerhaft in den Einstellungen anderer Geräte. Ist er
/// belegt, nimmt die App irgendeinen freien.
const PORT: u16 = 8482;
const FILE: &str = "/proxy.pac";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const CHECK_ADDRESSES: Duration = Duration::from_secs(10);
/// So oft fragt der PC den Hauptserver, wo der Anmeldedienst steht.
const CHECK_LOGIN_SERVICE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(5);
/// Eigene Grenzen, damit Browser den Apps keine Leitungen wegnehmen.
const MAX_LINES: usize = 128;
const MAX_LINES_EACH: usize = 32;

/// Ohne Entscheidung der Person ist der Weg aus, denn Browser haben keinen Ausweis.
pub fn load(file: &Path) -> bool {
    let text = fs::read_to_string(file).ok();
    text.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(false)
}

/// Merkt sich die Entscheidung der Person.
pub struct Choice {
    /// Nur einer schreibt, sonst stünde in der Datei vielleicht etwas anderes, als
    /// gerade gilt.
    file: Mutex<PathBuf>,
}

impl Choice {
    pub fn new(file: PathBuf) -> Self {
        Self {
            file: Mutex::new(file),
        }
    }

    /// Ruft `apply` auf, sobald die Entscheidung gespeichert ist.
    pub fn save(&self, is_allowed: bool, apply: impl FnOnce()) -> Result<(), AppError> {
        let file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        write_private(&file, &is_allowed.to_string())?;
        apply();
        Ok(())
    }
}

impl Runner {
    /// Bringt Browser zum Hauptserver, solange die Person es erlaubt.
    pub(super) async fn carry_browsers(&self, devices: &Arc<watch::Sender<u32>>) -> Infallible {
        loop {
            self.until_browsers(true).await;
            let _shown = Shown(self);
            tokio::select! {
                () = self.until_browsers(false) => {}
                never = self.listen_for_browsers(devices) => match never {},
            }
        }
    }

    async fn until_browsers(&self, are_allowed: bool) {
        let mut helping = self.helping.subscribe();
        let changed = helping.wait_for(|now| now.are_browsers_allowed == are_allowed);
        let is_gone = changed.await.is_err();
        if is_gone {
            std::future::pending().await
        }
    }

    async fn listen_for_browsers(&self, devices: &Arc<watch::Sender<u32>>) -> Infallible {
        // Zuerst fragen, sonst fehlte der Anmeldedienst in der ersten Proxy-Datei. Geräte
        // merken sie sich eine Weile.
        let login_service = watch::Sender::new(None);
        let _ = timeout(REQUEST_TIMEOUT, self.ask_login_service(&login_service)).await;
        let (listener, port) = loop {
            if let Ok(open) = bind().await {
                break open;
            }
            sleep(RETRY).await;
        };
        let door = Arc::new(Door {
            status: self.main_server.clone(),
            login_service: login_service.subscribe(),
            way: self.network.way(),
            present: Mutex::default(),
            devices: Arc::clone(devices),
        });
        let (never, (), ()) = tokio::join!(
            run(listener, door),
            self.show_addresses(port),
            self.follow_login_service(&login_service)
        );
        never
    }

    async fn follow_login_service(&self, known: &watch::Sender<Option<String>>) {
        loop {
            sleep(CHECK_LOGIN_SERVICE).await;
            self.ask_login_service(known).await;
        }
    }

    async fn ask_login_service(&self, known: &watch::Sender<Option<String>>) {
        let server = self.main_server.borrow().address.clone();
        // Ohne Antwort gilt die bisherige Adresse weiter.
        if let Ok(new) = self.http.login_service(&server).await {
            known.send_replace(new);
        }
    }

    async fn show_addresses(&self, port: u16) {
        loop {
            let network = Arc::clone(&self.network);
            let own = spawn_blocking(move || network.own_networks()).await;
            let own = own.unwrap_or_default().into_iter();
            let new = own.map(|own| format!("http://{}:{port}{FILE}", own.address));
            self.set_browser_addresses(new.collect());
            sleep(CHECK_ADDRESSES).await;
        }
    }

    fn set_browser_addresses(&self, new: Vec<String>) {
        self.helping.send_if_modified(|helping| {
            let is_new = helping.browser_addresses != new;
            helping.browser_addresses = new;
            is_new
        });
    }
}

/// Solange dieser Wert besteht, sieht die Person die Adressen.
struct Shown<'a>(&'a Runner);

impl Drop for Shown<'_> {
    fn drop(&mut self) {
        self.0.set_browser_addresses(Vec::new());
    }
}

async fn bind() -> io::Result<(TcpListener, u16)> {
    let any = |port| TcpListener::bind((Ipv4Addr::UNSPECIFIED, port));
    let listener = match any(PORT).await {
        Ok(listener) => listener,
        Err(_) => any(0).await?,
    };
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

struct Door {
    status: watch::Receiver<Status>,
    /// Zum Beispiel `https://login.example.com`.
    login_service: watch::Receiver<Option<String>>,
    way: Arc<dyn Way>,
    /// So viele Leitungen hat jedes Gerät offen.
    present: Mutex<HashMap<IpAddr, (usize, Present)>>,
    devices: Arc<watch::Sender<u32>>,
}

impl Door {
    /// Die eigene Adresse des Ziels, das ein Browser erreichen möchte. Nur Hauptserver
    /// und ihr Anmeldedienst sind erlaubt, und nur verschlüsselt.
    fn allowed(&self, asked: &str) -> Option<String> {
        allowed_server(&self.status.borrow(), asked)
            .or_else(|| allowed_login(self.login_service.borrow().as_deref(), asked))
    }
}

fn allowed_login(known: Option<&str>, asked: &str) -> Option<String> {
    known
        .filter(|known| known.starts_with("https://") && is_same_address(known, asked))
        .map(str::to_owned)
}

/// Eine Leitung eines Browsers. Alle Leitungen eines Geräts zählen am PC als eines.
struct Place {
    door: Arc<Door>,
    from: IpAddr,
}

impl Place {
    fn take(door: &Arc<Door>, from: IpAddr) -> Option<Self> {
        let mut present = door.present.lock().unwrap_or_else(PoisonError::into_inner);
        let (lines, _) = present
            .entry(from)
            .or_insert_with(|| (0, Present::new(&door.devices)));
        if *lines >= MAX_LINES_EACH {
            return None;
        }
        *lines += 1;
        Some(Self {
            door: Arc::clone(door),
            from,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let present = &self.door.present;
        let mut present = present.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((lines, _)) = present.get_mut(&self.from) {
            *lines -= 1;
            if *lines == 0 {
                present.remove(&self.from);
            }
        }
    }
}

async fn run(listener: TcpListener, door: Arc<Door>) -> Infallible {
    let lines = Arc::new(Semaphore::new(MAX_LINES));
    // Endet diese Funktion, enden damit auch alle Leitungen.
    let mut running = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, from)) => {
                    let (door, lines) = (Arc::clone(&door), Arc::clone(&lines));
                    running.spawn(async move {
                        // Zu viele auf einmal. Der Browser versucht es später wieder.
                        if let Ok(_line) = lines.try_acquire() {
                            // Ein Fehler betrifft nur diese Verbindung.
                            let _ = serve(stream, from.ip(), &door).await;
                        }
                    });
                }
                // Etwa zu viele offene Dateien. Kurz warten statt im Kreis zu laufen.
                Err(_) => sleep(Duration::from_millis(100)).await,
            },
            Some(_) = running.join_next() => {}
        }
    }
}

async fn serve(mut stream: TcpStream, from: IpAddr, door: &Arc<Door>) -> io::Result<()> {
    let request = timeout(REQUEST_TIMEOUT, read_request(&mut stream)).await??;
    let server = match asked(&request) {
        Some(Asked::File) => {
            let own = stream.local_addr()?;
            let login_service = door.login_service.borrow().clone();
            let file = proxy_file(&door.status.borrow(), login_service.as_ref(), own);
            return stream.write_all(file.as_bytes()).await;
        }
        Some(Asked::Server(target)) => door.allowed(&format!("https://{target}")),
        None => None,
    };
    let Some(server) = server else {
        return refuse(stream, "403 Forbidden").await;
    };
    let Some(_place) = Place::take(door, from) else {
        return refuse(stream, "503 Service Unavailable").await;
    };
    match timeout(OPEN_TIMEOUT, door.way.open(&server)).await {
        Ok(Ok(line)) => {
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
            splice(stream, line).await;
            Ok(())
        }
        _ => refuse(stream, "502 Bad Gateway").await,
    }
}

async fn refuse(mut stream: TcpStream, status: &str) -> io::Result<()> {
    let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(answer.as_bytes()).await
}

#[derive(Debug, PartialEq, Eq)]
enum Asked<'a> {
    File,
    /// Zum Beispiel `planer.example.com:443`.
    Server(&'a str),
}

fn asked(request: &str) -> Option<Asked<'_>> {
    let mut words = request.lines().next()?.split(' ');
    match (words.next()?, words.next()?) {
        ("GET", path) if path.split('?').next() == Some(FILE) => Some(Asked::File),
        ("CONNECT", target) => Some(Asked::Server(target)),
        _ => None,
    }
}

/// Schickt nur Hauptserver und Anmeldedienst über diesen PC. Ist der PC weg, geht es
/// direkt weiter.
fn proxy_file(status: &Status, login_service: Option<&String>, own: SocketAddr) -> String {
    let servers = status.servers.iter().chain([&status.address]);
    let known = servers.chain(login_service);
    let encrypted = known.filter(|known| known.starts_with("https://"));
    let hosts = encrypted.filter_map(|known| Some(known.parse::<Uri>().ok()?.host()?.to_owned()));
    let hosts: Vec<_> = hosts.map(|host| host.to_ascii_lowercase()).collect();
    // Eine Liste aus Texten ist in JSON und JavaScript gleich.
    let hosts = serde_json::to_string(&hosts).expect("nur Texte, das geht immer");
    let script = format!(
        "function FindProxyForURL(url, host) {{\n  \
           var servers = {hosts};\n  \
           var isPlain = url.substring(0, 5) === \"http:\" || url.substring(0, 3) === \"ws:\";\n  \
           if (!isPlain && servers.indexOf(host.toLowerCase()) >= 0) {{\n    \
             return \"PROXY {own}; DIRECT\";\n  \
           }}\n  \
           return \"DIRECT\";\n\
         }}\n"
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\n\
         Content-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{script}",
        script.len()
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn only_the_file_and_lines_to_a_server_count() {
        let request = |start: &str| format!("{start} HTTP/1.1\r\nHost: 192.0.2.7:8482\r\n\r\n");
        assert_eq!(asked(&request("GET /proxy.pac")), Some(Asked::File));
        assert_eq!(asked(&request("GET /proxy.pac?1")), Some(Asked::File));
        assert_eq!(
            asked(&request("CONNECT planer.example.com:443")),
            Some(Asked::Server("planer.example.com:443"))
        );
        for other in [
            "GET /",
            "GET http://planer.example.com/",
            "POST /proxy.pac",
            "",
        ] {
            assert_eq!(asked(&request(other)), None, "{other}");
        }
        assert_eq!(asked(""), None);
    }

    #[test]
    fn login_service_counts_only_encrypted_and_only_as_it_is_set_up() {
        let service = "https://login.example.com";
        for asked in [service, "https://Login.example.com:443"] {
            let allowed = allowed_login(Some(service), asked);
            assert_eq!(allowed.as_deref(), Some(service), "{asked}");
        }
        for other in [
            "https://login.example.com:8443",
            "https://example.com:443",
            "https://login.example.com.boese.example.com:443",
        ] {
            assert_eq!(allowed_login(Some(service), other), None, "{other}");
        }
        assert_eq!(allowed_login(None, service), None);
        // Der PC fragt immer nach `https`, auch wenn der Dienst nur `http` kann.
        for plain in ["http://login.example.com", "http://login.example.com:443"] {
            let asked = "https://login.example.com:443";
            assert_eq!(allowed_login(Some(plain), asked), None, "{plain}");
        }
    }

    #[test]
    fn way_stays_closed_until_someone_opens_it() {
        let folder = tempfile::TempDir::new().unwrap();
        let file = folder.path().join("browser.json");
        assert!(!load(&file));
        let choice = Choice::new(file.clone());
        choice.save(true, || {}).unwrap();
        assert!(load(&file));
        choice.save(false, || {}).unwrap();
        assert!(!load(&file));
        fs::write(&file, "kaputt").unwrap();
        assert!(!load(&file));
    }

    #[test]
    fn quick_decisions_do_not_get_in_each_others_way() {
        let folder = tempfile::TempDir::new().unwrap();
        let file = folder.path().join("browser.json");
        let choice = Choice::new(file.clone());
        let current = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for number in 0..8 {
                let (choice, current) = (&choice, &current);
                scope.spawn(move || {
                    for round in 0..10 {
                        let is_allowed = (number + round) % 2 == 0;
                        let apply = || current.store(is_allowed, Ordering::SeqCst);
                        choice.save(is_allowed, apply).unwrap();
                    }
                });
            }
        });
        assert_eq!(load(&file), current.into_inner());
    }
}
