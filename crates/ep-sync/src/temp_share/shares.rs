//! Was dieses Gerät gerade teilt. Ohne Netz und Uhr, damit es sich testen lässt.
//!
//! Auf der Website führt die Seite selbst Buch, in der Desktop-App die App. Von
//! dort kommt der Stand als JSON in die Oberfläche, ohne Schlüssel und Passwörter.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::Duration,
};

use ep_core::{Id, WallTime};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::lan::Wish;

use super::{DeviceMessage, DownloadResult, Link, OfferedFile, Refusal, ServerMessage, ShareKey};

/// So viele Downloads zeigt ein Tempshare höchstens, laufende immer.
const SHOWN_DOWNLOADS: usize = 8;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Share {
    /// Nur dort vorhanden, wo auch gesendet wird.
    #[serde(skip)]
    secret: Option<Secret>,
    pub link: Link,
    pub files: Vec<OfferedFile>,
    pub has_password: bool,
    /// Was der Hauptserver dazu sagt. Alles zusammen steht in [`Self::state`].
    pub status: Status,
    /// `None`, solange kein temporärer Server geantwortet hat.
    #[serde(default)]
    pub temp_server: Option<AtTempServer>,
    /// `None`, solange die Person nicht über ein anderes Gerät online teilen möchte.
    #[serde(default)]
    pub online: Option<Online>,
    /// Unter dieser Kennung kennt das andere Gerät den Wunsch.
    #[serde(skip)]
    wish: Option<Id>,
    /// Dateien, die sich nicht mehr lesen lassen, als Stellen in `files`.
    pub unreadable: BTreeSet<usize>,
    /// Der neueste steht vorn.
    pub downloads: Vec<Transfer>,
}

/// Womit sich ein Tempshare nach einem Verbindungsabbruch wieder anmelden lässt.
#[derive(Clone, PartialEq)]
struct Secret {
    key: ShareKey,
    password: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Der Server hat noch nicht geantwortet.
    Offering {
        duration: Duration,
    },
    Shared {
        #[serde(serialize_with = "write_time", deserialize_with = "read_time")]
        until: WallTime,
    },
    Over(Over),
}

/// Was der temporäre Server zu einem Tempshare gesagt hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AtTempServer {
    Shared {
        #[serde(serialize_with = "write_time", deserialize_with = "read_time")]
        until: WallTime,
    },
    /// Über den Hauptserver kann es trotzdem weitergehen.
    Over(Over),
}

/// Was die Person an dem Gerät dazu sagt, über das ein Tempshare online gehen soll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Online {
    Asked,
    Allowed,
    Declined,
}

/// Warum ein Tempshare ohne Zutun der Person vorbei ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Over {
    Refused(Refusal),
    EndedByServer,
    EndedByTempServer,
    SignedOut,
}

impl fmt::Display for Over {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) => write!(f, "{reason}."),
            Self::EndedByServer => f.write_str(
                "Der Server hat das Teilen beendet. Vielleicht fehlt dir inzwischen das Recht \
                 „Kurz teilen“.",
            ),
            Self::EndedByTempServer => {
                f.write_str("Am temporären Server wurde das Teilen beendet.")
            }
            Self::SignedOut => {
                f.write_str("Du bist nicht mehr angemeldet, darum hat der Server es beendet.")
            }
        }
    }
}

/// Ein Download aus Sicht des Absenders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    number: u64,
    /// Wer zählt die Downloads? Jeder vergibt eigene Nummern.
    way: Way,
    /// Stelle in [`Share::files`].
    pub file: usize,
    /// Bis hierhin ist die Datei beim Empfänger.
    pub position: u64,
    /// Bis hierhin will er sie haben.
    pub end: u64,
    pub state: TransferState,
}

/// Worüber ein Download läuft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Way {
    Server,
    TempServer,
    /// Ohne Umweg von der Desktop-App zum Empfänger.
    Direct,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Running,
    /// Seit dem letzten Verbindungsabbruch kam dazu nichts mehr.
    Interrupted,
    Done(DownloadResult),
}

impl Transfer {
    /// Ganze Prozent. 100 erst, wenn wirklich alles weitergereicht ist.
    pub fn percent(&self) -> u8 {
        if self.position >= self.end {
            return 100;
        }
        let percent = u128::from(self.position) * 100 / u128::from(self.end);
        u8::try_from(percent).unwrap_or(99)
    }
}

impl Share {
    pub fn new(
        key: ShareKey,
        files: Vec<OfferedFile>,
        password: Option<String>,
        duration: Duration,
    ) -> Self {
        Self {
            link: key.link(),
            files,
            has_password: password.is_some(),
            secret: Some(Secret { key, password }),
            status: Status::Offering { duration },
            temp_server: None,
            online: None,
            wish: None,
            unreadable: BTreeSet::new(),
            downloads: Vec::new(),
        }
    }

