//! Die Website für Browser im lokalen Netz, solange dieser PC der temporäre Server
//! ist.
//!
//! Browser haben keinen Ausweis, und ohne HTTPS kann jemand im Netz mitlesen. Darum
//! dürfen sie nur lesen, und nur nach einer Entscheidung am PC. Siehe
//! `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::BTreeMap,
    convert::Infallible,
    fs,
    future::pending,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::map_response,
    response::{IntoResponse, Response},
    routing::get,
    serve,
};
use ep_core::{
    BROWSER_REMEMBERED_FOR, Id, JoinError, JoinRegistry, JoinState, TempServerPc, WallTime,
    is_browser_forgotten,
};
use ep_json::{
    DeviceDecision, LAN_API, LAN_MARKER, LanAnswer, LanProjects, LanState, LanWebsite,
    LocalBrowser, LocalDeviceState,
};
use ep_store::Store;
use ep_web_policy::{Servers, content_security_policy};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::watch,
    task::spawn_blocking,
    time::{Instant, sleep, timeout},
};

use crate::{
    AppError, LocalNetwork, lan_projects::lan_projects, saved::write_private, viewer::Viewer,
    workspace::local_time,
};

/// Eine unvorhersehbare Zahl. Ohne Zufall vom System wäre nichts hier sicher.
fn random() -> u128 {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("Das System liefert Zufall");
    u128::from_be_bytes(bytes)
}

/// Fest, damit eine Adresse von gestern auch heute noch stimmt. Ist er belegt,
/// nimmt die App irgendeinen freien.
const PORT: u16 = 8480;
const COOKIE: &str = "temporary-server";
/// So lange wartet eine Anfrage auf Neues. Der Browser gibt nach 15 Sekunden auf.
const WAIT: Duration = Duration::from_secs(10);
/// Wer sich so lange nicht meldet, hat die Seite geschlossen.
const GONE_AFTER: Duration = Duration::from_secs(60);
/// Öfter muss der letzte Besuch eines gemerkten Browsers nicht in der Datei stehen.
const NOTE_VISIT_EVERY_MS: u64 = 60 * 60 * 1000;
const CHECK_ADDRESSES: Duration = Duration::from_secs(10);
/// Fasst viele Änderungen kurz hintereinander zusammen.
const SETTLE: Duration = Duration::from_millis(200);
const RETRY: Duration = Duration::from_secs(5);
const MAX_BROWSERS: usize = 256;
/// Offene Anfragen je Adresse, damit ein einzelnes Gerät die Liste nicht füllt.
const MAX_OPEN_EACH: usize = 5;
const MAX_NAME: usize = 60;

/// Eine Datei der Website.
#[derive(Clone, Debug)]
pub struct WebFile {
    pub content: Vec<u8>,
    pub media_type: String,
}

/// Findet eine Datei der Website, die Startseite unter `index.html`.
type FindFile = dyn Fn(&str) -> Option<WebFile> + Send + Sync;

/// Die Dateien der Website. Ohne Angabe gibt es keine.
#[derive(Clone)]
pub struct WebFiles(Arc<FindFile>);

impl WebFiles {
    pub fn new(find: impl Fn(&str) -> Option<WebFile> + Send + Sync + 'static) -> Self {
        Self(Arc::new(find))
    }

    pub fn find(&self, path: &str) -> Option<WebFile> {
        (self.0)(path)
    }
}

impl Default for WebFiles {
    fn default() -> Self {
        Self::new(|_| None)
    }
}

/// Wer im Browser mitliest, und was es zu lesen gibt.
#[derive(Default)]
pub struct Room {
    guests: Mutex<Guests>,
    version: watch::Sender<u64>,
    file: Mutex<BrowserFile>,
}

/// Hier stehen die gemerkten Browser, damit sie einen Neustart überstehen.
#[derive(Default)]
struct BrowserFile {
    /// `None` nur in Tests.
    path: Option<PathBuf>,
    /// Was zuletzt hineingeschrieben wurde.
    text: String,
}

#[derive(Serialize, Deserialize)]
struct SavedBrowser {
    id: String,
    secret: String,
    name: String,
    code: String,
    last_visit: u64,
}

