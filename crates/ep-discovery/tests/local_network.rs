//! Suche über das echte Netz dieses Rechners.
//!
//! Der Test braucht Multicast. Das fehlt in manchen Containern und Netzen,
//! darum läuft er nur auf Wunsch:
//!
//! ```sh
//! cargo test -p ep-discovery -- --ignored --nocapture
//! ```

use std::{
    net::Ipv4Addr,
    thread,
    time::{Duration, Instant},
};

use ep_discovery::{Announcer, Browser, Change, Follower, Identity, KeyServer, check_device};

const LIMIT: Duration = Duration::from_secs(30);

fn new_identity() -> Identity {
    Identity::from_pkcs8(&Identity::generate_pkcs8().unwrap()).unwrap()
}

fn start_server(identity: &Identity) -> u16 {
    let server = KeyServer::bind((Ipv4Addr::UNSPECIFIED, 0).into(), identity).unwrap();
    let port = server.local_addr().unwrap().port();
    thread::spawn(move || server.run());
    port
}

/// Wartet auf eine Meldung zu diesem Gerät, die `wanted` bewirkt.
fn wait_for(browser: &Browser, follower: &mut Follower, wanted: impl Fn(Change) -> bool) {
    let started = Instant::now();
    while let Some(sighting) = browser.next(LIMIT.saturating_sub(started.elapsed())) {
        let change = follower.observe(&sighting, |id, address| {
            check_device(id, address, Duration::from_secs(2))
        });
        if wanted(change) {
            println!("{change:?} nach {:?}", started.elapsed());
            return;
        }
    }
    panic!(
        "nichts Passendes gefunden, Problem auf diesem Gerät: {:?}",
        browser.local_problem()
    );
}

#[test]
#[ignore = "braucht ein Netz mit Multicast"]
fn finds_real_device_and_rejects_copied_id() {
    let device = new_identity();
    let browser = Browser::start().unwrap();
    let mut follower = Follower::new(device.id(), None);

    // Zuerst ist nur der Betrüger da: gleiche Kennung, anderer Schlüssel.
    let fake_port = start_server(&new_identity());
    let _fake = Announcer::start(device.id(), fake_port).unwrap();
    wait_for(&browser, &mut follower, |change| {
        change == Change::NotConfirmed { wrong_key: true }
    });
    assert_eq!(follower.address(), None);

    // Das echte Gerät wird trotzdem gefunden.
    let port = start_server(&device);
    let announcer = Announcer::start(device.id(), port).unwrap();
    wait_for(&browser, &mut follower, |change| {
        matches!(change, Change::Moved { from: None, .. })
    });
    assert_eq!(follower.address().unwrap().port(), port);
    drop(announcer);
}