    /// Der Stand aus Sicht der Person. Es genügt, wenn einer der beiden Server
    /// zugestimmt hat, und es zählt das spätere Ende.
    pub fn state(&self) -> Status {
        match (self.status, self.temp_server) {
            (Status::Shared { until }, Some(AtTempServer::Shared { until: other })) => {
                Status::Shared {
                    until: until.max(other),
                }
            }
            (Status::Offering { .. }, Some(AtTempServer::Shared { until })) => {
                Status::Shared { until }
            }
            (status, _) => status,
        }
    }

    pub const fn is_over(&self) -> bool {
        matches!(self.status, Status::Over(_))
    }

    fn is_allowed_online(&self) -> bool {
        self.online == Some(Online::Allowed) && !self.is_over()
    }

    pub fn is_loading(&self) -> bool {
        self.downloads
            .iter()
            .any(|transfer| transfer.state == TransferState::Running)
    }

    /// Ginge beim Schließen etwas verloren?
    fn is_busy(&self, now: WallTime) -> bool {
        match self.state() {
            Status::Offering { .. } => true,
            Status::Shared { until } => now < until || self.is_loading(),
            Status::Over(_) => false,
        }
    }

    /// Meldet den Tempshare an, auch nach einem Verbindungsabbruch. Dann zählt
    /// nur die restliche Zeit, sonst begänne sie nach einem Neustart des Servers
    /// von vorn.
    fn offer(&self, now: WallTime) -> Option<DeviceMessage> {
        let Secret { key, password } = self.secret.clone()?;
        let duration_ms = match self.state() {
            Status::Offering { duration } => millis(duration),
            Status::Shared { until } => until.as_unix_millis().saturating_sub(now.as_unix_millis()),
            Status::Over(_) => return None,
        };
        Some(DeviceMessage::Offer {
            key,
            files: self.files.clone(),
            password,
            duration_ms,
            has_checksums: true,
        })
    }

    fn over(&mut self, reason: Over) {
        self.status = Status::Over(reason);
        self.interrupt(|_| true);
    }

    /// Am temporären Server geht es nicht oder nicht mehr. Hat der Hauptserver nicht
    /// zugestimmt, ist es damit ganz vorbei. Sonst tauchte bei dessen Rückkehr wieder
    /// auf, was schon beendet war.
    fn over_at_temp_server(&mut self, reason: Over) {
        if let Status::Shared { .. } = self.status {
            self.temp_server = Some(AtTempServer::Over(reason));
            self.interrupt(|way| way == Way::TempServer);
        } else if !self.is_over() {
            self.over(reason);
        }
    }

    fn interrupt(&mut self, is_affected: impl Fn(Way) -> bool) {
        for transfer in &mut self.downloads {
            if transfer.state == TransferState::Running && is_affected(transfer.way) {
                transfer.state = TransferState::Interrupted;
            }
        }
    }

    fn started(&mut self, transfer: Transfer) {
        self.downloads
            .retain(|known| (known.way, known.number) != (transfer.way, transfer.number));
        self.downloads.insert(0, transfer);
        while self.downloads.len() > SHOWN_DOWNLOADS {
            let is_old = |transfer: &Transfer| transfer.state != TransferState::Running;
            let Some(oldest) = self.downloads.iter().rposition(is_old) else {
                break;
            };
            self.downloads.remove(oldest);
        }
    }
}

fn after(time: WallTime, millis: u64) -> WallTime {
    WallTime::from_unix_millis(time.as_unix_millis().saturating_add(millis))
}

pub fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn write_time<S: Serializer>(time: &WallTime, serializer: S) -> Result<S::Ok, S::Error> {
    time.as_unix_millis().serialize(serializer)
}

fn read_time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<WallTime, D::Error> {
    u64::deserialize(deserializer).map(WallTime::from_unix_millis)
}

/// Ein Tempshare, dem der Server zugestimmt hat. Damit darf ihn dieser Rechner auch
/// selbst anbieten.
#[derive(Clone, PartialEq, Eq)]
pub struct Approved {
    pub link: Link,
    pub files: Vec<OfferedFile>,
    pub until: WallTime,
    pub password: Option<DirectPassword>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DirectPassword {
    pub password: String,
    /// Den bekommt der Browser nach dem richtigen Passwort. Beim Server gilt ein
    /// anderer, denn im lokalen Netz kann jemand mitlesen.
    pub access: [u8; 32],
}

/// Der neueste steht vorn.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Shares {
    list: Vec<Share>,
    /// Von der Person beendet, aber der Server weiß es noch nicht.
    #[serde(skip)]
    to_end: Vec<Link>,
}

impl Shares {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Alles, worauf der Server schon geantwortet hat.
    pub fn answered(&self) -> Vec<Link> {
        self.list
            .iter()
            .filter(|share| !matches!(share.state(), Status::Offering { .. }))
            .map(|share| share.link)
            .collect()
    }

    pub fn get(&self, link: Link) -> Option<&Share> {
        self.list.iter().find(|share| share.link == link)
    }