impl SavedBrowser {
    fn read(self) -> Option<(Id, Browser)> {
        let browser = Browser {
            secret: self.secret.parse::<Id>().ok()?.as_u128(),
            name: self.name,
            code: self.code,
            // Zählt nur bei offenen Anfragen.
            from: Ipv4Addr::UNSPECIFIED.into(),
            last_seen: Instant::now(),
            last_visit: WallTime::from_unix_millis(self.last_visit),
        };
        Some((self.id.parse().ok()?, browser))
    }
}

#[derive(Default)]
struct Guests {
    /// Ist dieser PC gerade der temporäre Server?
    is_open: bool,
    registry: JoinRegistry,
    browsers: BTreeMap<Id, Browser>,
    projects: LanProjects,
    addresses: Vec<String>,
}

struct Browser {
    /// Steht im Cookie. Nur wer es kennt, ist dieser Browser.
    secret: u128,
    name: String,
    code: String,
    from: IpAddr,
    last_seen: Instant,
    /// Ungefähr, siehe [`NOTE_VISIT_EVERY_MS`]. Danach verfällt, was gemerkt ist.
    last_visit: WallTime,
}

/// Warum ein Browser nicht anfragen kann.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotAsked {
    NoName,
    TooMany,
    Closed,
}

/// Was ein Browser in seinem Cookie zeigt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticket {
    id: Id,
    secret: u128,
}

impl Ticket {
    fn read(headers: &HeaderMap) -> Option<Self> {
        let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
        let cookies = cookies
            .split(';')
            .filter_map(|one| one.trim().split_once('='));
        let (_, value) = cookies.into_iter().find(|(name, _)| *name == COOKIE)?;
        let (id, secret) = value.split_once('.')?;
        Some(Self {
            id: id.parse().ok()?,
            secret: secret.parse::<Id>().ok()?.as_u128(),
        })
    }

    /// Ist der Browser nicht gemerkt, endet das Cookie mit ihm.
    fn to_cookie(self, is_remembered: bool) -> HeaderValue {
        let Self { id, secret } = self;
        let secret = Id::from_u128(secret);
        // `Secure` geht ohne HTTPS nicht.
        let mut text = format!("{COOKIE}={id}.{secret}; Path=/; HttpOnly; SameSite=Strict");
        if is_remembered {
            let seconds = BROWSER_REMEMBERED_FOR.as_secs();
            text.push_str(&format!("; Max-Age={seconds}"));
        }
        text.parse().expect("nur Buchstaben, Ziffern und Zeichen")
    }
}

impl Guests {
    /// Behält nur die gemerkten Browser. Alles andere gilt nur für einen Ausfall.
    fn keep_remembered(&mut self, now: WallTime) {
        let old = std::mem::take(self);
        for (id, browser) in old.browsers {
            if old.registry.is_remembered(id) && !is_browser_forgotten(browser.last_visit, now) {
                self.remember(id, browser);
            }
        }
    }

    fn remember(&mut self, id: Id, browser: Browser) {
        let registry = &mut self.registry;
        let accepted = registry
            .request(id)
            .and_then(|_| registry.accept(id, random()));
        // Bei einer Kennung, die hier noch nicht steht, scheitert das nie.
        if accepted.is_ok() {
            self.browsers.insert(id, browser);
        }
    }

    /// Kommt der Browser mit diesem Cookie auch beim nächsten Ausfall herein?
    fn is_remembered(&self, ticket: Ticket) -> bool {
        self.registry.is_remembered(ticket.id)
            && self
                .browsers
                .get(&ticket.id)
                .is_some_and(|browser| browser.secret == ticket.secret)
    }

    fn state(&self, ticket: Option<Ticket>) -> LanState {
        if !self.is_open {
            return LanState::Closed;
        }
        let known = ticket.and_then(|ticket| {
            let browser = self.browsers.get(&ticket.id)?;
            (browser.secret == ticket.secret).then_some((ticket.id, browser))
        });
        let Some((id, browser)) = known else {
            return LanState::New;
        };
        match self.registry.state(id) {
            Some(JoinState::Accepted) => LanState::Accepted(self.projects.clone()),
            Some(JoinState::Requested) => LanState::Waiting {
                code: browser.code.clone(),
            },
            Some(JoinState::Rejected | JoinState::Blocked) => LanState::Rejected,
            None => LanState::New,
        }
    }

