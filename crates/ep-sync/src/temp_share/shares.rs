//! Was dieses Gerät gerade teilt. Ohne Netz und Uhr, damit es sich testen lässt.
//!
//! Auf der Website führt die Seite selbst Buch, in der Desktop-App die App. Von
//! dort kommt der Stand als JSON in die Oberfläche, ohne Schlüssel und Passwörter.

use std::{collections::BTreeSet, fmt, time::Duration};

use ep_core::WallTime;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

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
    pub status: Status,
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

/// Warum ein Tempshare ohne Zutun der Person vorbei ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Over {
    Refused(Refusal),
    EndedByServer,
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
    /// Zählt der Server oder dieser Rechner? Beide vergeben eigene Nummern.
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
            unreadable: BTreeSet::new(),
            downloads: Vec::new(),
        }
    }

    pub const fn is_over(&self) -> bool {
        matches!(self.status, Status::Over(_))
    }

    pub fn is_loading(&self) -> bool {
        self.downloads
            .iter()
            .any(|transfer| transfer.state == TransferState::Running)
    }

    /// Ginge beim Schließen etwas verloren?
    fn is_busy(&self, now: WallTime) -> bool {
        match self.status {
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
        let duration_ms = match self.status {
            Status::Offering { duration } => millis(duration),
            Status::Shared { until } => until.as_unix_millis().saturating_sub(now.as_unix_millis()),
            Status::Over(_) => return None,
        };
        Some(DeviceMessage::Offer {
            key,
            files: self.files.clone(),
            password,
            duration_ms,
        })
    }

    fn over(&mut self, reason: Over) {
        self.status = Status::Over(reason);
        self.interrupt(|_| true);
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
            .filter(|share| !matches!(share.status, Status::Offering { .. }))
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
                    let until = now.as_unix_millis().saturating_add(remaining_ms);
                    share.status = Status::Shared {
                        until: WallTime::from_unix_millis(until),
                    };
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
            | ServerMessage::Fault { .. }
            | ServerMessage::Unknown => {}
        }
    }

    /// Alles, was der Server erlaubt hat und das noch nicht beendet ist, auch
    /// Abgelaufenes. Es lässt sich ja verlängern.
    pub fn approved(&self) -> Vec<Approved> {
        let approved = self.list.iter().filter_map(|share| {
            let Status::Shared { until } = share.status else {
                return None;
            };
            let Secret { key, password } = share.secret.clone()?;
            Some(Approved {
                link: share.link,
                files: share.files.clone(),
                until,
                password: password.map(|password| DirectPassword {
                    access: key.derive(&format!("direct access {password}")),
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
        assert!(shares.approved().is_empty());
        let remaining_ms = 1_000;
        shares.apply(&ServerMessage::Shared { link, remaining_ms }, at(5));
        let [approved] = shares.approved().try_into().ok().unwrap();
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
        assert_eq!(shares.approved().len(), 1);
        shares.direct_closed();
        assert!(!shares.is_loading());
        shares.apply(&ServerMessage::Ended { link }, at(0));
        assert!(shares.approved().is_empty());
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