    pub fn is_busy(&self, now: WallTime) -> bool {
        self.list.iter().any(|share| share.is_busy(now))
    }

    /// Lädt gerade jemand?
    pub fn is_loading(&self) -> bool {
        self.list.iter().any(Share::is_loading)
    }

    /// Lädt gerade jemand über den temporären Server?
    pub fn is_loading_at_temp_server(&self) -> bool {
        let mut transfers = self.list.iter().flat_map(|share| &share.downloads);
        transfers.any(|transfer| {
            transfer.way == Way::TempServer && transfer.state == TransferState::Running
        })
    }

    /// Hat der Server noch etwas zu erfahren oder zu holen?
    pub fn needs_server(&self) -> bool {
        !self.to_end.is_empty() || self.list.iter().any(|share| !share.is_over())
    }

    pub fn add(&mut self, share: Share) {
        self.list.insert(0, share);
    }

    /// Nimmt ihn aus der Liste. Läuft er noch, muss es auch der Server erfahren.
    pub fn remove(&mut self, link: Link) {
        if self.get(link).is_some_and(|share| !share.is_over()) {
            self.to_end.push(link);
        }
        self.list.retain(|share| share.link != link);
    }

    /// Nachrichten für eine neue Verbindung.
    pub fn greeting(&mut self, now: WallTime) -> Vec<DeviceMessage> {
        let mut messages = self.take_ends();
        messages.extend(self.list.iter().filter_map(|share| share.offer(now)));
        messages
    }

    /// Alles, was über ein anderes Gerät zum Hauptserver darf.
    pub fn allowed_online(&self) -> Vec<Link> {
        let allowed = self.list.iter().filter(|share| share.is_allowed_online());
        allowed.map(|share| share.link).collect()
    }

    /// Darf das über ein anderes Gerät zum Hauptserver? Das Ende darf er immer erfahren.
    pub fn may_take_detour(&self, message: &DeviceMessage) -> bool {
        let link = match message {
            DeviceMessage::Offer { key, .. } => key.link(),
            DeviceMessage::Extend { link, .. } => *link,
            _ => return true,
        };
        self.get(link).is_some_and(Share::is_allowed_online)
    }

    /// Die Person möchte diesen Tempshare über ein anderes Gerät online anbieten. `id` ist
    /// neu, sonst gälte dort noch die Antwort vom letzten Mal.
    pub fn ask_online(&mut self, link: Link, id: Id) {
        if let Some(share) = self.get_mut(link)
            && !share.is_allowed_online()
        {
            share.wish = Some(id);
            share.online = Some(Online::Asked);
        }
    }

    /// Was die Person an der Brücke wissen muss, um zu entscheiden.
    ///
    /// Erreicht dieses Gerät den Hauptserver selbst, muss sie nichts Neues entscheiden.
    pub fn wishes(&self, is_direct: bool) -> Vec<Wish> {
        let shares = self.list.iter().filter(|share| !share.is_over());
        let wanted = shares.filter(|share| match share.online {
            Some(Online::Allowed) => true,
            Some(Online::Asked | Online::Declined) => !is_direct,
            None => false,
        });
        let wishes = wanted.filter_map(|share| {
            let sizes = share.files.iter().map(|file| file.size);
            Some(Wish {
                id: share.wish?,
                files: u32::try_from(share.files.len()).unwrap_or(u32::MAX),
                size: sizes.fold(0, u64::saturating_add),
            })
        });
        wishes.collect()
    }

    /// Alle Antworten von der Brücke. Was fehlt, ist noch oder wieder offen. Liefert, ob
    /// sich etwas ändert.
    pub fn answer_wishes(&mut self, answers: &BTreeMap<Id, bool>) -> bool {
        let mut has_changed = false;
        for share in &mut self.list {
            let Some(online) = &mut share.online else {
                continue;
            };
            let new = match share.wish.and_then(|wish| answers.get(&wish)) {
                Some(true) => Online::Allowed,
                Some(false) => Online::Declined,
                None => Online::Asked,
            };
            has_changed |= *online != new;
            *online = new;
        }
        has_changed
    }

    pub fn offer(&self, link: Link, now: WallTime) -> Option<DeviceMessage> {
        self.get(link)?.offer(now)
    }

    pub fn take_ends(&mut self) -> Vec<DeviceMessage> {
        let ends = self.to_end.drain(..);
        ends.map(|link| DeviceMessage::End { link }).collect()
    }

    /// Die Verbindung ist weg. Was danach weitergeht, meldet der Server.
    pub fn disconnected(&mut self) {
        for share in &mut self.list {
            share.interrupt(|way| way == Way::Server);
        }
    }

    /// Der direkte Zugang ist zu, etwa weil die Person beim Beenden schneller war.
    pub fn direct_closed(&mut self) {
        for share in &mut self.list {
            share.interrupt(|way| way == Way::Direct);
        }
    }