    fn ask(
        &mut self,
        ticket: Option<Ticket>,
        name: &str,
        from: IpAddr,
    ) -> Result<Ticket, NotAsked> {
        let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if !self.is_open {
            return Err(NotAsked::Closed);
        }
        if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
            return Err(NotAsked::NoName);
        }
        if let Some(ticket) = ticket
            && matches!(
                self.state(Some(ticket)),
                LanState::Waiting { .. } | LanState::Accepted(_)
            )
        {
            return Ok(ticket);
        }
        self.forget_gone();
        let is_open = |id: &Id| self.registry.state(*id) == Some(JoinState::Requested);
        let open = self.browsers.iter().filter(|(id, _)| is_open(id));
        let from_here = open.filter(|(_, browser)| browser.from == from).count();
        if from_here >= MAX_OPEN_EACH {
            return Err(NotAsked::TooMany);
        }
        if let Some(old) = ticket.filter(|old| self.state(Some(*old)) == LanState::Rejected) {
            self.browsers.remove(&old.id);
        }
        if self.browsers.len() >= MAX_BROWSERS && !self.forget_one_refused() {
            return Err(NotAsked::TooMany);
        }
        let ticket = Ticket {
            id: Id::from_u128(random()),
            secret: random(),
        };
        let browser = Browser {
            secret: ticket.secret,
            name,
            code: self.new_code(),
            from,
            last_seen: Instant::now(),
            last_visit: local_time(),
        };
        // Eine neue Kennung ist nie gesperrt.
        let _ = self.registry.request(ticket.id);
        self.browsers.insert(ticket.id, browser);
        Ok(ticket)
    }

    /// Vier Ziffern, die gerade niemand sonst hat.
    fn new_code(&self) -> String {
        loop {
            let code = format!("{:04}", random() % 10_000);
            if self.browsers.values().all(|browser| browser.code != code) {
                return code;
            }
        }
    }

    /// Macht Platz für eine neue Anfrage. Abgelehnte dürfen ohnehin nichts und sollen
    /// niemanden aussperren.
    fn forget_one_refused(&mut self) -> bool {
        let registry = &self.registry;
        let is_refused = |id: &Id| {
            !matches!(
                registry.state(*id),
                Some(JoinState::Accepted | JoinState::Requested)
            )
        };
        let refused = self.browsers.iter().filter(|(id, _)| is_refused(id));
        let longest_gone = refused.min_by_key(|(_, browser)| browser.last_seen);
        let Some(id) = longest_gone.map(|(id, _)| *id) else {
            return false;
        };
        self.browsers.remove(&id).is_some()
    }

    /// Räumt auf, wer nicht mehr da ist und auch nichts mehr darf.
    fn forget_gone(&mut self) {
        let registry = &self.registry;
        self.browsers.retain(|id, browser| {
            registry.state(*id) == Some(JoinState::Accepted)
                || browser.last_seen.elapsed() < GONE_AFTER
        });
    }
}

impl Room {
    /// Fehlt die Datei oder ist sie unlesbar, müssen alle Browser neu anfragen.
    pub fn load(path: PathBuf, now: WallTime) -> Self {
        let text = fs::read_to_string(&path).unwrap_or_default();
        let saved: Vec<SavedBrowser> = serde_json::from_str(&text).unwrap_or_default();
        let mut guests = Guests::default();
        for (id, browser) in saved.into_iter().filter_map(SavedBrowser::read) {
            guests.remember(id, browser);
        }
        guests.keep_remembered(now);
        Self {
            guests: Mutex::new(guests),
            version: watch::Sender::default(),
            file: Mutex::new(BrowserFile {
                path: Some(path),
                text,
            }),
        }
    }

    /// Schreibt die gemerkten Browser auf, wenn sich dort etwas geändert hat.
    pub fn save(&self) -> Result<(), AppError> {
        // Zuerst die Datei, sonst gewänne vielleicht der ältere Stand.
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let saved: Vec<_> = {
            let guests = self.guests();
            let browsers = guests.browsers.iter();
            browsers
                .filter(|(id, _)| guests.registry.is_remembered(**id))
                .map(|(id, browser)| SavedBrowser {
                    id: id.to_string(),
                    secret: Id::from_u128(browser.secret).to_string(),
                    name: browser.name.clone(),
                    code: browser.code.clone(),
                    last_visit: browser.last_visit.as_unix_millis(),
                })
                .collect()
        };
        let text = serde_json::to_string(&saved).expect("nur Texte und Zahlen, das geht immer");
        let is_unused = saved.is_empty() && file.text.is_empty();
        if let Some(path) = file
            .path
            .as_ref()
            .filter(|_| !is_unused && text != file.text)
        {
            write_private(path, &text)?;
            file.text = text;
        }
        Ok(())
    }

