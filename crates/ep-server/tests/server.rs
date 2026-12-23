//! Prüft den Server von außen: über das Netz und als eigenen Prozess.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    process::{Child, ChildStdout, Command, Output, Stdio},
    time::Duration,
};

use axum::{Router, routing::get};
use ep_server::{
    Copier, HealthError, OidcSettings, SetupCode, backup::BackupStatus, query_health, router, serve,
};
use ep_store::{FileLimits, FileStore, Store};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};

/// Großzügig, weil Rechner in der Prüfung langsam sein können.
const PATIENCE: Duration = Duration::from_secs(20);

struct Running {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

async fn start(router: Router, grace: Duration) -> Running {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let shutdown = async {
        let _ = stopped.await;
    };
    let task = tokio::spawn(serve(listener, router, shutdown, grace));
    Running {
        address,
        stop,
        task,
    }
}

async fn get_path(address: SocketAddr, path: &'static str) -> String {
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        // Bricht der Server ab, bleibt die Antwort leer.
        let _ = stream.read_to_string(&mut response);
        response
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn health_reports_ready_only_with_a_working_database() {
    let directory = TempDir::new().unwrap();
    let store = Store::open(directory.path().join("test.db")).await.unwrap();
    let limits = FileLimits {
        max_file: 0,
        max_total: 0,
    };
    let files = FileStore::open(directory.path().join("files"), limits).unwrap();
    let oidc = OidcSettings::open(store.clone(), directory.path(), None)
        .await
        .unwrap();
    let copier = Copier::new(store.clone(), files, oidc.clone());
    let router = router(
        store.clone(),
        SetupCode::generate(),
        oidc,
        copier,
        BackupStatus::not_configured().into(),
        ep_server::PushServices::default(),
    );
    let server = start(router, PATIENCE).await;

    let response = get_path(server.address, "/health").await;
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    query_health(server.address).await.unwrap();

    store.close().await;
    let response = get_path(server.address, "/health").await;
    assert!(response.starts_with("HTTP/1.1 503 "), "{response}");
    assert!(response.ends_with("\r\n\r\nnicht bereit\n"), "{response}");
    assert!(matches!(
        query_health(server.address).await,
        Err(HealthError::NotReady)
    ));

    server.stop.send(()).unwrap();
    server.task.await.unwrap().unwrap();
    assert!(matches!(
        query_health(server.address).await,
        Err(HealthError::NoConnection(_))
    ));
}

/// Ein Server mit einer Adresse, die erst nach `duration` antwortet.
async fn start_slow(
    duration: Duration,
    grace: Duration,
) -> (Running, tokio::sync::mpsc::Receiver<()>) {
    let (entered, waiting) = tokio::sync::mpsc::channel(1);
    let slow = move || async move {
        entered.send(()).await.unwrap();
        tokio::time::sleep(duration).await;
        "fertig"
    };
    let router = Router::new().route("/slow", get(slow));
    (start(router, grace).await, waiting)
}

#[tokio::test]
async fn running_request_is_finished_before_stopping() {
    let (server, mut waiting) = start_slow(Duration::from_millis(300), PATIENCE).await;
    let request = tokio::spawn(get_path(server.address, "/slow"));
    waiting.recv().await.unwrap();
    server.stop.send(()).unwrap();

    server.task.await.unwrap().unwrap();
    assert!(request.await.unwrap().ends_with("fertig"));
}

#[tokio::test]
async fn endless_request_does_not_prevent_stopping() {
    let (server, mut waiting) = start_slow(PATIENCE * 10, Duration::from_millis(100)).await;
    // Nicht abwarten: Diese Anfrage endet erst mit dem Test.
    let mut stream = TcpStream::connect(server.address).unwrap();
    stream
        .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    waiting.recv().await.unwrap();
    server.stop.send(()).unwrap();

    tokio::time::timeout(PATIENCE, server.task)
        .await
        .expect("Der Server wartet zu lange")
        .unwrap()
        .unwrap();
}

/// Das echte Programm. Es wird auch bei einem Testfehler beendet.
struct Program {
    child: Child,
    /// Bleibt offen, damit der Server sein Protokoll weiter schreiben kann.
    output: BufReader<ChildStdout>,
    address: SocketAddr,
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command(data_dir: &Path, listen: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ep-server"));
    command
        .env("EP_DATA_DIR", data_dir)
        .env("EP_LISTEN", listen)
        .env_remove("EP_LOG");
    command
}

fn start_program(data_dir: &Path) -> Program {
    start_command(&mut command(data_dir, "127.0.0.1:0"))
}

fn start_command(command: &mut Command) -> Program {
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let line = read_line_with(&mut output, "http://");
    let (_, rest) = line.split_once("http://").expect(&line);
    let address = rest.split_whitespace().next().unwrap().parse().unwrap();
    Program {
        child,
        output,
        address,
    }
}

fn read_line_with(output: &mut impl BufRead, text: &str) -> String {
    loop {
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0, "„{text}“ fehlt");
        if line.contains(text) {
            return line;
        }
    }
}

/// Schickt JSON und liefert die ganze Antwort. `cookie` ist `name=wert` oder leer.
fn send(address: SocketAddr, method: &str, path: &str, cookie: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nCookie: {cookie}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn setup_code_from_the_log_opens_the_server_and_secrets_stay_out_of_it() {
    const PASSWORD: &str = "Kabeltrommel-81";
    const NEW_PASSWORD: &str = "Nebelmaschine-82";
    const CLIENT_SECRET: &str = "Seifenblasen-83";
    let directory = TempDir::new().unwrap();
    let errors = directory.path().join("stderr.txt");
    let mut program = start_command(
        command(directory.path(), "127.0.0.1:0")
            .env("EP_LOG", "debug")
            .stderr(std::fs::File::create(&errors).unwrap()),
    );
    let line = read_line_with(&mut program.output, "Einmalcode");
    let code = line.trim().rsplit(' ').next().unwrap();
    let request = |method, path, cookie: &str, body: &str, status: &str| {
        let response = send(program.address, method, path, cookie, body);
        let expected = format!("HTTP/1.1 {status} ");
        assert!(response.starts_with(&expected), "{path}: {response}");
        response
    };

    let setup = format!(r#"{{"code":"{code}","name":"Kim","password":"{PASSWORD}"}}"#);
    request("POST", "/api/setup", "", &setup, "201");
    request("POST", "/api/setup", "", &setup, "409");

    // Auch Fehler dürfen nichts verraten: falsches Passwort, Passwort im Namen,
    // kaputtes JSON und eine unbekannte Angabe.
    for (body, status) in [
        (
            format!(r#"{{"name":"Kim","password":"{NEW_PASSWORD}"}}"#),
            "401",
        ),
        (format!(r#"{{"name":"{PASSWORD}","password":"x"}}"#), "401"),
        (format!(r#"{{"name":"Kim","password":"{PASSWORD}""#), "400"),
        (format!(r#"{{"name":"Kim","{PASSWORD}":1}}"#), "422"),
    ] {
        let response = request("POST", "/api/session", "", &body, status);
        assert!(!response.contains(PASSWORD), "{response}");
    }

    let login = format!(r#"{{"name":"Kim","password":"{PASSWORD}"}}"#);
    let response = request("POST", "/api/session", "", &login, "204");
    let (_, cookie) = response.split_once("set-cookie: ").expect(&response);
    let (cookie, _) = cookie.split_once(';').unwrap();
    let (_, token) = cookie.split_once('=').unwrap();
    assert_eq!(token.len(), 64);
    let response = request("GET", "/api/session", cookie, "", "200");
    assert!(response.contains(r#""is_admin":true"#), "{response}");
    let settings = format!(
        r#"{{"issuer":"https://login.example.com","client_id":"event-planner","access_role":"planner",
            "client_secret":"{CLIENT_SECRET}",
            "redirect_urls":["https://plan.example.com/api/oidc/callback"]}}"#
    );
    let response = request("PUT", "/api/oidc/settings", cookie, &settings, "200");
    assert!(response.contains(r#""client_secret_is_set":true"#));
    assert!(!response.contains(CLIENT_SECRET), "{response}");
    // Auch ein Tippfehler im Namen der Angabe verrät nichts.
    let typo = settings.replace("client_secret", "client-secret");
    let response = request("PUT", "/api/oidc/settings", cookie, &typo, "422");
    assert!(!response.contains(CLIENT_SECRET), "{response}");
    let change = format!(r#"{{"current_password":"{PASSWORD}","new_password":"{NEW_PASSWORD}"}}"#);
    request("PUT", "/api/password", cookie, &change, "204");
    request("DELETE", "/api/session", cookie, "", "204");
    request("GET", "/api/session", cookie, "", "401");

    program.child.kill().unwrap();
    let mut log = line.clone();
    program.output.read_to_string(&mut log).unwrap();
    log.push_str(&std::fs::read_to_string(errors).unwrap());
    // Sonst prüfte der Test ein leeres Protokoll.
    assert!(log.contains("Der Server ist eingerichtet"), "{log}");
    assert!(log.contains("INSERT INTO sessions"), "{log}");
    let change = log
        .lines()
        .find(|line| line.contains("Einstellungen gespeichert"));
    let change = change.expect(&log);
    for part in [
        "Kim",
        "account=",
        "login.example.com",
        "client_secret_is_set: true",
    ] {
        assert!(change.contains(part), "{change}");
    }
    for secret in [PASSWORD, NEW_PASSWORD, CLIENT_SECRET, token, "$argon2"] {
        assert!(!log.contains(secret), "{log}");
    }

    // Nach dem Neustart ist die Einrichtung geschlossen, ein Code erscheint nicht.
    let mut program = start_program(directory.path());
    let response = send(program.address, "POST", "/api/setup", "", &setup);
    assert!(response.starts_with("HTTP/1.1 409 "), "{response}");
    program.child.kill().unwrap();
    let mut log = String::new();
    program.output.read_to_string(&mut log).unwrap();
    assert!(!log.contains("Einmalcode"), "{log}");
}

fn reset_command(data_dir: &Path, input: &str) -> Output {
    let mut child = command(data_dir, "127.0.0.1:0")
        .arg("reset-admin-password")
        .env("EP_LOG", "debug")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Lehnt der Befehl sofort ab, liest niemand mehr mit.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn reset_command_changes_only_the_password_of_the_existing_admin() {
    const PASSWORD: &str = "Kabeltrommel-81";
    const NEW_PASSWORD: &str = "Nebelmaschine-82";
    let directory = TempDir::new().unwrap();
    let refused = |input: &str, reason: &str| {
        let output = reset_command(directory.path(), input);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(text.contains(reason), "{text}");
    };
    let new_line = format!("{NEW_PASSWORD}\n");
    refused(&new_line, "noch nicht eingerichtet");
    // Auch eine leere Datenbank entsteht dabei nicht.
    assert!(!directory.path().join("event-planner.db").exists());

    let mut program = start_program(directory.path());
    let line = read_line_with(&mut program.output, "Einmalcode");
    let code = line.trim().rsplit(' ').next().unwrap();
    refused(&new_line, "noch nicht eingerichtet");

    let setup = format!(r#"{{"code":"{code}","name":"Kim","password":"{PASSWORD}"}}"#);
    let response = send(program.address, "POST", "/api/setup", "", &setup);
    assert!(response.starts_with("HTTP/1.1 201 "), "{response}");
    let sign_in = |password: &str| {
        let body = format!(r#"{{"name":"Kim","password":"{password}"}}"#);
        send(program.address, "POST", "/api/session", "", &body)
    };
    let session = |cookie: &str| send(program.address, "GET", "/api/session", cookie, "");
    let cookie_from = |response: &str| {
        let (_, cookie) = response.split_once("set-cookie: ").expect(response);
        cookie.split_once(';').unwrap().0.to_owned()
    };
    let old_device = cookie_from(&sign_in(PASSWORD));

    for input in ["", "\n", "zu kurz\n"] {
        refused(input, "12 bis 256 Zeichen");
    }
    let response = session(&old_device);
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    let (_, account) = response.split_once("\r\n\r\n").unwrap();

    // Der Server läuft weiter. Windows beendet Zeilen mit „\r\n“.
    let output = reset_command(directory.path(), &format!("{NEW_PASSWORD}\r\n"));
    assert!(output.status.success(), "{output:?}");
    let shown = [output.stdout, output.stderr].concat();
    let shown = String::from_utf8(shown).unwrap();
    assert!(shown.contains("„Kim“"), "{shown}");
    for secret in [NEW_PASSWORD, "$argon2"] {
        assert!(!shown.contains(secret), "{shown}");
    }

    assert!(session(&old_device).starts_with("HTTP/1.1 401 "));
    assert!(sign_in(PASSWORD).starts_with("HTTP/1.1 401 "));
    // Es ist noch dasselbe Konto und weiterhin Admin.
    let response = session(&cookie_from(&sign_in(NEW_PASSWORD)));
    assert!(response.ends_with(account), "{response}");
    assert!(account.contains(r#""is_admin":true"#), "{account}");
}

#[test]
fn reset_command_leaves_an_outdated_database_to_the_server() {
    let directory = TempDir::new().unwrap();
    let database = directory.path().join("event-planner.db");
    // Eine leere Datei ist für SQLite eine Datenbank ohne Tabellen.
    std::fs::write(&database, "").unwrap();
    let output = reset_command(directory.path(), "Nebelmaschine-82\n");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("Starte zuerst den Server"), "{text}");
    assert_eq!(std::fs::read(&database).unwrap(), b"");
}

fn health_command(data_dir: &Path, address: SocketAddr) -> Output {
    command(data_dir, &address.to_string())
        .arg("health")
        .output()
        .unwrap()
}

#[test]
fn program_answers_and_starts_again_after_a_crash() {
    let directory = TempDir::new().unwrap();
    for _ in 0..2 {
        let program = start_program(directory.path());
        let output = health_command(directory.path(), program.address);
        assert!(output.status.success(), "{output:?}");
        let address = program.address;
        // Beendet den Prozess hart.
        drop(program);
        assert!(!health_command(directory.path(), address).status.success());
    }
}

// Windows kennt kein Stoppsignal, das ein Test an nur einen Prozess senden kann.
#[cfg(unix)]
#[test]
fn stop_signals_end_the_program_cleanly() {
    for signal in ["TERM", "INT"] {
        let directory = TempDir::new().unwrap();
        let mut program = start_program(directory.path());
        let sent = Command::new("kill")
            .args(["-s", signal, &program.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());

        let start = std::time::Instant::now();
        let status = loop {
            if let Some(status) = program.child.try_wait().unwrap() {
                break status;
            }
            assert!(start.elapsed() < PATIENCE, "{signal} beendet nicht");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "{signal}: {status}");
        let mut log = String::new();
        program.output.read_to_string(&mut log).unwrap();
        assert!(log.contains("Der Server ist beendet"), "{log}");
        // SQLite räumt sein Journal nur beim sauberen Schließen weg.
        assert!(directory.path().join("event-planner.db").exists());
        assert!(!directory.path().join("event-planner.db-wal").exists());
    }
}

#[test]
fn unusable_settings_are_explained() {
    let directory = TempDir::new().unwrap();
    let missing = directory.path().join("fehlt");
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied = occupied.local_addr().unwrap().to_string();

    let broken = TempDir::new().unwrap();
    std::fs::write(broken.path().join("event-planner.db"), "keine Datenbank").unwrap();

    for (data_dir, listen, expected) in [
        (directory.path(), "überall", "EP_LISTEN"),
        (missing.as_path(), "127.0.0.1:0", "Datenverzeichnis"),
        (broken.path(), "127.0.0.1:0", "Datenbank"),
        (directory.path(), &occupied, "nicht nutzbar"),
    ] {
        let output = command(data_dir, listen).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(text.contains(expected), "{text}");
    }
    assert!(!missing.exists());
}

#[test]
fn unknown_command_shows_the_usage() {
    let directory = TempDir::new().unwrap();
    let output = command(directory.path(), "127.0.0.1:0")
        .arg("start")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Aufruf:"));
    assert!(!directory.path().join("event-planner.db").exists());
}