    /// Die Verbindung zum temporären Server ist weg, oder dieser Rechner ist es nicht
    /// mehr selbst. Zustimmung und Ende bleiben für das nächste Mal stehen.
    pub fn temp_server_disconnected(&mut self) {
        for share in &mut self.list {
            share.interrupt(|way| way == Way::TempServer);
        }
    }

    /// Der temporäre Server lässt dieses Gerät nicht mehr herein. Damit ist dort alles
    /// beendet, auch wenn er es später wieder annimmt.
    pub fn refused_by_temp_server(&mut self) {
        for share in &mut self.list {
            if let Some(AtTempServer::Shared { .. }) = share.temp_server {
                share.over_at_temp_server(Over::EndedByTempServer);
            }
        }
    }

    /// Beendet alles, auch beim Hauptserver.
    pub fn end_all(&mut self) {
        for share in self.list.iter_mut().filter(|share| !share.is_over()) {
            self.to_end.push(share.link);
            share.over(Over::EndedByTempServer);
        }
    }

    /// Angebote für den temporären Server, ohne das, was dort schon vorbei ist.
    pub fn for_temp_server(&self, now: WallTime) -> Vec<(Link, DeviceMessage)> {
        let shares = self.list.iter();
        shares
            .filter(|share| !matches!(share.temp_server, Some(AtTempServer::Over(_))))
            .filter_map(|share| Some((share.link, share.offer(now)?)))
            .collect()
    }

    /// Wartet etwas auf [`Self::approve_here`]?
    pub fn wait_for_temp_server(&self) -> bool {
        let mut shares = self.list.iter();
        shares.any(|share| !share.is_over() && share.temp_server.is_none())
    }

    /// Dieser Rechner ist selbst der temporäre Server und stimmt den eigenen
    /// Tempshares zu, wenn die Person es nach ihrem Ausweis darf.
    pub fn approve_here(&mut self, now: WallTime, may_share: bool) {
        for share in &mut self.list {
            if share.is_over() || share.temp_server.is_some() {
                continue;
            }
            if !may_share {
                share.over_at_temp_server(Over::Refused(Refusal::NotAllowed));
                continue;
            }
            let until = match share.status {
                Status::Shared { until } => until,
                Status::Offering { duration } => after(now, millis(duration)),
                Status::Over(_) => continue,
            };
            share.temp_server = Some(AtTempServer::Shared { until });
        }
    }

    /// Verlängert, während dieser Rechner der temporäre Server ist.
    pub fn extend_here(&mut self, link: Link, now: WallTime, duration: Duration) {
        if let Some(share) = self.get_mut(link)
            && let Some(AtTempServer::Shared { until }) = &mut share.temp_server
        {
            *until = after(now.max(*until), millis(duration));
        }
    }

    /// Der Server hat alles beendet, weil die Anmeldung nicht mehr gilt.
    pub fn signed_out(&mut self) {
        self.to_end.clear();
        for share in self.list.iter_mut().filter(|share| !share.is_over()) {
            share.over(Over::SignedOut);
        }
    }

    /// Diese Datei lässt sich nicht mehr lesen.
    pub fn unreadable(&mut self, link: Link, file: usize) {
        if let Some(share) = self.get_mut(link) {
            share.unreadable.insert(file);
        }
    }

    pub fn apply(&mut self, message: &ServerMessage, now: WallTime) {
        match *message {
            ServerMessage::Shared { link, remaining_ms } => {
                if let Some(share) = self.get_mut(link) {
                    let until = after(now, remaining_ms);
                    share.status = Status::Shared { until };
                }
            }
            ServerMessage::Refused { link, reason } => {
                if let Some(share) = self.get_mut(link) {
                    share.over(Over::Refused(reason));
                }
            }
            ServerMessage::Ended { link } => {
                if let Some(share) = self.get_mut(link) {
                    share.over(Over::EndedByServer);
                }
            }
            _ => self.apply_download(Way::Server, message),
        }
    }

    /// Eine Nachricht vom temporären Server.
    pub fn apply_temp_server(&mut self, message: &ServerMessage, now: WallTime) {
        match *message {
            ServerMessage::Shared { link, remaining_ms } => {
                if let Some(share) = self.get_mut(link) {
                    let until = after(now, remaining_ms);
                    share.temp_server = Some(AtTempServer::Shared { until });
                }
            }
            ServerMessage::Refused { link, reason } => {
                if let Some(share) = self.get_mut(link) {
                    share.over_at_temp_server(Over::Refused(reason));
                }
            }
            ServerMessage::Ended { link } => {
                if let Some(share) = self.get_mut(link) {
                    share.over_at_temp_server(Over::EndedByTempServer);
                }
            }
            _ => self.apply_download(Way::TempServer, message),
        }
    }