    fn guests(&self) -> MutexGuard<'_, Guests> {
        self.guests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut Guests) -> T) -> T {
        let result = change(&mut self.guests());
        self.version.send_modify(|version| *version += 1);
        result
    }

    /// Wie [`Self::change`], weckt die wartenden Browser aber nur, wenn `change` mit
    /// `true` meldet, dass sich etwas geändert hat.
    fn try_change<T>(&self, change: impl FnOnce(&mut Guests) -> (bool, T)) -> T {
        let (is_new, result) = change(&mut self.guests());
        if is_new {
            self.version.send_modify(|version| *version += 1);
        }
        result
    }

    fn ask(&self, known: Option<Ticket>, name: &str, from: IpAddr) -> Result<Ticket, NotAsked> {
        self.try_change(|guests| {
            let before = guests.browsers.len();
            let result = guests.ask(known, name, from);
            let is_new = result.is_ok_and(|ticket| Some(ticket) != known);
            // Auch bei einer Absage kann jemand weggefallen sein, der nicht mehr da ist.
            (is_new || guests.browsers.len() != before, result)
        })
    }

    /// Meldet jede Änderung an [`Self::overview`].
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    /// Für die Person am PC.
    pub fn overview(&self) -> LanWebsite {
        let guests = self.guests();
        let browsers = guests.browsers.iter();
        LanWebsite {
            addresses: guests.addresses.clone(),
            browsers: browsers
                .filter_map(|(id, browser)| {
                    Some(LocalBrowser {
                        id: id.to_string(),
                        name: browser.name.clone(),
                        code: browser.code.clone(),
                        state: match guests.registry.state(*id)? {
                            JoinState::Requested => LocalDeviceState::Requested,
                            JoinState::Accepted if guests.registry.is_remembered(*id) => {
                                LocalDeviceState::Accepted
                            }
                            JoinState::Accepted => LocalDeviceState::AcceptedOnce,
                            JoinState::Rejected => LocalDeviceState::Rejected,
                            JoinState::Blocked => LocalDeviceState::Blocked,
                        },
                    })
                })
                .collect(),
        }
    }

    /// Sperren gibt es für Browser nicht, das zählt hier als Ablehnen.
    pub fn decide(&self, browser: Id, decision: DeviceDecision) -> Result<(), JoinError> {
        self.try_change(|guests| {
            let registry = &mut guests.registry;
            let result = match decision {
                DeviceDecision::Accept => registry.accept(browser, random()).map(drop),
                DeviceDecision::AcceptOnce => registry.accept_once(browser, random()).map(drop),
                DeviceDecision::Reject | DeviceDecision::Block | DeviceDecision::Unblock => {
                    registry.reject(browser)
                }
            };
            (result.is_ok(), result)
        })
    }

    pub fn kick_all(&self) {
        self.change(|guests| guests.registry.kick_all());
    }

    /// Wer gemerkt ist, darf gleich herein. Alle anderen fragen neu an.
    fn open(&self) -> Open<'_> {
        // Zufällig, damit ein Browser nach einem Neustart der App nicht glaubt, er
        // kenne den Stand schon. JavaScript rechnet nur bis 2^53 genau.
        let start = u64::try_from(random() % (1 << 40)).unwrap_or(1);
        {
            let mut guests = self.guests();
            guests.keep_remembered(local_time());
            guests.is_open = true;
        }
        self.version.send_replace(start);
        Open(self)
    }

    /// Merkt sich ab und zu, dass ein gemerkter Browser da war.
    fn note_visit(&self, ticket: Ticket, now: WallTime) {
        self.try_change(|guests| {
            let counts = guests.is_open && guests.is_remembered(ticket);
            let browser = guests.browsers.get_mut(&ticket.id).filter(|_| counts);
            let is_new = browser.is_some_and(|browser| {
                let last = browser.last_visit.as_unix_millis();
                let is_old = now.as_unix_millis().abs_diff(last) >= NOTE_VISIT_EVERY_MS;
                if is_old {
                    browser.last_visit = now;
                }
                is_old
            });
            (is_new, ())
        });
    }

    fn answer(&self, ticket: Option<Ticket>) -> LanAnswer {
        let mut guests = self.guests();
        if let Some(ticket) = ticket
            && let Some(browser) = guests.browsers.get_mut(&ticket.id)
            && browser.secret == ticket.secret
        {
            browser.last_seen = Instant::now();
        }
        LanAnswer {
            version: *self.version.borrow(),
            state: guests.state(ticket),
        }
    }
}

