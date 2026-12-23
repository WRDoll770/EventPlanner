use std::collections::VecDeque;

use proptest::prelude::*;

use super::*;
use crate::{Account, Id, InitialSetup, PermissionSet};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const START: u64 = 1_000_000;
const HOUR: u64 = 60 * 60 * 1000;
const ADMIN: Id = Id::from_u128(1);
const USER: Id = Id::from_u128(2);

fn at(millis: u64) -> WallTime {
    WallTime::from_unix_millis(START + millis)
}

fn person(id: Id, permissions: PermissionSet) -> Person {
    let mut setup = InitialSetup::open();
    setup.complete(ADMIN).unwrap();
    Person::from_local_login(Account::new(id, permissions), &setup)
}

fn share_with(needs_password: bool) -> TempShare {
    let admin = person(ADMIN, PermissionSet::EMPTY);
    TempShare::new(admin, at(0), TempShare::DEFAULT_DURATION, needs_password).unwrap()
}

const fn file(size: u64) -> FileStamp {
    FileStamp {
        size,
        modified_at: WallTime::from_unix_millis(5),
    }
}

fn start(share: &TempShare, size: u64, range: Option<&str>) -> Result<Download, TempShareDenied> {
    share.start_download(at(0), PasswordCheck::Missing, file(size), range)
}

fn request(download: &mut Download, share: &TempShare) -> Chunk {
    match download.next_step(share) {
        NextStep::Request(chunk) => chunk,
        other => panic!("kein Stück angefordert: {other:?}"),
    }
}

/// Bereich und ob die Antwort nur ein Teil ist.
fn range(header: &str, size: u64) -> Result<(u64, u64, bool), TempShareDenied> {
    let range = start(&share_with(false), size, Some(header))?.range();
    Ok((range.start(), range.end(), range.is_partial()))
}

#[test]
fn only_the_own_permission_or_an_admin_allows_sharing() {
    let create = |person| {
        TempShare::new(person, at(0), TempShare::DEFAULT_DURATION, false).map(|share| {
            assert_eq!(share.state(at(0)), TempShareState::Active);
        })
    };
    let own = [Permission::ShareTemporarily].into_iter().collect();
    let others = Permission::ALL
        .into_iter()
        .filter(|permission| *permission != Permission::ShareTemporarily)
        .collect();

    assert_eq!(create(person(ADMIN, PermissionSet::EMPTY)), Ok(()));
    assert_eq!(create(person(USER, own)), Ok(()));
    for permissions in [PermissionSet::EMPTY, others] {
        assert_eq!(
            create(person(USER, permissions)),
            Err(Denied::MissingPermission(Permission::ShareTemporarily))
        );
    }
}

#[test]
fn share_expires_exactly_at_its_time() {
    let share = share_with(false);
    assert_eq!(share.expires_at(), at(HOUR));
    for (time, state, result) in [
        (0, TempShareState::Active, Ok(())),
        (HOUR - 1, TempShareState::Active, Ok(())),
        (HOUR, TempShareState::Expired, Err(TempShareDenied::Expired)),
        (
            HOUR + 1,
            TempShareState::Expired,
            Err(TempShareDenied::Expired),
        ),
    ] {
        assert_eq!(share.state(at(time)), state);
        let download = share.start_download(at(time), PasswordCheck::Missing, file(1), None);
        assert_eq!(download.map(|_| ()), result);
    }
}

#[test]
fn ended_share_stays_ended_before_and_after_its_time() {
    let mut share = share_with(false);
    share.end();
    for time in [0, HOUR, HOUR + 1] {
        assert_eq!(share.state(at(time)), TempShareState::Ended);
        let download = share.start_download(at(time), PasswordCheck::Missing, file(1), None);
        assert_eq!(download, Err(TempShareDenied::Ended));
    }
}

#[test]
fn extending_works_before_and_after_expiry() {
    let admin = person(ADMIN, PermissionSet::EMPTY);
    let quarter = Duration::from_millis(HOUR / 4);
    for (time, end) in [
        (0, HOUR + HOUR / 4),
        (HOUR - 1, HOUR + HOUR / 4),
        (HOUR, HOUR + HOUR / 4),
        // Nach dem Ablauf zählt die neue Zeit ab jetzt.
        (3 * HOUR, 3 * HOUR + HOUR / 4),
    ] {
        let mut share = share_with(false);
        assert_eq!(share.extend(admin, at(time), quarter), Ok(()));
        assert_eq!(share.expires_at(), at(end));
        let download = |time| share.start_download(at(time), PasswordCheck::Missing, file(1), None);
        assert!(download(time).is_ok());
        assert_eq!(download(end), Err(TempShareDenied::Expired));
    }
}