    /// Dieser Rechner reicht die Dateien selbst weiter. Zeit und Ende bestimmt auch
    /// dann der Server, darum zählen hier nur Downloads.
    pub fn apply_direct(&mut self, message: &ServerMessage) {
        self.apply_download(Way::Direct, message);
    }

    fn apply_download(&mut self, way: Way, message: &ServerMessage) {
        match *message {
            ServerMessage::DownloadStarted {
                download,
                link,
                file,
                start,
                end,
            } => {
                let share = self.get_mut(link);
                if let Some(share) = share.filter(|share| file < share.files.len()) {
                    share.started(Transfer {
                        number: download,
                        way,
                        file,
                        position: start,
                        end,
                        state: TransferState::Running,
                    });
                }
            }
            ServerMessage::DownloadProgress { download, position } => {
                if let Some(transfer) = self.transfer(way, download) {
                    transfer.position = position;
                    transfer.state = TransferState::Running;
                }
            }
            ServerMessage::DownloadEnded { download, result } => {
                if let Some(transfer) = self.transfer(way, download) {
                    transfer.state = TransferState::Done(result);
                }
            }
            // Betrifft keinen einzelnen Download.
            ServerMessage::Shared { .. }
            | ServerMessage::Refused { .. }
            | ServerMessage::Ended { .. }
            | ServerMessage::Read { .. }
            | ServerMessage::Checksum { .. }
            | ServerMessage::LocalAddress { .. }
            | ServerMessage::Closing
            | ServerMessage::Fault { .. }
            | ServerMessage::Unknown => {}
        }
    }

    /// Alles, was dieser Rechner selbst anbieten darf und das noch nicht beendet ist,
    /// auch Abgelaufenes. Es lässt sich ja verlängern.
    ///
    /// Das hat der Hauptserver erlaubt oder, mit `is_temp_server`, dieser Rechner.
    pub fn approved(&self, is_temp_server: bool) -> Vec<Approved> {
        let approved = self.list.iter().filter_map(|share| {
            let is_approved = matches!(share.status, Status::Shared { .. });
            let Status::Shared { until } = share.state() else {
                return None;
            };
            if !is_approved && !is_temp_server {
                return None;
            }
            let Secret { key, password } = share.secret.clone()?;
            Some(Approved {
                link: share.link,
                files: share.files.clone(),
                until,
                password: password.map(|password| DirectPassword {
                    access: key.local_access(&password),
                    password,
                }),
            })
        });
        approved.collect()
    }

    /// Nur was noch läuft, ändert sich durch Nachrichten des Servers.
    fn get_mut(&mut self, link: Link) -> Option<&mut Share> {
        self.list
            .iter_mut()
            .find(|share| share.link == link && !share.is_over())
    }