/// Solange es diesen Wert gibt, dürfen Browser herein.
struct Open<'a>(&'a Room);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        // Laufende Anfragen erfahren es sofort und enden damit.
        self.0.change(|guests| guests.keep_remembered(local_time()));
    }
}

/// Liefert die Website aus, bis der Aufrufer aufhört zu warten. Klappt es nicht,
/// arbeiten die Apps trotzdem weiter.
pub async fn host(
    room: &Arc<Room>,
    files: WebFiles,
    network: &Arc<dyn LocalNetwork>,
    store: &Store,
    pc: &TempServerPc,
    viewer: Viewer,
    main_servers: &[String],
) -> Infallible {
    let _open = room.open();
    let (listener, port) = loop {
        let any = |port| TcpListener::bind((Ipv4Addr::UNSPECIFIED, port));
        let bound = match any(PORT).await {
            Ok(listener) => Ok(listener),
            Err(_) => any(0).await,
        };
        if let Ok(listener) = bound
            && let Ok(address) = listener.local_addr()
        {
            break (listener, address.port());
        }
        sleep(RETRY).await;
    };
    let app = router(Arc::clone(room), files);
    let serving = async {
        let service = app.into_make_service_with_connect_info::<SocketAddr>();
        let _ = serve(listener, service).await;
        pending().await
    };
    let reading = async {
        let mut saved = store.saved();
        loop {
            saved.borrow_and_update();
            if let Ok(state) = store.snapshot().await {
                let new = lan_projects(&state, pc, &viewer, main_servers);
                if room.guests().projects != new {
                    room.change(|guests| guests.projects = new);
                }
            }
            if saved.changed().await.is_err() {
                pending::<()>().await;
            }
            sleep(SETTLE).await;
        }
    };
    let watching = async {
        loop {
            let network = Arc::clone(network);
            let own = spawn_blocking(move || network.own_networks()).await;
            let own = own.unwrap_or_default().into_iter();
            let new: Vec<_> = own
                .map(|own| format!("http://{}:{port}/", own.address))
                .collect();
            if room.guests().addresses != new {
                room.change(|guests| guests.addresses = new);
            }
            sleep(CHECK_ADDRESSES).await;
        }
    };
    let (never, (), ()) = tokio::join!(serving, reading, watching);
    never
}

#[derive(Clone)]
struct Website {
    room: Arc<Room>,
    files: WebFiles,
}

fn router(room: Arc<Room>, files: WebFiles) -> Router {
    Router::new()
        .route(LAN_API, get(show).post(ask))
        .fallback(file)
        .layer(map_response(with_headers))
        .with_state(Website { room, files })
}

#[derive(Deserialize)]
struct Seen {
    #[serde(default)]
    seen: u64,
}

/// Wartet, bis sich seit `seen` etwas geändert hat, höchstens [`WAIT`].
async fn show(
    State(Website { room, .. }): State<Website>,
    Query(Seen { seen }): Query<Seen>,
    headers: HeaderMap,
) -> Response {
    let ticket = Ticket::read(&headers);
    if let Some(ticket) = ticket {
        room.note_visit(ticket, local_time());
    }
    let mut changes = room.changes();
    let _ = timeout(WAIT, changes.wait_for(|version| *version != seen)).await;
    let mut response = Json(room.answer(ticket)).into_response();
    // Mit jedem Besuch hält das Cookie wieder die ganze Zeit.
    if let Some(ticket) = ticket.filter(|ticket| room.guests().is_remembered(*ticket)) {
        let headers = response.headers_mut();
        headers.insert(header::SET_COOKIE, ticket.to_cookie(true));
    }
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    name: String,
}