#[test]
fn extending_needs_the_permission_and_a_share_that_is_not_ended() {
    let duration = TempShare::DEFAULT_DURATION;
    let own = [Permission::ShareTemporarily].into_iter().collect();
    let mut share = share_with(false);
    assert_eq!(
        share.extend(person(USER, PermissionSet::EMPTY), at(0), duration),
        Err(NotExtended::Denied(Denied::MissingPermission(
            Permission::ShareTemporarily
        )))
    );
    assert_eq!(share.expires_at(), at(HOUR));
    assert_eq!(share.extend(person(USER, own), at(0), duration), Ok(()));
    assert_eq!(
        share.extend(person(USER, own), at(0), Duration::MAX),
        Ok(())
    );

    share.end();
    assert_eq!(
        share.extend(person(USER, own), at(0), duration),
        Err(NotExtended::Ended)
    );
    assert_eq!(share.state(at(0)), TempShareState::Ended);
}

#[test]
fn very_long_duration_does_not_overflow() {
    let admin = person(ADMIN, PermissionSet::EMPTY);
    let share = TempShare::new(admin, at(0), Duration::MAX, false).unwrap();
    assert_eq!(share.state(at(1000 * HOUR)), TempShareState::Active);
}

#[test]
fn running_download_finishes_after_expiry() {
    // `next_step` bekommt keine Uhrzeit, der Ablauf kann also nichts abbrechen.
    let share = share_with(false);
    let mut download = share
        .start_download(at(HOUR - 1), PasswordCheck::Missing, file(3), None)
        .unwrap();
    assert_eq!(share.state(at(HOUR)), TempShareState::Expired);
    let chunk = request(&mut download, &share);
    download.received(&share, chunk, file(3)).unwrap();
    download.forwarded(chunk).unwrap();
    assert_eq!(download.next_step(&share), NextStep::Finished);
}

#[test]
fn ending_stops_running_downloads() {
    let mut share = share_with(false);
    let mut fresh = start(&share, 10 * MIB, None).unwrap();
    let mut waiting = fresh.clone();
    let chunk = request(&mut waiting, &share);
    let mut done = start(&share, 0, None).unwrap();
    share.end();

    let stopped = DownloadStopped::ShareEnded;
    assert_eq!(fresh.next_step(&share), NextStep::Stop(stopped));
    // Auch ein Stück, das schon unterwegs war, geht nicht mehr weiter.
    assert_eq!(
        waiting.received(&share, chunk, file(10 * MIB)),
        Err(stopped)
    );
    assert_eq!(waiting.next_step(&share), NextStep::Stop(stopped));
    // Was schon ganz angekommen ist, bleibt fertig.
    assert_eq!(done.next_step(&share), NextStep::Finished);
}

#[test]
fn password_is_needed_only_when_set() {
    for (needs_password, password, result) in [
        (false, PasswordCheck::Missing, Ok(())),
        (true, PasswordCheck::Correct, Ok(())),
        (
            true,
            PasswordCheck::Missing,
            Err(TempShareDenied::PasswordRequired),
        ),
        (
            true,
            PasswordCheck::Wrong,
            Err(TempShareDenied::WrongPassword),
        ),
    ] {
        let share = share_with(needs_password);
        assert_eq!(share.needs_password(), needs_password);
        let download = share.start_download(at(0), password, file(1), None);
        assert_eq!(download.map(|_| ()), result);
    }
}

#[test]
fn checksums_stay_available_until_the_end() {
    // Ob die Zeit um ist, fragt diese Regel gar nicht.
    let mut share = share_with(false);
    assert_eq!(share.check_checksum(PasswordCheck::Missing), Ok(()));
    share.end();
    let ended = share.check_checksum(PasswordCheck::Missing);
    assert_eq!(ended, Err(TempShareDenied::Ended));

    let share = share_with(true);
    assert_eq!(share.check_checksum(PasswordCheck::Correct), Ok(()));
    let missing = share.check_checksum(PasswordCheck::Missing);
    assert_eq!(missing, Err(TempShareDenied::PasswordRequired));
    let wrong = share.check_checksum(PasswordCheck::Wrong);
    assert_eq!(wrong, Err(TempShareDenied::WrongPassword));
}

