//! Beweise für `cargo kani -p ep-core`. `kani::any()` steht für jeden möglichen Wert.

use super::*;

fn any_time() -> WallTime {
    WallTime::from_unix_millis(kani::any())
}

fn any_share() -> TempShare {
    TempShare {
        expires_at: any_time(),
        ended: kani::any(),
        needs_password: kani::any(),
        attempts: Attempts::none(any_time()),
    }
}

fn any_password() -> PasswordCheck {
    match kani::any::<u8>() {
        0 => PasswordCheck::Missing,
        1 => PasswordCheck::Wrong,
        _ => PasswordCheck::Correct,
    }
}

fn any_chunk() -> Chunk {
    Chunk {
        start: kani::any(),
        length: kani::any(),
    }
}

/// Ein beliebiger Aufruf, der einen laufenden Download verändern kann.
fn any_download_step(download: &mut Download, share: &TempShare) {
    match kani::any::<u8>() {
        0 => {
            download.next_step(share);
        }
        1 => {
            let file = FileStamp {
                size: kani::any(),
                modified_at: any_time(),
            };
            let _ = download.received(share, any_chunk(), file);
        }
        _ => {
            let _ = download.forwarded(any_chunk());
        }
    }
}

/// Anfang: Nach dem Beenden fordert kein Download mehr ein Stück an, egal wie
/// weit er ist, und es beginnt auch kein neuer.
#[kani::proof]
fn ended_share_requests_no_chunk() {
    let mut share = any_share();
    let mut download = Download::any();
    let mut before = download.clone();
    kani::cover!(
        matches!(before.next_step(&share), NextStep::Request(_)),
        "vorher wird noch angefordert"
    );

    share.end();

    assert!(!matches!(download.next_step(&share), NextStep::Request(_)));
    assert!(share.check_start(any_time(), any_password()) == Err(TempShareDenied::Ended));
}

/// Schritt: Ein beendeter Tempshare bleibt es nach jedem weiteren Aufruf.
/// Zusammen mit dem Anfang gilt das für beliebig viele Schritte.
#[kani::proof]
#[kani::unwind(34)]
fn ended_share_stays_ended() {
    let mut share = any_share();
    share.end();
    match kani::any::<u8>() {
        0 => share.end(),
        1 => share.password_correct(any_time()),
        2 => {
            let person = Person::from_local_login(kani::any(), &kani::any());
            let duration = Duration::from_millis(kani::any());
            assert!(share.extend(person, any_time(), duration).is_err());
        }
        _ => {
            let result = share.begin_password_attempt(any_time());
            assert!(result == Err(TempShareDenied::Ended));
        }
    }
    assert!(share.state(any_time()) == TempShareState::Ended);
}

/// Jeder Schritt hält die Zähler in der richtigen Reihenfolge und höchstens
/// 4 MiB offen. Der Beweis zum Beenden setzt genau solche Stände voraus.
#[kani::proof]
fn every_step_keeps_the_download_consistent() {
    let mut download = Download::any();
    any_download_step(&mut download, &any_share());
    assert!(download.is_consistent());
}

/// Ein neuer Download beginnt mit einem Stand, den die anderen Beweise abdecken.
#[kani::proof]
fn new_download_is_consistent() {
    let file = FileStamp {
        size: kani::any(),
        modified_at: any_time(),
    };
    assert!(Download::new(file, ByteRange::any()).is_consistent());
}

/// Ein abgebrochener Download läuft nie weiter und sieht nie fertig aus.
#[kani::proof]
fn stopped_download_stays_stopped() {
    let share = any_share();
    let mut download = Download::any();
    let first = download.next_step(&share);
    kani::assume(matches!(first, NextStep::Stop(_)));

    any_download_step(&mut download, &any_share());

    assert!(download.next_step(&any_share()) == first);
}