/// `Json` verlangt den passenden Typ. Darum kann keine fremde Website im Namen des
/// Browsers anfragen.
async fn ask(
    State(Website { room, .. }): State<Website>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(Ask { name }): Json<Ask>,
) -> Response {
    let known = Ticket::read(&headers);
    match room.ask(known, &name, from.ip()) {
        Ok(ticket) => {
            let mut response = Json(room.answer(Some(ticket))).into_response();
            let headers = response.headers_mut();
            let is_remembered = room.guests().is_remembered(ticket);
            headers.insert(header::SET_COOKIE, ticket.to_cookie(is_remembered));
            response
        }
        Err(reason) => {
            let (status, text) = match reason {
                NotAsked::NoName => (
                    StatusCode::BAD_REQUEST,
                    "Gib einen Namen mit höchstens 60 Zeichen ein",
                ),
                NotAsked::TooMany => (
                    StatusCode::TOO_MANY_REQUESTS,
                    "Gerade gibt es zu viele Anfragen. Versuch es in einer Minute noch einmal",
                ),
                NotAsked::Closed => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Dieser PC ist nicht mehr der temporäre Server",
                ),
            };
            let body = serde_json::json!({ "error": text });
            (status, Json(body)).into_response()
        }
    }
}

const HEADERS: [(HeaderName, HeaderValue); 3] = [
    // Der Browser soll hier nichts behalten.
    (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
    (
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ),
    (
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    ),
];

async fn with_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.extend(HEADERS);
    // Die Startseite bringt ihre eigene mit, siehe `file`.
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert_with(|| policy(""));
    response
}

