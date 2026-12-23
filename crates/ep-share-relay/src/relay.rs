//! Alle laufenden Tempshares, nur im Arbeitsspeicher.
//!
//! Hier treffen sich Originalgeräte und Empfänger. Von einer Datei liegen dabei
//! nie mehr als die Stücke vor, die ein [`Download`] gerade
//! angefordert hat.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::body::Bytes;
use ep_core::{
    ByteRange, Chunk, Download, DownloadStopped, FileStamp, Id, MustWait, NextStep, NotExtended,
    PasswordCheck, Person, TempShare, TempShareDenied, TempShareState, WallTime,
};
use ep_sync::temp_share::{
    DownloadResult, Link, OfferedFile, PartHeader, ReadProblem, Refusal, ServerMessage, limits,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{Owner, now};

/// Nachrichten an ein Originalgerät. Ihre Zahl begrenzen die Downloads, die es
/// gleichzeitig geben darf.
pub type ToDevice = mpsc::UnboundedSender<ServerMessage>;

/// Unterscheidet die Verbindungen der Originalgeräte.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConnectionId(u64);

pub struct Relay<O> {
    state: Mutex<State<O>>,
}

impl<O> Default for Relay<O> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                shares: HashMap::new(),
                requests: HashMap::new(),
                last_number: 0,
            }),
        }
    }
}

struct State<O> {
    shares: HashMap<Link, Share<O>>,
    requests: HashMap<u64, Request>,
    last_number: u64,
}

struct Share<O> {
    owner: Arc<O>,
    files: Vec<SharedFile>,
    rules: Arc<Mutex<TempShare>>,
    password: Option<PasswordGate>,
    /// Kann das Gerät Prüfsummen berechnen?
    has_checksums: bool,
    connection: ConnectionId,
    /// Läuft nur noch zu Ende, siehe [`Relay::close`].
    is_closing: bool,
    /// `None`, solange das Gerät getrennt ist.
    device: Option<ToDevice>,
    downloads: usize,
    /// Alle Tempshares eines Kontos teilen sich diese Plätze.
    previews: Arc<Semaphore>,
    ended: CancellationToken,
}

#[derive(Clone)]
pub struct SharedFile {
    pub name: String,
    /// So meldet sie das Gerät zuletzt.
    pub stamp: FileStamp,
    /// Hat sie sich geändert, seit das Teilen begonnen hat?
    pub has_changed: bool,
}

/// Was der Server statt des Passworts behält.
#[derive(Clone)]
pub struct PasswordGate {
    pub hash: String,
    /// Den bekommt der Browser nach dem richtigen Passwort als Cookie.
    pub access: String,
}

struct Request {
    link: Link,
    file: usize,
    chunk: Chunk,
    wanted: Wanted,
    answer: oneshot::Sender<Part>,
}

/// Was das Gerät zu einem Teil einer Datei schicken soll.
#[derive(Clone, Copy, Debug)]
pub enum Wanted {
    Content,
    /// Nur die Prüfsumme, siehe [`ServerMessage::Checksum`].
    Checksum,
}

impl Request {
    const fn message(&self, number: u64) -> ServerMessage {
        match self.wanted {
            Wanted::Content => ServerMessage::read(number, self.link, self.file, self.chunk),
            Wanted::Checksum => ServerMessage::checksum(number, self.link, self.file, self.chunk),
        }
    }
}

/// Die Antwort des Geräts auf eine Anforderung.
pub type Part = Result<(FileStamp, Bytes), ReadProblem>;

/// Was die öffentliche Seite zeigt.
pub struct Overview {
    pub sender: String,
    pub files: Vec<SharedFile>,
    pub needs_password: bool,
}

/// Warum ein Empfänger nichts bekommt.
#[derive(Debug, PartialEq, Eq)]
pub enum NotAvailable {
    /// Falscher, abgelaufener oder beendeter Link. Das Gerät kann auch zu lange
    /// weg sein. Alles davon sieht für Empfänger gleich aus.
    NotFound,
    PasswordRequired,
    WrongPassword,
    MustWait(MustWait),
    TooManyDownloads,
    DeviceSilent,
    Unreadable,
    /// Das Gerät ist zu alt, um Prüfsummen zu berechnen.
    NoChecksums,
    RangeNotSatisfiable {
        size: u64,
    },
}