#[test]
fn password_attempts_are_slowed_down() {
    let mut share = share_with(true);
    for _ in 0..5 {
        assert_eq!(share.begin_password_attempt(at(0)), Ok(()));
    }
    let wait = Err(TempShareDenied::MustWait(MustWait(Duration::from_secs(5))));
    assert_eq!(share.begin_password_attempt(at(0)), wait);
    assert_eq!(share.begin_password_attempt(at(5000)), Ok(()));

    share.password_correct(at(5000));
    for _ in 0..5 {
        assert_eq!(share.begin_password_attempt(at(5000)), Ok(()));
    }
    assert_eq!(share.begin_password_attempt(at(5000)), wait);
}

#[test]
fn no_password_attempt_after_expiry_or_end() {
    let mut share = share_with(true);
    assert_eq!(
        share.begin_password_attempt(at(HOUR)),
        Err(TempShareDenied::Expired)
    );
    share.end();
    assert_eq!(
        share.begin_password_attempt(at(0)),
        Err(TempShareDenied::Ended)
    );
}

#[test]
fn valid_ranges_are_cut_to_the_file() {
    for (header, expected) in [
        ("bytes=0-0", (0, 1)),
        ("bytes=2-5", (2, 6)),
        ("bytes=9-", (9, 10)),
        ("bytes=5-99", (5, 10)),
        ("bytes=5-99999999999999999999999", (5, 10)),
        ("bytes=-3", (7, 10)),
        ("bytes=-99", (0, 10)),
        ("Bytes= 2-5 ", (2, 6)),
    ] {
        let (start, end) = expected;
        assert_eq!(range(header, 10), Ok((start, end, true)), "{header}");
    }
    let header = format!("bytes={}-", 5 * GIB);
    assert_eq!(range(&header, 6 * GIB), Ok((5 * GIB, 6 * GIB, true)));
    let header = format!("bytes=0-{}", u64::MAX);
    assert_eq!(range(&header, u64::MAX), Ok((0, u64::MAX, true)));
}

#[test]
fn ranges_outside_the_file_are_refused() {
    for (header, size) in [
        ("bytes=10-", 10),
        ("bytes=10-20", 10),
        ("bytes=99999999999999999999999-", 10),
        ("bytes=-0", 10),
        ("bytes=0-", 0),
        ("bytes=0-0", 0),
    ] {
        assert_eq!(
            range(header, size),
            Err(TempShareDenied::RangeNotSatisfiable),
            "{header}"
        );
    }
}

#[test]
fn unusable_headers_give_the_whole_file() {
    for header in [
        "",
        "bytes",
        "bytes=",
        "bytes=-",
        "bytes=5-2",
        "bytes=a-b",
        "bytes=+1-2",
        "bytes=1-2x",
        "bytes=0-1,4-5",
        "bytes=--5",
        "lines=0-1",
    ] {
        assert_eq!(range(header, 10), Ok((0, 10, false)), "{header}");
    }
    assert_eq!(range("bytes=-5", 0), Ok((0, 0, false)));
    let whole = start(&share_with(false), 10, None).unwrap().range();
    assert_eq!(
        (whole.start(), whole.end(), whole.is_partial()),
        (0, 10, false)
    );
}

#[test]
fn at_most_four_chunks_are_pending() {
    let share = share_with(false);
    let size = 5 * MIB + 1;
    let mut download = start(&share, size, None).unwrap();
    let chunks: Vec<_> = (0..4).map(|_| request(&mut download, &share)).collect();
    assert_eq!(download.next_step(&share), NextStep::Wait);

    // Ankommen allein genügt nicht, erst das Abnehmen schafft Platz.
    for chunk in &chunks {
        download.received(&share, *chunk, file(size)).unwrap();
    }
    assert_eq!(download.next_step(&share), NextStep::Wait);
    download.forwarded(chunks[0]).unwrap();
    assert_eq!(request(&mut download, &share).start, 4 * MIB);
    assert_eq!(download.next_step(&share), NextStep::Wait);
    download.forwarded(chunks[1]).unwrap();
    let last = request(&mut download, &share);
    assert_eq!((last.start, last.length), (5 * MIB, 1));
    assert_eq!(download.next_step(&share), NextStep::Wait);
}