async fn file(
    State(Website { room, files }): State<Website>,
    method: Method,
    uri: Uri,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if !room.guests().is_open {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    let is_start = path.is_empty() || path == "index.html";
    // Nur beim Entwickeln kommen die Dateien direkt aus einem Ordner.
    let found = (!path.contains(".."))
        .then(|| files.find(if is_start { "index.html" } else { path }))
        .flatten();
    let Some(file) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Statt einer fehlenden Datei kann hier auch die Startseite kommen.
    let kind = [(header::CONTENT_TYPE, file.media_type.clone())];
    if file.media_type.starts_with("text/html") {
        let page = mark(&file.content);
        let policy = [(header::CONTENT_SECURITY_POLICY, policy(&page))];
        return (policy, kind, page).into_response();
    }
    (kind, file.content).into_response()
}

/// Dieselbe Vorgabe wie auf dem Hauptserver. Mit anderen Servern spricht die Seite hier
/// nicht.
fn policy(page: &str) -> HeaderValue {
    let policy = content_security_policy(page, Servers::Own);
    policy.parse().expect("die Vorgabe besteht aus ASCII")
}

/// Sagt der Oberfläche schon beim Laden, dass sie hier nur zum Lesen da ist.
fn mark(page: &[u8]) -> String {
    let page = String::from_utf8_lossy(page);
    let marker = format!("<head><meta name=\"{LAN_MARKER}\" content=\"\">");
    page.replacen("<head>", &marker, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn is_waiting(room: &Room, ticket: Ticket) -> bool {
        matches!(room.answer(Some(ticket)).state, LanState::Waiting { .. })
    }

    fn ask(room: &Room, ticket: Option<Ticket>, name: &str) -> Result<Ticket, NotAsked> {
        room.ask(ticket, name, HERE)
    }

    #[tokio::test]
    async fn nobody_reads_without_the_right_cookie_and_a_decision() {
        let room = Room::default();
        assert_eq!(room.answer(None).state, LanState::Closed);
        assert_eq!(ask(&room, None, "Handy"), Err(NotAsked::Closed));
        let open = room.open();
        assert_eq!(room.answer(None).state, LanState::New);
        let ticket = ask(&room, None, "  Handy   von Alex ").unwrap();
        assert!(is_waiting(&room, ticket));
        // Noch einmal fragen ändert nichts.
        assert_eq!(ask(&room, Some(ticket), "Anders"), Ok(ticket));
        assert_eq!(room.overview().browsers.len(), 1);
        assert_eq!(room.overview().browsers[0].name, "Handy von Alex");

        room.decide(ticket.id, DeviceDecision::AcceptOnce).unwrap();
        let accepted = LanState::Accepted(LanProjects::default());
        assert_eq!(room.answer(Some(ticket)).state, accepted);
        let guessed = Ticket {
            secret: ticket.secret ^ 1,
            ..ticket
        };
        assert_eq!(room.answer(Some(guessed)).state, LanState::New);

        room.decide(ticket.id, DeviceDecision::Reject).unwrap();
        assert_eq!(room.answer(Some(ticket)).state, LanState::Rejected);
        assert_eq!(
            room.decide(ticket.id, DeviceDecision::AcceptOnce),
            Err(JoinError::NoRequest)
        );
        let again = ask(&room, Some(ticket), "Handy").unwrap();
        assert_ne!(again, ticket);
        assert_eq!(room.overview().browsers.len(), 1);
        room.decide(again.id, DeviceDecision::AcceptOnce).unwrap();
        room.kick_all();
        assert_eq!(room.answer(Some(again)).state, LanState::New);

        drop(open);
        assert_eq!(room.answer(Some(again)).state, LanState::Closed);
        let _open = room.open();
        assert_eq!(room.answer(Some(again)).state, LanState::New);
    }

    #[tokio::test]
    async fn remembered_browser_comes_back_without_asking() {
        let folder = tempfile::TempDir::new().unwrap();
        let path = folder.path().join("browser.json");
        let load = |now| Room::load(path.clone(), now);
        let now = local_time();
        let accepted = LanState::Accepted(LanProjects::default());

        let room = load(now);
        let open = room.open();
        let [kept, once, open_request, refused] =
            ["1", "2", "3", "4"].map(|name| ask(&room, None, name).unwrap());
        room.decide(kept.id, DeviceDecision::Accept).unwrap();
        room.decide(once.id, DeviceDecision::AcceptOnce).unwrap();
        room.decide(refused.id, DeviceDecision::Reject).unwrap();
        for ticket in [kept, once] {
            assert_eq!(room.answer(Some(ticket)).state, accepted);
        }
        drop(open);
        // Zwischen zwei Ausfällen sieht niemand etwas, am PC steht er noch.
        assert_eq!(room.answer(Some(kept)).state, LanState::Closed);
        let browsers = room.overview().browsers;
        assert_eq!(browsers.len(), 1);
        assert_eq!(browsers[0].state, LocalDeviceState::Accepted);
        room.save().unwrap();

        // Im selben Lauf und nach einem Neustart.
        for room in [room, load(now)] {
            let _open = room.open();
            assert_eq!(room.answer(Some(kept)).state, accepted);
            for ticket in [once, open_request, refused] {
                assert_eq!(room.answer(Some(ticket)).state, LanState::New);
            }
            let guessed = Ticket {
                secret: kept.secret ^ 1,
                ..kept
            };
            assert_eq!(room.answer(Some(guessed)).state, LanState::New);
            assert!(!room.guests().is_remembered(guessed));
        }

        // Nach 14 Tagen ohne Besuch nicht mehr.
        let later = |millis| WallTime::from_unix_millis(now.as_unix_millis() + millis);
        let days = |days: u64| later(days * 24 * 60 * 60 * 1000);
        assert_eq!(load(days(13)).overview().browsers.len(), 1);
        assert_eq!(load(days(15)).overview().browsers, []);
        // Jeder Besuch zählt von vorn.
        let room = load(now);
        let open = room.open();
        room.note_visit(kept, days(10));
        room.save().unwrap();
        drop(open);
        assert_eq!(load(days(15)).overview().browsers.len(), 1);

        // Rauswerfen gilt auch für die nächsten Male.
        let kick: [fn(&Room, Id); 2] = [
            |room, id| room.decide(id, DeviceDecision::Reject).unwrap(),
            |room, _| room.kick_all(),
        ];
        let text = fs::read_to_string(&path).unwrap();
        for kick in kick {
            fs::write(&path, &text).unwrap();
            let room = load(days(10));
            kick(&room, kept.id);
            room.save().unwrap();
            let room = load(days(10));
            let _open = room.open();
            assert_eq!(room.answer(Some(kept)).state, LanState::New);
        }

        fs::write(&path, "[{").unwrap();
        assert_eq!(load(now).overview().browsers, []);
    }

    #[tokio::test(start_paused = true)]
    async fn one_device_cannot_fill_the_list() {
        let room = Room::default();
        let _open = room.open();
        for name in ["", "  ", "a\u{7}b", &"x".repeat(61)] {
            assert_eq!(ask(&room, None, name), Err(NotAsked::NoName), "{name}");
        }
        let first = ask(&room, None, "1").unwrap();
        room.decide(first.id, DeviceDecision::AcceptOnce).unwrap();
        for _ in 0..MAX_OPEN_EACH {
            ask(&room, None, "Handy").unwrap();
        }
        assert_eq!(ask(&room, None, "Handy"), Err(NotAsked::TooMany));
        let other = Ipv4Addr::new(192, 0, 2, 1).into();
        room.ask(None, "Tablet", other).unwrap();
        // Geschlossene Seiten geben den Platz wieder frei, angenommene bleiben.
        sleep(GONE_AFTER).await;
        ask(&room, None, "Handy").unwrap();
        assert_eq!(room.overview().browsers.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn only_real_changes_wake_the_waiting_browsers() {
        let room = Room::default();
        let _open = room.open();
        let ticket = ask(&room, None, "Handy").unwrap();
        let mut changes = room.changes();
        assert_eq!(ask(&room, None, ""), Err(NotAsked::NoName));
        assert_eq!(ask(&room, Some(ticket), "Handy"), Ok(ticket));
        let unknown = Id::from_u128(1);
        assert_eq!(
            room.decide(unknown, DeviceDecision::AcceptOnce),
            Err(JoinError::NoRequest)
        );
        assert!(!changes.has_changed().unwrap());

        let second = ask(&room, None, "Tablet").unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        room.decide(second.id, DeviceDecision::AcceptOnce).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();

        // Bei dieser Absage fällt jemand weg, der nicht mehr da ist. Das ist am PC zu
        // sehen.
        sleep(GONE_AFTER).await;
        for _ in 0..MAX_OPEN_EACH {
            ask(&room, None, "Handy").unwrap();
        }
        sleep(GONE_AFTER / 2).await;
        let other = Ipv4Addr::new(192, 0, 2, 1).into();
        let gone = room.ask(None, "Tablet", other).unwrap();
        room.guests().browsers.get_mut(&gone.id).unwrap().last_seen -= GONE_AFTER;
        changes.mark_unchanged();
        assert_eq!(ask(&room, None, "Handy"), Err(NotAsked::TooMany));
        assert!(changes.has_changed().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_own_cookie_keeps_a_request_alive() {
        let room = Room::default();
        let _open = room.open();
        let ticket = ask(&room, None, "Handy").unwrap();
        sleep(GONE_AFTER / 2).await;
        let guessed = Ticket {
            secret: ticket.secret ^ 1,
            ..ticket
        };
        room.answer(Some(guessed));
        sleep(GONE_AFTER / 2).await;
        ask(&room, None, "Tablet").unwrap();
        assert_eq!(room.answer(Some(ticket)).state, LanState::New);
    }

    #[tokio::test]
    async fn refused_requests_do_not_lock_others_out() {
        let room = Room::default();
        let _open = room.open();
        let accepted = ask(&room, None, "Tablet").unwrap();
        room.decide(accepted.id, DeviceDecision::AcceptOnce)
            .unwrap();
        for _ in 0..2 * MAX_BROWSERS {
            let spam = ask(&room, None, "Spam").unwrap();
            room.decide(spam.id, DeviceDecision::Reject).unwrap();
        }
        let waiting = ask(&room, None, "Handy").unwrap();
        assert!(is_waiting(&room, waiting));
        assert!(matches!(
            room.answer(Some(accepted)).state,
            LanState::Accepted(_)
        ));
        assert!(room.overview().browsers.len() <= MAX_BROWSERS);
    }

    #[tokio::test]
    async fn full_list_of_accepted_and_open_requests_stays_full() {
        let room = Room::default();
        let _open = room.open();
        for _ in 0..MAX_BROWSERS {
            let ticket = ask(&room, None, "Handy").unwrap();
            room.decide(ticket.id, DeviceDecision::AcceptOnce).unwrap();
        }
        assert_eq!(ask(&room, None, "Handy"), Err(NotAsked::TooMany));
        assert_eq!(room.overview().browsers.len(), MAX_BROWSERS);
    }

    #[test]
    fn cookie_comes_back_unchanged() {
        let ticket = Ticket {
            id: Id::from_u128(7),
            secret: u128::MAX - 1,
        };
        let cookie = ticket.to_cookie(false);
        assert!(!cookie.to_str().unwrap().contains("Max-Age"));
        let lasting = ticket.to_cookie(true);
        assert!(lasting.to_str().unwrap().ends_with("; Max-Age=1209600"));
        let value = cookie.to_str().unwrap().split(';').next().unwrap();
        let read = |text: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, text.parse().unwrap());
            Ticket::read(&headers)
        };
        assert_eq!(read(&format!("theme=dark; {value}")), Some(ticket));
        for wrong in ["", "temporary-server", "temporary-server=7.8", "x=1.2"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn only_the_start_page_carries_the_marker() {
        let page = mark(b"<html><head><title>x</title></head>");
        assert!(page.contains("<head><meta name=\"temporary-server\" content=\"\"><title>"));
    }
}
