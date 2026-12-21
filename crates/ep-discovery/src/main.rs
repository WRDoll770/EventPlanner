//! Versuchsprogramm für die Suche im lokalen Netz.

use std::{
    env,
    error::Error,
    fs,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use ep_core::Id;
use ep_discovery::{Announcer, Browser, Change, Follower, Identity, KeyServer, check_device};

const HELP: &str = "\
Versuch: Geräte im lokalen Netz finden und wiedererkennen

  ep-discovery melden <Schlüsseldatei> [Port]
      Meldet dieses Gerät. Fehlt die Datei, entsteht ein neuer Schlüssel.
  ep-discovery suchen [Sekunden]
      Zeigt alle Geräte im Netz und prüft ihren Schlüssel.
  ep-discovery folgen <Kennung> [Adresse:Port]
      Bleibt an einem Gerät dran, auch wenn sich seine Adresse ändert.
  ep-discovery pruefen <Kennung> <Adresse:Port>
      Prüft ein Gerät direkt, ohne Suche.";

const SEARCH_HELP: &str = "\
Möglich ist: Das andere Gerät ist aus, das Netz sperrt die Suche (oft im
Gäste-WLAN), die Firewall blockiert oder macOS erlaubt den Zugriff auf das
lokale Netz nicht (Systemeinstellungen > Datenschutz & Sicherheit > Lokales
Netzwerk). Mit „pruefen“ lässt sich eine bekannte Adresse direkt testen.";

const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_SEARCH_SECONDS: u64 = 5;
const FOLLOW_INTERVAL: Duration = Duration::from_secs(5);

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        ["melden", key_file] => announce(key_file, 0),
        ["melden", key_file, port] => parse(port, "Port").and_then(|port| announce(key_file, port)),
        ["suchen"] => search(DEFAULT_SEARCH_SECONDS),
        ["suchen", seconds] => parse(seconds, "Sekunden").and_then(search),
        ["folgen", id] => parse(id, "Kennung").and_then(|id| follow(id, None)),
        ["folgen", id, address] => {
            parse(id, "Kennung").and_then(|id| follow(id, Some(parse(address, "Adresse")?)))
        }
        ["pruefen", id, address] => {
            parse(id, "Kennung").and_then(|id| check(id, parse(address, "Adresse")?))
        }
        _ => Err(HELP.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn parse<T: std::str::FromStr<Err: Error>>(text: &str, name: &str) -> Result<T> {
    text.parse()
        .map_err(|error| format!("{name} „{text}“ ist ungültig: {error}").into())
}

fn announce(key_file: &str, port: u16) -> Result<()> {
    let identity = load_or_create_identity(Path::new(key_file))?;
    let server = KeyServer::bind((Ipv4Addr::UNSPECIFIED, port).into(), &identity)?;
    let port = server.local_addr()?.port();
    let _announcer = Announcer::start(identity.id(), port)?;
    println!("Kennung: {}", identity.id());
    println!("Port:    {port}");
    println!("Das Gerät ist jetzt im Netz zu finden. Beenden mit Strg+C.");
    server.run();
    Ok(())
}

fn search(seconds: u64) -> Result<()> {
    let browser = Browser::start()?;
    let started = Instant::now();
    let duration = Duration::from_secs(seconds);
    let mut seen = Vec::new();
    while let Some(sighting) = browser.next(duration.saturating_sub(started.elapsed())) {
        for address in &sighting.addresses {
            if seen.contains(&(sighting.id, *address)) {
                continue;
            }
            seen.push((sighting.id, *address));
            let result = match check_device(sighting.id, *address, CHECK_TIMEOUT) {
                Ok(()) => "bestätigt".to_owned(),
                Err(error) => error.to_string(),
            };
            println!(
                "{} {address} nach {:.1} s: {result}",
                sighting.id,
                started.elapsed().as_secs_f32()
            );
        }
    }
    if seen.is_empty() {
        println!("Kein Gerät gefunden.");
        println!("{}", explain_silence(&browser));
    }
    Ok(())
}

fn follow(id: Id, last_address: Option<SocketAddr>) -> Result<()> {
    let started = Instant::now();
    let report = |text: String| println!("{:7.1} s  {text}", started.elapsed().as_secs_f32());
    let mut browser = Browser::start()?;
    let mut follower = Follower::new(id, last_address);
    let mut was_reachable = None;
    let mut silence_explained = false;

    loop {
        if let Some(sighting) = browser.next(FOLLOW_INTERVAL) {
            let change = follower.observe(&sighting, |id, address| {
                check_device(id, address, CHECK_TIMEOUT)
            });
            match change {
                Change::Moved { from, to } => {
                    match from {
                        Some(from) => report(format!("Adresse gewechselt: {from} -> {to}")),
                        None => report(format!("Gefunden: {to}")),
                    }
                    was_reachable = Some(true);
                }
                Change::NotConfirmed { wrong_key: true } => {
                    report("Meldung abgelehnt: Der Schlüssel passt nicht zur Kennung.".into());
                }
                Change::OtherDevice
                | Change::Unchanged
                | Change::NotConfirmed { wrong_key: false } => {}
            }
            continue;
        }

        // Keine Neuigkeiten: nachsehen, ob das Gerät noch da ist.
        let reachable = follower
            .address()
            .is_some_and(|address| check_device(id, address, CHECK_TIMEOUT).is_ok());
        if was_reachable != Some(reachable) {
            report(if reachable {
                "Erreichbar.".into()
            } else {
                "Nicht erreichbar, die Suche läuft weiter.".into()
            });
            if !reachable && !silence_explained {
                println!("{}", explain_silence(&browser));
                silence_explained = true;
            }
            was_reachable = Some(reachable);
        }
        if !reachable {
            browser.restart()?;
        }
    }
}

fn check(id: Id, address: SocketAddr) -> Result<()> {
    check_device(id, address, CHECK_TIMEOUT)?;
    println!("{id} {address}: bestätigt");
    Ok(())
}

fn explain_silence(browser: &Browser) -> String {
    browser
        .local_problem()
        .unwrap_or_else(|| SEARCH_HELP.to_owned())
}

fn load_or_create_identity(path: &Path) -> Result<Identity> {
    match fs::read(path) {
        Ok(pkcs8) => Ok(Identity::from_pkcs8(&pkcs8)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let pkcs8 = Identity::generate_pkcs8()?;
            // `create_new` überschreibt nie einen vorhandenen Schlüssel.
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(path)?.write_all(&pkcs8)?;
            Ok(Identity::from_pkcs8(&pkcs8)?)
        }
        Err(error) => Err(error.into()),
    }
}