impl From<TempShareDenied> for NotAvailable {
    fn from(denied: TempShareDenied) -> Self {
        match denied {
            TempShareDenied::Expired | TempShareDenied::Ended => Self::NotFound,
            TempShareDenied::PasswordRequired => Self::PasswordRequired,
            TempShareDenied::WrongPassword => Self::WrongPassword,
            TempShareDenied::MustWait(wait) => Self::MustWait(wait),
            // Die Größe kennt nur, wer den Bereich geprüft hat.
            TempShareDenied::RangeNotSatisfiable => Self::RangeNotSatisfiable { size: 0 },
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<O: Owner> State<O> {
    fn next_number(&mut self) -> u64 {
        self.last_number += 1;
        self.last_number
    }

    /// Bricht alles ab und vergisst den Tempshare.
    fn end(&mut self, link: Link) {
        let Some(share) = self.shares.remove(&link) else {
            return;
        };
        lock(&share.rules).end();
        share.ended.cancel();
        share.tell(ServerMessage::Ended { link });
        self.requests.retain(|_, request| request.link != link);
    }

    fn end_all(&mut self, is_affected: impl Fn(&Share<O>) -> bool) {
        let affected: Vec<_> = self
            .shares
            .iter()
            .filter(|(_, share)| is_affected(share))
            .map(|(link, _)| *link)
            .collect();
        for link in affected {
            self.end(link);
        }
    }

    fn of_account(&self, owner: &O) -> impl Iterator<Item = &Share<O>> {
        let account = owner.account();
        self.shares
            .values()
            .filter(move |share| share.belongs_to(account))
    }
}

impl<O: Owner> Share<O> {
    fn tell(&self, message: ServerMessage) {
        // Ist das Gerät gerade weg, räumt dessen Verbindung hinter sich auf.
        if let Some(device) = &self.device {
            let _ = device.send(message);
        }
    }

    fn belongs_to(&self, account: Id) -> bool {
        self.owner.account() == account
    }

    fn remaining(&self, now: WallTime) -> u64 {
        let end = lock(&self.rules).expires_at().as_unix_millis();
        end.saturating_sub(now.as_unix_millis())
    }
}

/// Ein Originalgerät, das gerade verbunden ist.
pub struct Device<O> {
    pub connection: ConnectionId,
    pub owner: Arc<O>,
    pub sender: ToDevice,
}

impl<O: Owner> Relay<O> {
    fn state(&self) -> MutexGuard<'_, State<O>> {
        lock(&self.state)
    }

    pub fn new_connection(&self) -> ConnectionId {
        ConnectionId(self.state().next_number())
    }

    /// Verbindet einen Tempshare, den der Server noch kennt, wieder mit seinem
    /// Gerät. Alles, was seit dem Abbruch fehlt, fordert er noch einmal an.
    ///
    /// `None`, wenn er ihn nicht kennt.
    pub fn resume(
        &self,
        device: &Device<O>,
        link: Link,
        files: &[OfferedFile],
        has_checksums: bool,
    ) -> Option<Result<u64, Refusal>> {
        let mut state = self.state();
        let share = state.shares.get_mut(&link)?;
        let has_same_names = share
            .files
            .iter()
            .map(|file| &file.name)
            .eq(files.iter().map(|file| &file.name));
        if !share.belongs_to(device.owner.account()) || !has_same_names {
            return Some(Err(Refusal::BadOffer));
        }
        share.owner = Arc::clone(&device.owner);
        share.connection = device.connection;
        share.device = Some(device.sender.clone());
        share.has_checksums = has_checksums;
        if std::mem::take(&mut share.is_closing) && share.ended.is_cancelled() {
            share.ended = CancellationToken::new();
        }
        let remaining = share.remaining(now());
        for (number, request) in &state.requests {
            let is_understood = has_checksums || !matches!(request.wanted, Wanted::Checksum);
            if request.link == link && is_understood {
                let _ = device.sender.send(request.message(*number));
            }
        }
        Some(Ok(remaining))
    }

    /// Legt einen neuen Tempshare an und liefert die restlichen Millisekunden.
    pub fn insert(
        &self,
        device: &Device<O>,
        link: Link,
        files: Vec<OfferedFile>,
        has_checksums: bool,
        password: Option<PasswordGate>,
        rules: TempShare,
    ) -> Result<u64, Refusal> {
        let mut state = self.state();
        if state.of_account(&device.owner).count() >= limits::SHARES {
            return Err(Refusal::TooMany);
        }
        let previews = state.of_account(&device.owner).next();
        let previews = previews.map_or_else(
            || Arc::new(Semaphore::new(limits::PREVIEWS)),
            |share| Arc::clone(&share.previews),
        );
        let Entry::Vacant(place) = state.shares.entry(link) else {
            // Dasselbe Gerät hat ihn gleichzeitig über zwei Verbindungen gemeldet.
            return Err(Refusal::BadOffer);
        };
        let share = place.insert(Share {
            owner: Arc::clone(&device.owner),
            files: files
                .into_iter()
                .map(|file| SharedFile {
                    stamp: file.stamp(),
                    name: file.name,
                    has_changed: false,
                })
                .collect(),
            rules: Arc::new(Mutex::new(rules)),
            password,
            has_checksums,
            connection: device.connection,
            is_closing: false,
            device: Some(device.sender.clone()),
            downloads: 0,
            previews,
            ended: CancellationToken::new(),
        });
        Ok(share.remaining(now()))
    }

    pub fn extend(&self, person: Person, link: Link, duration: Duration) -> Result<u64, Refusal> {
        let state = self.state();
        let share = state
            .shares
            .get(&link)
            .filter(|share| share.belongs_to(person.account().id()))
            .ok_or(Refusal::NotFound)?;
        let now = now();
        lock(&share.rules)
            .extend(person, now, duration)
            .map_err(|error| match error {
                NotExtended::Denied(_) => Refusal::NotAllowed,
                NotExtended::Ended => Refusal::NotFound,
            })?;
        Ok(share.remaining(now))
    }

    /// Wie [`Self::extend`], wenn der Aufrufer das Recht von `account` schon geprüft
    /// hat.
    pub fn extend_approved(
        &self,
        account: Id,
        link: Link,
        duration: Duration,
    ) -> Result<u64, Refusal> {
        let state = self.state();
        let share = state.shares.get(&link);
        let share = share
            .filter(|share| share.belongs_to(account))
            .ok_or(Refusal::NotFound)?;
        let now = now();
        lock(&share.rules)
            .extend_approved(now, duration)
            .map_err(|_| Refusal::NotFound)?;
        Ok(share.remaining(now))
    }

    /// Bis wann sich hier noch etwas laden lässt. `None`, wenn niemand etwas teilt.
    pub fn open_until(&self) -> Option<WallTime> {
        let state = self.state();
        let shares = state.shares.values();
        shares.map(|share| lock(&share.rules).expires_at()).max()
    }

    /// Reicht über diese Verbindung nur noch zu Ende, was schon läuft. Für neue
    /// Empfänger gibt es die Links nicht mehr. Meldet sich das Gerät mit einer neuen
    /// Verbindung, geht alles wieder.
    pub fn close(&self, connection: ConnectionId) {
        for share in self.state().shares.values_mut() {
            share.is_closing |= share.connection == connection;
        }
    }

    /// Wie [`Self::open_until`], aber nur für das, was noch zu Ende läuft.
    pub fn closing_until(&self) -> Option<WallTime> {
        let state = self.state();
        let closing = state.shares.values().filter(|share| share.is_closing);
        closing.map(|share| lock(&share.rules).expires_at()).max()
    }

    /// Bricht nach [`Self::close`] die Downloads ab, deren Tempshare abgelaufen ist.
    pub fn stop_expired(&self, connection: ConnectionId) {
        let now = now();
        for share in self.state().shares.values() {
            let is_affected = share.is_closing && share.connection == connection;
            if is_affected && share.remaining(now) == 0 {
                share.ended.cancel();
            }
        }
    }

    /// Lädt gerade jemand über diese Verbindung, oder fehlt ihm noch eine Prüfsumme?
    pub fn is_in_use(&self, connection: ConnectionId) -> bool {
        let state = self.state();
        let is_own = |share: &Share<O>| share.connection == connection;
        let mut shares = state.shares.values();
        shares.any(|share| is_own(share) && share.downloads > 0)
            || state.requests.values().any(|request| {
                matches!(request.wanted, Wanted::Checksum)
                    && state.shares.get(&request.link).is_some_and(is_own)
            })
    }

    /// Lädt gerade jemand?
    pub fn is_loading(&self) -> bool {
        self.state()
            .shares
            .values()
            .any(|share| share.downloads > 0)
    }

    /// Übernimmt das Ende, das ein anderer Server genannt hat, siehe
    /// [`TempShare::approved`]. `false`, wenn es den Tempshare hier nicht gibt.
    pub fn set_expiry(&self, link: Link, expires_at: WallTime) -> bool {
        let state = self.state();
        let share = state.shares.get(&link);
        share.is_some_and(|share| lock(&share.rules).set_expiry(expires_at).is_ok())
    }

    /// Alle Tempshares eines Kontos, auch abgelaufene.
    pub fn links(&self, account: Id) -> Vec<Link> {
        let state = self.state();
        let shares = state.shares.iter();
        shares
            .filter(|(_, share)| share.belongs_to(account))
            .map(|(link, _)| *link)
            .collect()
    }

    /// Alle Tempshares, auch abgelaufene.
    pub fn all_links(&self) -> Vec<Link> {
        self.state().shares.keys().copied().collect()
    }

    /// Beendet einen Tempshare auf Wunsch des Absenders. Fremde bleiben, wie sie
    /// sind.
    pub fn end(&self, account: Id, link: Link) {
        let mut state = self.state();
        let is_own = |share: &Share<O>| share.belongs_to(account);
        if state.shares.get(&link).is_some_and(is_own) {
            state.end(link);
        }
    }

    /// Das Gerät ist getrennt. Seine Tempshares warten auf ein neues [`Self::resume`].
    pub fn disconnect(&self, connection: ConnectionId) {
        for share in self.state().shares.values_mut() {
            if share.connection == connection {
                share.device = None;
            }
        }
    }

    /// Beendet, was noch immer an dieser Verbindung hängt.
    pub fn end_connection(&self, connection: ConnectionId) {
        self.state().end_all(|share| share.connection == connection);
    }

    /// Alle, die gerade etwas teilen, je Verbindung einmal.
    pub fn owners(&self) -> HashMap<ConnectionId, Arc<O>> {
        let state = self.state();
        let owners = state.shares.values();
        owners
            .map(|share| (share.connection, Arc::clone(&share.owner)))
            .collect()
    }

    /// Übergibt eine Antwort des Geräts. Kommt sie zu spät, wartet niemand mehr
    /// darauf.
    pub fn answer(&self, connection: ConnectionId, request: u64, part: Part) {
        let mut state = self.state();
        let State {
            shares, requests, ..
        } = &mut *state;
        let Entry::Occupied(entry) = requests.entry(request) else {
            return;
        };
        let share = shares.get_mut(&entry.get().link);
        let Some(share) = share.filter(|share| share.connection == connection) else {
            return;
        };
        let request = entry.remove();
        if let (Ok((stamp, _)), Some(file)) = (&part, share.files.get_mut(request.file)) {
            file.has_changed |= file.stamp != *stamp;
            file.stamp = *stamp;
        }
        let _ = request.answer.send(part);
    }

    pub fn answer_frame(&self, connection: ConnectionId, frame: &Bytes) -> bool {
        let Some(header) = PartHeader::decode(frame) else {
            return false;
        };
        let content = frame.slice(PartHeader::LENGTH..);
        self.answer(connection, header.request, Ok((header.file, content)));
        true
    }

    /// `None` für falsche und abgelaufene Links.
    pub fn overview(&self, link: Link) -> Option<Overview> {
        let state = self.state();
        let share = state.shares.get(&link).filter(|share| !share.is_closing)?;
        let rules = lock(&share.rules);
        (rules.state(now()) == TempShareState::Active).then(|| Overview {
            sender: share.owner.name().to_owned(),
            files: share.files.clone(),
            needs_password: rules.needs_password(),
        })
    }

    /// Hat der Browser schon das richtige Passwort eingegeben?
    pub fn check_access(&self, link: Link, access: Option<&str>) -> PasswordCheck {
        let state = self.state();
        let gate = state
            .shares
            .get(&link)
            .and_then(|share| share.password.as_ref());
        gate.map_or(PasswordCheck::Missing, |gate| gate.check(access))
    }

    /// Zählt einen Versuch und liefert, womit das Passwort zu vergleichen ist.
    ///
    /// `Ok(None)`, wenn es gar keins gibt.
    pub fn begin_password_attempt(&self, link: Link) -> Result<Option<PasswordGate>, NotAvailable> {
        let state = self.state();
        let share = state.shares.get(&link).filter(|share| !share.is_closing);
        let share = share.ok_or(NotAvailable::NotFound)?;
        let mut rules = lock(&share.rules);
        if share.password.is_none() {
            return Ok(None);
        }
        rules.begin_password_attempt(now())?;
        Ok(share.password.clone())
    }

    pub fn password_correct(&self, link: Link) {
        if let Some(share) = self.state().shares.get(&link) {
            lock(&share.rules).password_correct(now());
        }
    }

    /// Die Plätze für Vorschauen, oder `None`, wenn es den Link nicht gibt.
    pub fn previews(&self, link: Link) -> Option<Arc<Semaphore>> {
        let state = self.state();
        state
            .shares
            .get(&link)
            .map(|share| Arc::clone(&share.previews))
    }

    /// Prüft, ob jemand die Prüfsumme dieses Teils erfahren darf.
    ///
    /// Ein Teil über das Ende hinaus käme beim Absender als kaputte Datei an.
    pub fn check_checksum(
        &self,
        link: Link,
        file: usize,
        part: Chunk,
        password: PasswordCheck,
    ) -> Result<(), NotAvailable> {
        let state = self.state();
        let share = state.shares.get(&link).ok_or(NotAvailable::NotFound)?;
        let end = part.start.checked_add(part.length);
        let size = share.files.get(file).map(|file| file.stamp.size);
        if !end.zip(size).is_some_and(|(end, size)| end <= size) {
            return Err(NotAvailable::NotFound);
        }
        lock(&share.rules).check_checksum(password)?;
        if share.has_checksums {
            Ok(())
        } else {
            Err(NotAvailable::NoChecksums)
        }
    }

    /// Fragt das Gerät. Ist es gerade weg, bekommt es die Frage, sobald es sich wieder
    /// meldet.
    pub fn request(
        self: &Arc<Self>,
        link: Link,
        file: usize,
        chunk: Chunk,
        wanted: Wanted,
    ) -> Pending<O> {
        let (answer, waiting) = oneshot::channel();
        let mut state = self.state();
        let number = state.next_number();
        // Fehlt der Tempshare, ist er beendet, und `waiting` meldet das sofort.
        if let Some(share) = state.shares.get(&link) {
            let request = Request {
                link,
                file,
                chunk,
                wanted,
                answer,
            };
            share.tell(request.message(number));
            state.requests.insert(number, request);
        }
        Pending {
            relay: Arc::clone(self),
            number,
            answer: waiting,
        }
    }

    /// Prüft, ob gerade ein Download beginnen darf, und hält einen Platz frei. Eine
    /// Vorschau bringt ihren Platz aus [`Self::previews`] mit.
    pub fn reserve(
        self: &Arc<Self>,
        link: Link,
        file: usize,
        password: PasswordCheck,
        preview: Option<OwnedSemaphorePermit>,
    ) -> Result<Slot<O>, NotAvailable> {
        let mut state = self.state();
        let share = state.shares.get(&link).filter(|share| !share.is_closing);
        let share = share.ok_or(NotAvailable::NotFound)?;
        let stamp = share.files.get(file).map(|file| file.stamp);
        lock(&share.rules).start_download(
            now(),
            password,
            // Hier zählen nur Zustand und Passwort.
            stamp.ok_or(NotAvailable::NotFound)?,
            None,
        )?;
        let running: usize = state
            .of_account(&share.owner)
            .map(|share| share.downloads)
            .sum();
        if preview.is_none() && running >= limits::DOWNLOADS {
            return Err(NotAvailable::TooManyDownloads);
        }
        let number = state.next_number();
        let share = state.shares.get_mut(&link).ok_or(NotAvailable::NotFound)?;
        if preview.is_none() {
            share.downloads += 1;
        }
        Ok(Slot {
            relay: Arc::clone(self),
            link,
            file,
            number,
            preview,
            rules: Arc::clone(&share.rules),
            ended: share.ended.clone(),
            has_started: false,
            result: DownloadResult::RecipientGone,
        })
    }
}

impl PasswordGate {
    fn check(&self, access: Option<&str>) -> PasswordCheck {
        match access {
            // Beide Werte sind Prüfsummen. Was die Dauer des Vergleichs verrät,
            // hilft nicht beim Erraten.
            Some(access) if access == self.access => PasswordCheck::Correct,
            // Ein altes Cookie ist kein falsches Passwort.
            _ => PasswordCheck::Missing,
        }
    }
}

/// Ein laufender Download. Beim Verschwinden wird sein Platz wieder frei, und das
/// Gerät erfährt, wie es ausging.
pub struct Slot<O: Owner> {
    relay: Arc<Relay<O>>,
    link: Link,
    file: usize,
    number: u64,
    /// Ohne den Platz einer Vorschau ist es ein Download.
    preview: Option<OwnedSemaphorePermit>,
    rules: Arc<Mutex<TempShare>>,
    ended: CancellationToken,
    has_started: bool,
    /// Bricht der Empfänger ab, verschwindet der Platz ohne weitere Nachricht.
    result: DownloadResult,
}

impl<O: Owner> Slot<O> {
    pub fn start(
        &self,
        password: PasswordCheck,
        file: FileStamp,
        range: Option<&str>,
    ) -> Result<Download, NotAvailable> {
        lock(&self.rules)
            .start_download(now(), password, file, range)
            .map_err(|denied| match denied {
                TempShareDenied::RangeNotSatisfiable => {
                    NotAvailable::RangeNotSatisfiable { size: file.size }
                }
                denied => denied.into(),
            })
    }

    pub const fn is_preview(&self) -> bool {
        self.preview.is_some()
    }

    /// Meldet dem Gerät, dass jemand lädt. Von Vorschauen erfährt es nichts, sonst
    /// sähe jeder Blick auf die Seite wie ein Download aus.
    pub fn announce(&mut self, range: ByteRange) {
        if self.is_preview() {
            return;
        }
        self.has_started = true;
        self.tell(ServerMessage::DownloadStarted {
            download: self.number,
            link: self.link,
            file: self.file,
            start: range.start(),
            end: range.end(),
        });
    }

    pub fn next_step(&self, download: &mut Download) -> NextStep {
        download.next_step(&lock(&self.rules))
    }

    pub fn received(
        &self,
        download: &mut Download,
        chunk: Chunk,
        file: FileStamp,
    ) -> Result<(), DownloadStopped> {
        download.received(&lock(&self.rules), chunk, file)
    }

    pub fn report_progress(&self, position: u64) {
        if !self.has_started {
            return;
        }
        self.tell(ServerMessage::DownloadProgress {
            download: self.number,
            position,
        });
    }

    pub const fn finish(&mut self, result: DownloadResult) {
        self.result = result;
    }

    pub const fn ended(&self) -> &CancellationToken {
        &self.ended
    }

    /// Fordert ein Stück an. Ist das Gerät gerade weg, bekommt es die Anforderung,
    /// sobald es sich wieder meldet.
    pub fn request(&self, chunk: Chunk) -> Pending<O> {
        self.relay
            .request(self.link, self.file, chunk, Wanted::Content)
    }

    fn tell(&self, message: ServerMessage) {
        if let Some(share) = self.relay.state().shares.get(&self.link) {
            share.tell(message);
        }
    }
}

impl<O: Owner> Drop for Slot<O> {
    fn drop(&mut self) {
        let mut state = self.relay.state();
        // Unter demselben Link kann es inzwischen einen neuen Tempshare geben.
        let share = state.shares.get_mut(&self.link);
        let Some(share) = share.filter(|share| Arc::ptr_eq(&share.rules, &self.rules)) else {
            return;
        };
        if !self.is_preview() {
            share.downloads -= 1;
        }
        if self.has_started {
            share.tell(ServerMessage::DownloadEnded {
                download: self.number,
                result: self.result,
            });
        }
    }
}

/// Eine Anforderung, auf deren Antwort jemand wartet.
pub struct Pending<O: Owner> {
    relay: Arc<Relay<O>>,
    number: u64,
    answer: oneshot::Receiver<Part>,
}

impl<O: Owner> Pending<O> {
    /// `None`, wenn der Tempshare inzwischen beendet ist.
    pub async fn part(&mut self) -> Option<Part> {
        (&mut self.answer).await.ok()
    }
}

impl<O: Owner> Drop for Pending<O> {
    fn drop(&mut self) {
        self.relay.state().requests.remove(&self.number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Alex;

    impl Owner for Alex {
        fn account(&self) -> Id {
            Id::from_u128(1)
        }

        fn name(&self) -> &str {
            "Alex"
        }
    }

    const PART: Chunk = Chunk {
        start: 0,
        length: 200,
    };

    fn files() -> Vec<OfferedFile> {
        vec![OfferedFile {
            name: "Plan.pdf".to_owned(),
            size: 200,
            modified_at: 1,
        }]
    }

    fn link() -> Link {
        ep_sync::temp_share::ShareKey::from_bytes([1; 32]).link()
    }

    fn connect(relay: &Relay<Alex>) -> Device<Alex> {
        Device {
            connection: relay.new_connection(),
            owner: Arc::new(Alex),
            sender: mpsc::unbounded_channel().0,
        }
    }

    /// Ein Tempshare, der noch `left` läuft.
    fn shared(left: Duration) -> (Arc<Relay<Alex>>, ConnectionId) {
        let relay = Arc::<Relay<Alex>>::default();
        let device = connect(&relay);
        let mut rules = TempShare::approved(now(), now(), false);
        rules.extend_approved(now(), left).unwrap();
        let result = relay.insert(&device, link(), files(), true, None, rules);
        assert!(result.is_ok());
        (relay, device.connection)
    }

    fn begin(relay: &Arc<Relay<Alex>>) -> Result<Slot<Alex>, NotAvailable> {
        relay.reserve(link(), 0, PasswordCheck::Missing, None)
    }

    #[test]
    fn a_closing_share_finishes_downloads_but_begins_none() {
        let (relay, connection) = shared(Duration::from_secs(60));
        let running = begin(&relay).unwrap();
        assert_eq!(relay.closing_until(), None);
        relay.close(connection);
        assert_eq!(relay.closing_until(), relay.open_until());
        assert_eq!(begin(&relay).err(), Some(NotAvailable::NotFound));
        assert!(relay.overview(link()).is_none());
        let attempt = relay.begin_password_attempt(link());
        assert_eq!(attempt.err(), Some(NotAvailable::NotFound));
        relay.stop_expired(connection);
        assert!(!running.ended().is_cancelled());
        assert!(relay.is_in_use(connection));

        // Nach dem letzten Byte fehlt vielleicht noch die Prüfsumme.
        let checked = relay.check_checksum(link(), 0, PART, PasswordCheck::Missing);
        assert_eq!(checked, Ok(()));
        let checksum = relay.request(link(), 0, PART, Wanted::Checksum);
        drop(running);
        assert!(relay.is_in_use(connection));
        drop(checksum);
        assert!(!relay.is_in_use(connection));
    }

    #[test]
    fn downloads_of_a_closing_share_stop_when_it_expires() {
        let (relay, connection) = shared(Duration::ZERO);
        // Begonnen hat er vor dem Ablauf.
        let ended = relay.state().shares[&link()].ended.clone();
        relay.stop_expired(connection);
        assert!(!ended.is_cancelled(), "sonst darf er fertig werden");
        relay.close(connection);
        relay.stop_expired(relay.new_connection());
        assert!(!ended.is_cancelled());
        relay.stop_expired(connection);
        assert!(ended.is_cancelled());

        // Verlängert und neu angemeldet geht er wieder.
        let hour = Duration::from_secs(60 * 60);
        relay
            .extend_approved(Id::from_u128(1), link(), hour)
            .unwrap();
        let device = connect(&relay);
        let resumed = relay.resume(&device, link(), &files(), true);
        assert!(matches!(resumed, Some(Ok(_))));
        assert_eq!(relay.closing_until(), None);
        assert!(!begin(&relay).unwrap().ended().is_cancelled());
    }
}