    fn transfer(&mut self, way: Way, number: u64) -> Option<&mut Transfer> {
        self.list
            .iter_mut()
            .filter(|share| !share.is_over())
            .flat_map(|share| &mut share.downloads)
            .find(|transfer| (transfer.way, transfer.number) == (way, number))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn at(millis: u64) -> WallTime {
        WallTime::from_unix_millis(millis)
    }

    fn shares() -> (Shares, Link) {
        let file = OfferedFile {
            name: "Plan.pdf".to_owned(),
            size: 200,
            modified_at: 1,
        };
        let key = ShareKey::from_bytes([1; 32]);
        let share = Share::new(key, vec![file], Some("geheim".to_owned()), HOUR);
        let link = share.link;
        let mut shares = Shares::default();
        shares.add(share);
        (shares, link)
    }

    fn started(link: Link, download: u64) -> ServerMessage {
        ServerMessage::DownloadStarted {
            download,
            link,
            file: 0,
            start: 0,
            end: 200,
        }
    }

    fn offered_time(shares: &mut Shares, now: u64) -> Option<u64> {
        match shares.greeting(at(now)).as_slice() {
            [
                DeviceMessage::Offer {
                    duration_ms,
                    password,
                    ..
                },
            ] => {
                assert_eq!(password.as_deref(), Some("geheim"));
                Some(*duration_ms)
            }
            _ => None,
        }
    }

    #[test]
    fn reconnecting_never_restarts_the_clock() {
        let (mut shares, link) = shares();
        assert_eq!(offered_time(&mut shares, 0), Some(3_600_000));
        // Ohne Antwort hat die Zeit noch nicht begonnen.
        assert!(shares.answered().is_empty());
        assert_eq!(offered_time(&mut shares, 500), Some(3_600_000));
        let remaining_ms = 3_600_000;
        shares.apply(&ServerMessage::Shared { link, remaining_ms }, at(1_000));
        assert_eq!(offered_time(&mut shares, 601_000), Some(3_000_000));
        // Abgelaufene bleiben angemeldet, damit sie sich verlängern lassen.
        assert_eq!(offered_time(&mut shares, u64::MAX), Some(0));
    }

    #[test]
    fn the_page_of_the_app_sees_everything_but_the_secrets() {
        let (mut shares, link) = shares();
        shares.apply(&started(link, 1), at(0));
        shares.unreadable(link, 0);
        for message in [
            ServerMessage::Shared {
                link,
                remaining_ms: 1_000,
            },
            ServerMessage::Refused {
                link,
                reason: Refusal::TooMany,
            },
        ] {
            shares.apply(&message, at(5));
            let text = serde_json::to_string(&shares).unwrap();
            let key = serde_json::to_string(&ShareKey::from_bytes([1; 32])).unwrap();
            assert!(!text.contains("geheim") && !text.contains(key.trim_matches('"')));
            let mut read: Shares = serde_json::from_str(&text).unwrap();
            let (seen, own) = (read.get(link).unwrap(), shares.get(link).unwrap());
            assert!(seen.status == own.status && seen.files == own.files);
            assert!(seen.has_password && seen.unreadable == own.unreadable);
            assert!(seen.downloads == own.downloads);
            assert_eq!(read.is_busy(at(6)), shares.is_busy(at(6)));
            // Ohne Schlüssel lässt sich damit nichts anbieten.
            assert!(read.greeting(at(6)).is_empty());
        }
    }

    #[test]
    fn only_what_would_be_lost_holds_the_page_open() {
        let (mut shares, link) = shares();
        assert!(shares.is_busy(at(0)));
        let remaining_ms = 1_000;
        shares.apply(&ServerMessage::Shared { link, remaining_ms }, at(0));
        assert!(shares.is_busy(at(999)));
        assert!(!shares.is_busy(at(1_000)));
        assert!(shares.needs_server());
        shares.apply(&started(link, 1), at(1_000));
        assert!(shares.is_busy(at(1_000)));
        shares.apply(&ServerMessage::Ended { link }, at(1_000));
        assert!(!shares.is_busy(at(0)));
        assert!(!shares.needs_server());
        assert!(!shares.is_empty());
    }

    #[test]
    fn the_server_learns_about_an_end_even_later() {
        let (mut shares, link) = shares();
        shares.remove(link);
        assert!(shares.is_empty() && shares.needs_server());
        assert!(shares.greeting(at(0)) == [DeviceMessage::End { link }]);
        assert!(!shares.needs_server());
    }

    #[test]
    fn what_the_server_ended_stays_visible_and_is_not_offered_again() {
        for (message, expected) in [
            (
                ServerMessage::Ended { link: shares().1 },
                Over::EndedByServer,
            ),
            (
                ServerMessage::Refused {
                    link: shares().1,
                    reason: Refusal::NotAllowed,
                },
                Over::Refused(Refusal::NotAllowed),
            ),
        ] {
            let (mut shares, link) = shares();
            shares.apply(&started(link, 1), at(0));
            shares.apply(&message, at(0));
            // Zu spät, der Grund bleibt stehen.
            shares.apply(&ServerMessage::Ended { link }, at(0));
            shares.signed_out();
            let share = shares.get(link).unwrap();
            assert_eq!(share.status, Status::Over(expected));
            assert!(!share.is_loading());
            assert!(shares.greeting(at(0)).is_empty());
            shares.remove(link);
            assert!(!shares.needs_server());
        }
    }

    #[test]
    fn downloads_continue_after_an_interruption() {
        let (mut shares, link) = shares();
        shares.apply(&started(link, 5), at(0));
        let state = |shares: &Shares| shares.get(link).unwrap().downloads[0];
        shares.disconnected();
        assert_eq!(state(&shares).state, TransferState::Interrupted);
        let progress = ServerMessage::DownloadProgress {
            download: 5,
            position: 199,
        };
        shares.apply(&progress, at(0));
        assert_eq!(state(&shares).state, TransferState::Running);
        assert_eq!(state(&shares).percent(), 99);
        // Nach einem Neustart zählt der Server wieder von vorn.
        shares.apply(&started(link, 5), at(0));
        assert_eq!(shares.get(link).unwrap().downloads.len(), 1);
        assert_eq!(state(&shares).percent(), 0);
    }

    #[test]
    fn direct_downloads_do_not_depend_on_the_server() {
        let (mut shares, link) = shares();
        assert!(shares.approved(false).is_empty());
        let remaining_ms = 1_000;
        shares.apply(&ServerMessage::Shared { link, remaining_ms }, at(5));
        let [approved] = shares.approved(false).try_into().ok().unwrap();
        assert!(approved.link == link && approved.until == at(1_005));
        assert!(
            approved
                .password
                .is_some_and(|one| one.password == "geheim")
        );

        // Beide zählen von vorn, gemeint sind verschiedene Downloads.
        shares.apply(&started(link, 1), at(0));
        shares.apply_direct(&started(link, 1));
        let position = 100;
        let download = 1;
        shares.apply_direct(&ServerMessage::DownloadProgress { download, position });
        let states = |shares: &Shares| -> Vec<_> {
            let downloads = &shares.get(link).unwrap().downloads;
            downloads
                .iter()
                .map(|one| (one.state, one.position))
                .collect()
        };
        let (running, interrupted) = (TransferState::Running, TransferState::Interrupted);
        assert_eq!(states(&shares), [(running, 100), (running, 0)]);
        shares.disconnected();
        assert_eq!(states(&shares), [(running, 100), (interrupted, 0)]);
        assert!(shares.is_loading());
        // Über Zeit und Ende entscheidet nur der Server.
        for message in [
            ServerMessage::Ended { link },
            ServerMessage::Shared {
                link,
                remaining_ms: 9,
            },
        ] {
            shares.apply_direct(&message);
        }
        assert_eq!(shares.approved(false).len(), 1);
        shares.direct_closed();
        assert!(!shares.is_loading());
        shares.apply(&ServerMessage::Ended { link }, at(0));
        assert!(shares.approved(false).is_empty());
    }

    const NOW: WallTime = WallTime::from_unix_millis(1_000);

    fn shared(link: Link, remaining_ms: u64) -> ServerMessage {
        ServerMessage::Shared { link, remaining_ms }
    }

    #[test]
    fn either_server_is_enough_and_the_later_end_counts() {
        let (mut shares, link) = shares();
        let state = |shares: &Shares| shares.get(link).unwrap().state();
        assert_eq!(shares.for_temp_server(NOW).len(), 1);
        shares.apply_temp_server(&shared(link, 600), NOW);
        assert_eq!(state(&shares), Status::Shared { until: at(1_600) });
        assert!(shares.answered() == [link]);
        // Der Hauptserver bekommt nur die restliche Zeit.
        assert_eq!(offered_time(&mut shares, 1_100), Some(500));
        shares.apply(&shared(link, 100), at(1_100));
        assert_eq!(state(&shares), Status::Shared { until: at(1_600) });
        shares.apply(&shared(link, 900), at(1_100));
        assert_eq!(state(&shares), Status::Shared { until: at(2_000) });
        // Der temporäre Server verschwindet, der andere Weg bleibt.
        shares.temp_server_disconnected();
        assert_eq!(state(&shares), Status::Shared { until: at(2_000) });
    }

    #[test]
    fn an_end_at_the_temp_server_leaves_only_what_the_main_server_approved() {
        let ends: [fn(&mut Shares, Link); 3] = [
            |shares, link| shares.apply_temp_server(&ServerMessage::Ended { link }, NOW),
            |shares, link| {
                let reason = Refusal::TooMany;
                shares.apply_temp_server(&ServerMessage::Refused { link, reason }, NOW);
            },
            |shares, _| shares.refused_by_temp_server(),
        ];
        for end in ends {
            let (mut only_here, link) = shares();
            only_here.apply_temp_server(&shared(link, 600), NOW);
            let mut both = only_here.clone();
            end(&mut only_here, link);
            assert!(only_here.get(link).unwrap().is_over());
            // Auch der Hauptserver bekommt es später nicht mehr.
            assert!(only_here.greeting(NOW).is_empty());

            both.apply(&shared(link, 500), NOW);
            end(&mut both, link);
            let share = both.get(link).unwrap();
            assert_eq!(share.state(), Status::Shared { until: at(1_500) });
            assert!(matches!(share.temp_server, Some(AtTempServer::Over(_))));
            assert!(both.for_temp_server(NOW).is_empty());
            assert_eq!(both.greeting(NOW).len(), 1);
        }
    }

    #[test]
    fn what_the_temp_server_never_took_survives_its_refusal() {
        let (mut shares, link) = shares();
        shares.refused_by_temp_server();
        assert!(!shares.get(link).unwrap().is_over());
    }

    #[test]
    fn an_end_at_the_main_server_ends_it_everywhere() {
        let (mut shares, link) = shares();
        shares.apply_temp_server(&shared(link, 600), NOW);
        let reason = Refusal::NotAllowed;
        shares.apply(&ServerMessage::Refused { link, reason }, NOW);
        assert!(shares.for_temp_server(NOW).is_empty());
        assert!(shares.approved(true).is_empty());
        // Eine späte Zustimmung ändert daran nichts mehr.
        shares.apply_temp_server(&shared(link, 600), NOW);
        assert!(shares.get(link).unwrap().is_over());
    }

    #[test]
    fn the_temp_server_approves_its_own_shares_only_with_the_permission() {
        let (mut allowed, link) = shares();
        assert!(allowed.wait_for_temp_server());
        allowed.approve_here(NOW, true);
        assert!(!allowed.wait_for_temp_server());
        assert_eq!(allowed.approved(true)[0].until, at(3_601_000));
        // Ist er es nicht mehr, zählt nur der Hauptserver.
        assert!(allowed.approved(false).is_empty());
        allowed.extend_here(link, NOW, HOUR);
        assert_eq!(allowed.approved(true)[0].until, at(7_201_000));
        // Nach dem Ablauf zählt die Zeit ab jetzt.
        allowed.extend_here(link, at(9_000_000), HOUR);
        assert_eq!(allowed.approved(true)[0].until, at(12_600_000));

        let (mut denied, link) = shares();
        denied.approve_here(NOW, false);
        let refused = Status::Over(Over::Refused(Refusal::NotAllowed));
        assert_eq!(denied.get(link).unwrap().state(), refused);
        assert!(denied.approved(true).is_empty());

        // Was der Hauptserver schon erlaubt hat, läuft weiter.
        let (mut before, link) = shares();
        before.apply(&shared(link, 500), NOW);
        before.approve_here(NOW, false);
        assert_eq!(before.approved(true).len(), 1);
        assert!(!before.wait_for_temp_server());
    }

    #[test]
    fn ending_everything_also_reaches_the_main_server() {
        let (mut shares, link) = shares();
        shares.apply(&shared(link, 500), NOW);
        shares.apply_temp_server(&shared(link, 500), NOW);
        shares.apply_temp_server(&started(link, 1), NOW);
        shares.end_all();
        let share = shares.get(link).unwrap();
        assert_eq!(share.state(), Status::Over(Over::EndedByTempServer));
        assert!(!share.is_loading());
        assert!(shares.greeting(NOW) == [DeviceMessage::End { link }]);
        shares.end_all();
        assert!(shares.greeting(NOW).is_empty());
    }

    #[test]
    fn only_what_the_other_person_allowed_takes_the_detour() {
        let (mut shares, link) = shares();
        let offer = shares.offer(link, NOW).unwrap();
        let answers = |id, allowed| BTreeMap::from([(Id::from_u128(id), allowed)]);
        // Ungefragt bekommt dort niemand etwas zu sehen.
        assert!(shares.wishes(false).is_empty());
        assert!(!shares.answer_wishes(&answers(1, true)));
        assert!(!shares.may_take_detour(&offer));

        shares.ask_online(link, Id::from_u128(1));
        let wish = Wish {
            id: Id::from_u128(1),
            files: 1,
            size: 200,
        };
        assert_eq!(shares.wishes(false), [wish]);
        // Mit eigenem Internet muss dort niemand mehr entscheiden.
        assert!(shares.wishes(true).is_empty());
        assert!(!shares.may_take_detour(&offer));
        assert!(shares.answer_wishes(&answers(1, false)));
        assert!(shares.allowed_online().is_empty());

        // Ein neuer Versuch ist eine neue Frage. Das alte Nein gilt dafür nicht.
        shares.ask_online(link, Id::from_u128(2));
        shares.answer_wishes(&answers(1, false));
        assert_eq!(shares.get(link).unwrap().online, Some(Online::Asked));
        assert!(shares.answer_wishes(&answers(2, true)));
        assert!(!shares.answer_wishes(&answers(2, true)));
        assert!(shares.allowed_online() == [link]);
        assert!(shares.may_take_detour(&offer));
        assert_eq!(shares.wishes(true).len(), 1);
        // Nach einem Ja gibt es nichts mehr zu fragen.
        shares.ask_online(link, Id::from_u128(3));
        assert!(shares.allowed_online() == [link]);

        // Entscheidet jetzt jemand anderes, ist es wieder offen.
        assert!(shares.answer_wishes(&BTreeMap::new()));
        assert!(!shares.may_take_detour(&offer));
        assert!(shares.may_take_detour(&DeviceMessage::End { link }));
        shares.end_all();
        assert!(shares.wishes(false).is_empty());
    }

    #[test]
    fn old_downloads_make_room_but_running_ones_stay() {
        let (mut shares, link) = shares();
        for download in 0..20 {
            shares.apply(&started(link, download), at(0));
            if download != 3 {
                let result = DownloadResult::Finished;
                shares.apply(&ServerMessage::DownloadEnded { download, result }, at(0));
            }
        }
        let downloads = &shares.get(link).unwrap().downloads;
        assert_eq!(downloads.len(), SHOWN_DOWNLOADS);
        assert_eq!(downloads[0].number, 19);
        assert!(shares.get(link).unwrap().is_loading());
    }

    #[test]
    fn empty_files_are_complete_at_once() {
        let transfer = Transfer {
            number: 1,
            way: Way::Server,
            file: 0,
            position: 0,
            end: 0,
            state: TransferState::Running,
        };
        assert_eq!(transfer.percent(), 100);
    }

    #[test]
    fn unknown_files_and_links_change_nothing() {
        let (mut shares, link) = shares();
        let before = shares.clone();
        shares.apply(
            &ServerMessage::DownloadStarted {
                download: 1,
                link,
                file: 1,
                start: 0,
                end: 1,
            },
            at(0),
        );
        let foreign = ShareKey::from_bytes([2; 32]).link();
        shares.apply(&started(foreign, 1), at(0));
        shares.apply(&ServerMessage::Ended { link: foreign }, at(0));
        assert!(shares == before);
    }
}