#[test]
fn changed_file_stops_the_download() {
    let original = file(2 * MIB);
    for changed in [
        FileStamp {
            size: original.size + 1,
            ..original
        },
        FileStamp {
            modified_at: WallTime::from_unix_millis(6),
            ..original
        },
    ] {
        let share = share_with(false);
        let mut download = start(&share, original.size, None).unwrap();
        let first = request(&mut download, &share);
        let second = request(&mut download, &share);
        download.received(&share, first, original).unwrap();

        let stopped = DownloadStopped::FileChanged;
        assert_eq!(download.received(&share, second, changed), Err(stopped));
        // Auch wenn die Datei wieder aussieht wie vorher, bleibt es dabei.
        assert_eq!(download.received(&share, second, original), Err(stopped));
        assert_eq!(download.forwarded(first), Err(stopped));
        assert_eq!(download.next_step(&share), NextStep::Stop(stopped));
    }
}

#[test]
fn unexpected_chunks_stop_the_download() {
    let share = share_with(false);
    let size = 3 * MIB;
    let mut waiting = start(&share, size, None).unwrap();
    let first = request(&mut waiting, &share);
    let second = request(&mut waiting, &share);
    let short = Chunk {
        length: first.length - 1,
        ..first
    };
    let stopped = Err(DownloadStopped::UnexpectedChunk);
    for wrong in [second, short] {
        let mut download = waiting.clone();
        assert_eq!(download.received(&share, wrong, file(size)), stopped);
        assert_eq!(
            download.next_step(&share),
            NextStep::Stop(DownloadStopped::UnexpectedChunk)
        );
    }

    // Nicht angefordert, doppelt oder ungeprüft weitergereicht.
    let mut download = start(&share, size, None).unwrap();
    assert_eq!(download.received(&share, first, file(size)), stopped);
    let mut download = waiting.clone();
    download.received(&share, first, file(size)).unwrap();
    assert_eq!(download.received(&share, first, file(size)), stopped);
    assert_eq!(waiting.forwarded(first), stopped);
}

#[test]
fn reasons_are_readable() {
    let wait = TempShareDenied::MustWait(MustWait(Duration::from_secs(5)));
    assert_eq!(
        wait.to_string(),
        "Zu viele Fehlversuche. Bitte warte 5 Sekunden"
    );
    assert_eq!(
        TempShareDenied::Expired.to_string(),
        "Dieser Link ist abgelaufen"
    );
    assert_eq!(
        DownloadStopped::FileChanged.to_string(),
        "Die Datei wurde während des Downloads geändert"
    );
}

/// Dateigröße und Anfang des Bereichs: leer, klein, um 1 MiB herum, über 4 GiB
/// und am oberen Ende von `u64`. Der Bereich ist höchstens 5 GiB lang.
fn file_and_start() -> impl Strategy<Value = (u64, u64)> {
    let size = prop_oneof![
        Just(0),
        1..10_u64,
        MIB - 2..MIB + 3,
        0..20 * MIB,
        4 * GIB..5 * GIB,
        u64::MAX - 3..=u64::MAX,
    ];
    (size, 0..=5 * GIB).prop_map(|(size, length)| (size, size.saturating_sub(length)))
}

proptest! {
    /// Die Stücke ergeben zusammen genau den Bereich, ohne Lücke und ohne
    /// Überschneidung, egal wie schnell der Empfänger ist.
    #[test]
    fn chunks_cover_exactly_the_range(
        (size, first) in file_and_start(),
        cut in 0..3 * MIB,
        eager in proptest::collection::vec(any::<bool>(), 1..20),
    ) {
        let share = share_with(false);
        let last = size.saturating_sub(1).saturating_sub(cut).max(first);
        let header = (first < size).then(|| format!("bytes={first}-{last}"));
        let end = if first < size { last + 1 } else { size };
        let mut download = start(&share, size, header.as_deref()).unwrap();

        let mut pending = VecDeque::new();
        let mut covered = first;
        let mut eager = eager.into_iter().cycle();
        loop {
            match download.next_step(&share) {
                NextStep::Request(chunk) => {
                    prop_assert_eq!(chunk.start, covered);
                    prop_assert!((1..=MIB).contains(&chunk.length));
                    covered += chunk.length;
                    pending.push_back(chunk);
                    let open: u64 = pending.iter().map(|chunk| chunk.length).sum();
                    prop_assert!(open <= 4 * MIB);
                    if !eager.next().unwrap() {
                        continue;
                    }
                }
                NextStep::Wait => {}
                NextStep::Finished => break,
                NextStep::Stop(reason) => panic!("abgebrochen: {reason}"),
            }
            let chunk = pending.pop_front().unwrap();
            download.received(&share, chunk, file(size)).unwrap();
            download.forwarded(chunk).unwrap();
        }
        prop_assert_eq!(covered, end);
        prop_assert!(pending.is_empty());
    }
}
