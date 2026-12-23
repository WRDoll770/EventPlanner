//! Prüft den Tempshare mit dem echten Server über das Netz.

mod common;

use std::{
    collections::BTreeMap,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use common::{ALEX, KIM, PATIENCE, Server, eventually, http, noise};
use ep_core::{FileStamp, Permission, WallTime};
use ep_sync::temp_share::{
    CHECKSUM_BLOCK, DeviceMessage, DownloadResult, Link, OfferedFile, PATH, PartHeader,
    ReadProblem, Refusal, ServerMessage, ShareKey, SharedPage, limits,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpSocket, TcpStream},
    sync::{Semaphore, mpsc},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

const SHARE: &[Permission] = &[Permission::ShareTemporarily];
const HOUR: Duration = Duration::from_secs(60 * 60);
const MIB: u64 = 1024 * 1024;

/// Ein erfundener Inhalt beliebiger Größe, der nirgends ganz vorliegt.
#[derive(Clone)]
struct Content {
    noise: Arc<Vec<u8>>,
}

impl Content {
    const BLOCK: u64 = 64 * 1024;

    fn new(seed: u64) -> Self {
        Self {
            noise: Arc::new(noise(2 * Self::BLOCK as usize, seed)),
        }
    }

    /// Jeder Block beginnt mit seiner Nummer, damit vertauschte auffallen.
    fn read(&self, start: u64, length: u64) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(length as usize);
        let mut position = start;
        while position < start + length {
            let (block, offset) = (position / Self::BLOCK, position % Self::BLOCK);
            let end = (Self::BLOCK - offset).min(start + length - position) + offset;
            let shift = block % 60_000;
            let first = bytes.len();
            bytes.extend(&self.noise[(shift + offset) as usize..(shift + end) as usize]);
            for (index, byte) in block.to_be_bytes().into_iter().enumerate() {
                let index = index as u64;
                if (offset..end).contains(&index) {
                    bytes[first + (index - offset) as usize] = byte;
                }
            }
            position += end - offset;
        }
        bytes
    }
}

#[derive(Clone)]
struct File {
    name: String,
    size: u64,
    modified_at: u64,
    content: Content,
    problem: Option<ReadProblem>,
}

impl File {
    fn new(name: &str, size: u64) -> Self {
        Self {
            name: name.to_owned(),
            size,
            modified_at: 1_700_000_000_000,
            content: Content::new(size + 1),
            problem: None,
        }
    }

    fn all(&self) -> Vec<u8> {
        self.content.read(0, self.size)
    }
}

/// Ein Originalgerät. Es beantwortet Anforderungen von selbst.
struct Sender {
    files: Arc<Mutex<Vec<File>>>,
    /// So viele Stücke darf es noch lesen.
    allowed: Arc<Semaphore>,
    /// So viele Bytes hat der Server insgesamt angefordert.
    requested: Arc<AtomicU64>,
    /// So viele Prüfsummen wollte er.
    asked_checksums: Arc<AtomicU64>,
    outgoing: mpsc::UnboundedSender<Message>,
    news: mpsc::UnboundedReceiver<ServerMessage>,
    task: JoinHandle<()>,
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Sender {
    async fn connect(address: SocketAddr, cookie: &str, files: &[File]) -> Self {
        let mut request = format!("ws://{address}{PATH}")
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("cookie", cookie.parse().unwrap());
        let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let (mut sink, mut stream) = socket.split();
        let (outgoing, mut waiting) = mpsc::unbounded_channel::<Message>();
        let (tell, news) = mpsc::unbounded_channel();
        let files = Arc::new(Mutex::new(files.to_vec()));
        let allowed = Arc::new(Semaphore::new(Semaphore::MAX_PERMITS));
        let requested = Arc::new(AtomicU64::new(0));
        let asked_checksums = Arc::new(AtomicU64::new(0));
        let asked = asked_checksums.clone();
        let reading = (files.clone(), allowed.clone(), requested.clone());
        let parts = outgoing.clone();
        let task = tokio::spawn(async move {
            let (files, allowed, requested) = reading;
            let (reads, mut to_read) = mpsc::unbounded_channel();
            let receive = async {
                while let Some(Ok(message)) = stream.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let message = ServerMessage::from_json(&text).unwrap();
                    if let ServerMessage::Checksum {
                        request,
                        file,
                        start,
                        length,
                        ..
                    } = message
                    {
                        asked.fetch_add(1, Ordering::SeqCst);
                        let file = files.lock().unwrap()[file].clone();
                        let _ = parts.send(checksum(&file, request, start, length));
                    } else if let ServerMessage::Read {
                        request,
                        file,
                        start,
                        length,
                        ..
                    } = message
                    {
                        requested.fetch_add(length, Ordering::SeqCst);
                        if length == 0 {
                            // Nach Größe und Zeit fragen geht immer, auch vor
                            // Stücken, die noch warten.
                            let file = files.lock().unwrap()[file].clone();
                            let _ = parts.send(answer(&file, request, start, length));
                        } else {
                            reads.send((request, file, start, length)).unwrap();
                        }
                    } else {
                        let _ = tell.send(message);
                    }
                }
            };
            let read = async {
                while let Some((request, file, start, length)) = to_read.recv().await {
                    allowed.acquire().await.unwrap().forget();
                    let file = files.lock().unwrap()[file].clone();
                    let _ = parts.send(answer(&file, request, start, length));
                }
            };
            let send = async {
                while let Some(message) = waiting.recv().await {
                    if sink.send(message).await.is_err() {
                        return;
                    }
                }
            };
            tokio::select! {
                () = receive => {}
                () = read => {}
                () = send => {}
            }
        });
        Self {
            files,
            allowed,
            requested,
            asked_checksums,
            outgoing,
            news,
            task,
        }
    }

    fn send(&self, message: &DeviceMessage) {
        let message = Message::text(message.to_json());
        self.outgoing.send(message).unwrap();
    }

    fn offer(&self, key: &ShareKey, duration: Duration, password: Option<&str>) {
        let files = self.files.lock().unwrap();
        let files = files.iter().map(|file| OfferedFile {
            name: file.name.clone(),
            size: file.size,
            modified_at: file.modified_at,
        });
        self.send(&DeviceMessage::Offer {
            key: key.clone(),
            files: files.collect(),
            password: password.map(str::to_owned),
            duration_ms: duration.as_millis() as u64,
            has_checksums: true,
        });
    }

    /// Wartet auf die erste Nachricht, bei der `find` etwas findet.
    async fn wait_for<T>(&mut self, what: &str, find: impl Fn(&ServerMessage) -> Option<T>) -> T {
        let search = async {
            loop {
                let message = self.news.recv().await.expect("die Verbindung steht");
                if let Some(found) = find(&message) {
                    return found;
                }
            }
        };
        timeout(PATIENCE * 2, search).await.expect(what)
    }

    /// Die restliche Zeit oder der Grund für die Ablehnung.
    async fn answer(&mut self) -> Result<u64, Refusal> {
        self.wait_for("Antwort auf das Angebot", |message| match message {
            ServerMessage::Shared { remaining_ms, .. } => Some(Ok(*remaining_ms)),
            ServerMessage::Refused { reason, .. } => Some(Err(*reason)),
            _ => None,
        })
        .await
    }

    async fn share(&mut self, key: &ShareKey) {
        self.offer(key, HOUR, None);
        self.answer().await.unwrap();
    }

    async fn result(&mut self) -> DownloadResult {
        self.wait_for("Ende des Downloads", |message| match message {
            ServerMessage::DownloadEnded { result, .. } => Some(*result),
            _ => None,
        })
        .await
    }

    async fn ended(&mut self) {
        self.wait_for("Ende des Tempshares", |message| {
            matches!(message, ServerMessage::Ended { .. }).then_some(())
        })
        .await;
    }

    /// Liest ab jetzt nur noch so viele Stücke.
    fn allow_only(&self, chunks: usize) {
        self.allowed.forget_permits(Semaphore::MAX_PERMITS);
        self.allowed.add_permits(chunks);
    }
}

fn answer(file: &File, request: u64, start: u64, length: u64) -> Message {
    if let Some(problem) = file.problem {
        let failed = DeviceMessage::Failed { request, problem };
        return Message::text(failed.to_json());
    }
    let header = PartHeader {
        request,
        file: FileStamp {
            size: file.size,
            modified_at: WallTime::from_unix_millis(file.modified_at),
        },
    };
    let end = (start + length).min(file.size);
    let content = file.content.read(start, end.saturating_sub(start));
    Message::binary(header.frame(&content))
}

/// Hier genügt etwas, das nur zu genau diesen Bytes passt. Echt rechnen App und Website.
fn checksum_of(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn checksum(file: &File, request: u64, start: u64, length: u64) -> Message {
    let answer = answer(file, request, start, length);
    let Message::Binary(frame) = &answer else {
        return answer;
    };
    let header = PartHeader::decode(frame).unwrap();
    let content = &frame[PartHeader::LENGTH..];
    Message::binary(header.frame(&checksum_of(content)))
}

fn key(number: u8) -> ShareKey {
    ShareKey::from_bytes([number; 32])
}

/// Der Anfang einer Antwort. Den Inhalt liest der Test selbst.
struct Reply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: BufReader<TcpStream>,
}

impl Reply {
    /// Der ganze Inhalt und ob er vollständig ist.
    async fn read(mut self) -> (Vec<u8>, bool) {
        let length: usize = self.headers["content-length"].parse().unwrap();
        let mut body = Vec::new();
        let reading = async {
            let mut buffer = vec![0; 65536];
            while body.len() < length {
                match self.body.read(&mut buffer).await {
                    Ok(count @ 1..) => body.extend(&buffer[..count]),
                    _ => break,
                }
            }
        };
        timeout(PATIENCE * 3, reading).await.unwrap();
        let is_complete = body.len() == length;
        (body, is_complete)
    }

    async fn text(self) -> String {
        String::from_utf8(self.read().await.0).unwrap()
    }
}

async fn request(
    address: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Reply {
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n");
    for (name, value) in headers {
        text += &format!("{name}: {value}\r\n");
    }
    text += &format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let stream = TcpStream::connect(address).await.unwrap();
    exchange(stream, &text).await
}

/// Schickt `text` und liest die Antwort bis zum Beginn des Inhalts.
async fn exchange(mut stream: TcpStream, text: &str) -> Reply {
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut body = BufReader::new(stream);
    let mut head = Vec::new();
    let reading = async {
        while !head.ends_with(b"\r\n\r\n") {
            head.push(body.read_u8().await.unwrap());
        }
    };
    timeout(PATIENCE * 2, reading).await.unwrap();
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.lines();
    let status = lines.next().unwrap().split(' ').nth(1).unwrap();
    Reply {
        status: status.parse().unwrap(),
        headers: lines
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
            .collect(),
        body,
    }
}

async fn get(address: SocketAddr, path: &str, headers: &[(&str, &str)]) -> Reply {
    request(address, "GET", path, headers, "").await
}

fn first_file(link: Link) -> String {
    format!("{}/0", link.path())
}

async fn start(files: &[File]) -> (Server, Sender) {
    let server = Server::start(SHARE).await;
    let cookie = server.cookie(ALEX).await;
    let sender = Sender::connect(server.socket_address(), &cookie, files).await;
    (server, sender)
}

#[tokio::test]
async fn recipient_sees_the_files_and_loads_after_a_click() {
    let page = File::new("<b>Plan</b> \"ä\u{202e}.html", 3 * MIB + 5);
    let empty = File::new("leer.txt", 0);
    let (server, mut sender) = start(&[page.clone(), empty]).await;
    let address = server.socket_address();
    let link = key(1).link();
    sender.share(&key(1)).await;

    let overview = get(address, &link.path(), &[]).await;
    assert_eq!(overview.status, 200);
    assert_eq!(overview.headers["referrer-policy"], "no-referrer");
    assert!(overview.headers["content-security-policy"].contains("default-src 'none'"));
    let text = overview.text().await;
    for expected in [
        "Alex teilt",
        "&lt;b&gt;Plan&lt;",
        "3,1 MB",
        "leer.txt",
        "Laden",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    assert!(!text.contains('\u{202e}') && !text.contains("<script"));
    // Das Ansehen lädt noch nichts.
    assert_eq!(sender.requested.load(Ordering::SeqCst), 0);

    // Eine HTML-Datei darf der Browser nur speichern, nicht ausführen.
    let download = get(address, &first_file(link), &[]).await;
    assert_eq!(download.status, 200);
    let headers = &download.headers;
    assert!(headers["content-disposition"].starts_with("attachment; "));
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(headers["content-security-policy"].starts_with("sandbox;"));
    assert_eq!(headers["x-accel-buffering"], "no");
    assert_eq!(headers["cache-control"], "no-store, no-transform");
    let (content, is_complete) = download.read().await;
    assert!(is_complete && content == page.all());
    assert_eq!(sender.result().await, DownloadResult::Finished);

    let empty = get(address, &format!("{}/1", link.path()), &[]).await;
    assert_eq!(
        (empty.status, empty.headers["content-length"].as_str()),
        (200, "0")
    );
    assert_eq!(sender.result().await, DownloadResult::Finished);

    // Nur die Kopfzeilen, davon merkt der Absender nichts.
    let requested = sender.requested.load(Ordering::SeqCst);
    let head = request(address, "HEAD", &first_file(link), &[], "").await;
    assert_eq!(head.headers["content-length"], (3 * MIB + 5).to_string());
    assert_eq!(sender.requested.load(Ordering::SeqCst), requested);
    assert!(sender.news.try_recv().is_err());

    for path in [format!("{}/2", link.path()), format!("{}/x", link.path())] {
        assert_eq!(get(address, &path, &[]).await.status, 404);
    }
}

#[tokio::test]
async fn aborted_download_can_be_resumed_but_never_mixes_versions() {
    let mut file = File::new("Film.mov", 20 * MIB + 3);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let path = first_file(key(1).link());
    sender.share(&key(1)).await;

    let mut first = get(address, &path, &[]).await;
    let etag = first.headers["etag"].clone();
    let mut half = vec![0; 5_000_000];
    first.body.read_exact(&mut half).await.unwrap();
    drop(first);
    assert_eq!(sender.result().await, DownloadResult::RecipientGone);

    let range = [("Range", "bytes=5000000-"), ("If-Range", etag.as_str())];
    let rest = get(address, &path, &range).await;
    assert_eq!(rest.status, 206);
    let expected = format!("bytes 5000000-{}/{}", file.size - 1, file.size);
    assert_eq!(rest.headers["content-range"], expected);
    assert_eq!(rest.headers["etag"], etag);
    let (rest, is_complete) = rest.read().await;
    half.extend(rest);
    assert!(is_complete && half == file.all());

    let outside = get(address, &path, &[("Range", "bytes=99999999-")]).await;
    assert_eq!(outside.status, 416);
    assert_eq!(
        outside.headers["content-range"],
        format!("bytes */{}", file.size)
    );

    // Gleich groß, aber neuer: Es kommt die ganze neue Datei.
    file.modified_at += 1;
    file.content = Content::new(99);
    sender.files.lock().unwrap()[0] = file.clone();
    let changed = get(address, &path, &range).await;
    assert_eq!(changed.status, 200);
    assert_ne!(changed.headers["etag"], etag);
    let (changed, is_complete) = changed.read().await;
    assert!(is_complete && changed == file.all());
}

#[tokio::test]
async fn file_changed_or_lost_while_loading_never_looks_complete() {
    let file = File::new("Pult.show", 30 * MIB);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let link = key(1).link();
    sender.share(&key(1)).await;

    let mut changed = file.clone();
    changed.modified_at += 1;
    changed.content = Content::new(99);
    let mut lost = file.clone();
    lost.problem = Some(ReadProblem::Unreadable);
    let mut noticed = file.clone();
    noticed.problem = Some(ReadProblem::FileChanged);
    for (new, expected) in [
        (changed, DownloadResult::FileChanged),
        (noticed, DownloadResult::FileChanged),
        (lost, DownloadResult::Unreadable),
    ] {
        sender.files.lock().unwrap()[0] = file.clone();
        sender.allow_only(5);
        let download = get(address, &first_file(link), &[]).await;
        assert_eq!(download.status, 200);
        // Liest sofort mit. Sonst fordert der Server das fünfte Stück nur an, wenn
        // das erste ganz in die Puffer des Betriebssystems passt.
        let reading = tokio::spawn(download.read());
        eventually("das Gerät hat 5 Stücke gelesen", async || {
            (sender.allowed.available_permits() == 0).then_some(())
        })
        .await;
        sender.files.lock().unwrap()[0] = new;
        sender.allowed.add_permits(1000);
        let (content, is_complete) = reading.await.unwrap();
        assert!(!is_complete);
        // Was ankam, stammt ganz aus der alten Fassung.
        assert!(content == file.content.read(0, content.len() as u64));
        assert_eq!(sender.result().await, expected);
    }
    assert_eq!(get(address, &first_file(link), &[]).await.status, 503);
    let page = get(address, &link.path(), &[]).await.text().await;
    assert!(page.contains("Diese Datei wurde geändert"), "{page}");
}

#[tokio::test]
async fn sender_may_return_but_not_stay_away() {
    let file = File::new("Film.mov", 30 * MIB);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let path = first_file(key(1).link());
    sender.share(&key(1)).await;
    sender.allow_only(5);
    let download = get(address, &path, &[]).await;
    let reading = tokio::spawn(download.read());
    eventually("das Gerät hat 5 Stücke gelesen", async || {
        (sender.allowed.available_permits() == 0).then_some(())
    })
    .await;
    drop(sender);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!reading.is_finished());

    // Dieselbe Verbindung des Empfängers läuft nach dem Wiederkommen weiter.
    let cookie = server.cookie(ALEX).await;
    let mut sender = Sender::connect(address, &cookie, std::slice::from_ref(&file)).await;
    sender.allow_only(1000);
    sender.offer(&key(1), Duration::ZERO, None);
    // Es gilt weiter die Dauer von vorher.
    assert!(sender.answer().await.unwrap() > 1000);
    let (content, is_complete) = reading.await.unwrap();
    assert!(is_complete && content == file.all());

    // Ohne Wiederkommen bricht der Download nach 60 Sekunden ab.
    sender.allow_only(5);
    let download = get(address, &path, &[]).await;
    drop(sender);
    let gone = Instant::now();
    let (_, is_complete) = download.read().await;
    assert!(!is_complete);
    let waited = gone.elapsed();
    let expected = Duration::from_secs(55)..Duration::from_secs(80);
    assert!(expected.contains(&waited), "{waited:?}");
    assert_eq!(get(address, &path, &[]).await.status, 404);
}

#[tokio::test]
async fn ending_stops_everything_and_all_dead_links_look_alike() {
    let (server, mut sender) = start(&[File::new("Film.mov", 30 * MIB)]).await;
    let address = server.socket_address();
    let link = key(1).link();
    sender.share(&key(1)).await;
    sender.allow_only(5);
    let download = get(address, &first_file(link), &[]).await;
    sender.send(&DeviceMessage::End { link });
    sender.ended().await;
    assert!(!download.read().await.1);

    // Abgelaufen, aber verlängerbar.
    let expired = key(2).link();
    sender.offer(&key(2), Duration::ZERO, Some("Kabeltrommel"));
    assert_eq!(sender.answer().await, Ok(0));
    let wrong = key(3).link();
    let mut answers = Vec::new();
    for path in [link.path(), expired.path(), wrong.path(), "/s/abc".into()] {
        for path in [path.clone(), format!("{path}/0")] {
            answers.push(get(address, &path, &[]).await);
        }
        let form = [("Content-Type", "application/x-www-form-urlencoded")];
        answers.push(request(address, "POST", &path, &form, "password=x").await);
    }
    let mut seen = Vec::new();
    for mut answer in answers {
        answer.headers.remove("date");
        assert_eq!(answer.status, 404);
        seen.push((answer.headers.clone(), answer.text().await));
    }
    assert!(seen.iter().all(|answer| *answer == seen[0]));

    sender.send(&DeviceMessage::Extend {
        link: expired,
        duration_ms: 60_000,
    });
    assert!((50_000..=60_000).contains(&sender.answer().await.unwrap()));
    assert_eq!(get(address, &expired.path(), &[]).await.status, 200);
    // Beendetes und Fremdes lässt sich nicht verlängern.
    for link in [link, wrong] {
        sender.send(&DeviceMessage::Extend {
            link,
            duration_ms: 60_000,
        });
        assert_eq!(sender.answer().await, Err(Refusal::NotFound));
    }
}

#[tokio::test]
async fn running_download_may_finish_after_expiry() {
    let file = File::new("Film.mov", 20 * MIB);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let path = first_file(key(1).link());
    sender.allow_only(1);
    sender.offer(&key(1), Duration::from_secs(5), None);
    sender.answer().await.unwrap();
    let download = get(address, &path, &[]).await;
    assert_eq!(download.status, 200);
    eventually("der Link ist abgelaufen", async || {
        (get(address, &path, &[]).await.status == 404).then_some(())
    })
    .await;
    sender.allowed.add_permits(1000);
    let (content, is_complete) = download.read().await;
    assert!(is_complete && content == file.all());
}

#[tokio::test]
async fn apps_can_read_the_list_and_compare_checksums() {
    let file = File::new("Film.mov", 3 * MIB + 5);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let link = key(1).link();
    sender.offer(&key(1), HOUR, Some("Nebel"));
    sender.answer().await.unwrap();

    let json = [("Accept", SharedPage::MEDIA_TYPE)];
    let list = async |headers: &[(&str, &str)]| {
        let reply = get(address, &link.path(), headers).await;
        assert_eq!(reply.status, 200);
        SharedPage::from_json(&reply.text().await).unwrap()
    };
    let before = list(&json).await;
    assert!(before.needs_password);
    let shown: Vec<_> = before.files.iter().map(|f| (&*f.name, f.size)).collect();
    assert_eq!(
        (before.sender.as_str(), shown),
        ("Alex", vec![("Film.mov", file.size)])
    );
    let path = |start, length| {
        let file = first_file(link);
        format!("{file}/checksum?start={start}&length={length}")
    };
    assert_eq!(get(address, &path(0, MIB), &[]).await.status, 403);

    let form = [("Content-Type", "application/x-www-form-urlencoded")];
    let entered = request(address, "POST", &link.path(), &form, "password=Nebel").await;
    let cookie = entered.headers["set-cookie"].split(';').next().unwrap();
    let open = [("Cookie", cookie)];
    assert!(!list(&[json[0], open[0]]).await.needs_password);

    let download = get(address, &first_file(link), &open).await;
    let tag = download.headers["etag"].clone();
    let (content, _) = download.read().await;
    let half = 2 * MIB as usize;
    for (start, length, part) in [
        (0, 2 * MIB, &content[..half]),
        (2 * MIB, MIB + 5, &content[half..]),
    ] {
        let reply = get(address, &path(start, length), &open).await;
        assert_eq!((reply.status, &reply.headers["etag"]), (200, &tag));
        assert_eq!(reply.text().await, hex(&checksum_of(part)));
    }
    let too_long = path(0, CHECKSUM_BLOCK + 1);
    let other_file = path(0, MIB).replace("/0/", "/1/");
    let without_range = format!("{}/checksum", first_file(link));
    // Darüber hinaus gäbe es beim Absender eine falsche Warnung.
    let past_the_end = path(3 * MIB, 6);
    let overflowing = path(u64::MAX, 2);
    for wrong in [
        path(0, 0),
        too_long,
        past_the_end,
        overflowing,
        other_file,
        without_range,
    ] {
        let status = get(address, &wrong, &open).await.status;
        assert_eq!(status, 404, "{wrong}");
    }
}

/// Es würde nie antworten, und der Empfänger wartete für immer.
#[tokio::test]
async fn older_devices_are_never_asked_for_checksums() {
    let file = File::new("Film.mov", 3 * MIB);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let link = key(1).link();
    // So meldet es eine App von vor den Prüfsummen, auch nach einem Abbruch.
    let offer = json!({
        "type": "offer",
        "key": key(1),
        "files": [{ "name": file.name, "size": file.size, "modified_at": file.modified_at }],
        "password": null,
        "duration_ms": 3_600_000,
    });
    for _ in 0..2 {
        sender
            .outgoing
            .send(Message::text(offer.to_string()))
            .unwrap();
        sender.answer().await.unwrap();
        let path = format!("{}/checksum?start=0&length={MIB}", first_file(link));
        assert_eq!(get(address, &path, &[]).await.status, 501);
    }
    assert_eq!(sender.asked_checksums.load(Ordering::SeqCst), 0);
    // Die Verbindung steht noch, und Browser laden wie bisher.
    let (content, is_complete) = get(address, &first_file(link), &[]).await.read().await;
    assert!(is_complete && content == file.all());
    assert_eq!(sender.result().await, DownloadResult::Finished);
}

#[tokio::test]
async fn password_protects_files_and_survives_a_restart() {
    let file = File::new("Plan.pdf", 1000);
    let (mut server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let link = key(1).link();
    sender.offer(&key(1), HOUR, Some("Nebel & Licht"));
    sender.answer().await.unwrap();

    let page = get(address, &link.path(), &[]).await.text().await;
    assert!(
        page.contains("Passwort") && !page.contains("Laden</a>"),
        "{page}"
    );
    assert_eq!(get(address, &first_file(link), &[]).await.status, 403);

    let form = [("Content-Type", "application/x-www-form-urlencoded")];
    let enter = async |address, password: &str| {
        let body = format!("password={password}");
        request(address, "POST", &link.path(), &form, &body).await
    };
    let answer = enter(address, "Nebel+%26+Licht").await;
    assert_eq!(answer.status, 303);
    assert_eq!(answer.headers["location"], link.path());
    let cookie = &answer.headers["set-cookie"];
    for part in ["HttpOnly", "SameSite=Lax", &format!("Path={}", link.path())] {
        assert!(cookie.contains(part), "{cookie}");
    }
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let open = [("Cookie", cookie.as_str())];
    let page = get(address, &link.path(), &open).await.text().await;
    assert!(page.contains("Laden</a>"), "{page}");
    let (content, _) = get(address, &first_file(link), &open).await.read().await;
    assert!(content == file.all());
    let wrong = [("Cookie", "ep_temp_share=00")];
    assert_eq!(get(address, &first_file(link), &wrong).await.status, 403);

    for _ in 0..5 {
        assert_eq!(enter(address, "falsch").await.status, 403);
    }
    let blocked = enter(address, "Nebel+%26+Licht").await;
    assert_eq!(blocked.status, 429);
    assert!(blocked.headers.contains_key("retry-after"));

    // Nach dem Neustart meldet das Gerät alles neu an. Link und Cookie gelten weiter.
    drop(sender);
    server.stop().await;
    server.restart().await;
    let address = server.socket_address();
    assert_eq!(get(address, &link.path(), &[]).await.status, 404);
    let session = server.cookie(ALEX).await;
    let mut sender = Sender::connect(address, &session, &[file]).await;
    sender.offer(&key(1), HOUR, Some("Nebel & Licht"));
    sender.answer().await.unwrap();
    assert_eq!(get(address, &first_file(link), &open).await.status, 200);
}

#[tokio::test]
async fn losing_the_right_ends_shares_at_once() {
    let file = File::new("Film.mov", 30 * MIB);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    let kim = server.cookie(KIM).await;
    let change = async |enabled: bool| {
        let body = json!({
            "account": ALEX.to_string(), "permission": "share_temporarily", "enabled": enabled,
        });
        let answer = http(address, "PUT", "/api/accounts/permission", &kim, &body).await;
        assert_eq!(answer.status, 204);
    };
    let path = first_file(key(1).link());
    sender.share(&key(1)).await;
    sender.allow_only(5);
    let download = get(address, &path, &[]).await;
    change(false).await;
    // Sofort, nicht erst beim nächsten Lebenszeichen.
    assert_eq!(get(address, &path, &[]).await.status, 404);
    sender.ended().await;
    assert!(!download.read().await.1);
    sender.offer(&key(1), HOUR, None);
    assert_eq!(sender.answer().await, Err(Refusal::NotAllowed));

    // Auch wenn das Gerät gerade getrennt ist.
    change(true).await;
    sender.allow_only(1000);
    sender.share(&key(1)).await;
    drop(sender);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(get(address, &key(1).link().path(), &[]).await.status, 200);
    change(false).await;
    assert_eq!(get(address, &key(1).link().path(), &[]).await.status, 404);

    // Eine Sperre meldet ab und beendet genauso.
    change(true).await;
    let cookie = server.cookie(ALEX).await;
    let mut sender = Sender::connect(address, &cookie, &[file]).await;
    sender.share(&key(1)).await;
    let body = json!({ "account": ALEX.to_string(), "blocked": true });
    http(address, "PUT", "/api/accounts/blocked", &kim, &body).await;
    assert_eq!(get(address, &path, &[]).await.status, 404);
}

#[tokio::test]
async fn only_signed_in_devices_offer_and_nobody_takes_over() {
    let file = File::new("Plan.pdf", 1000);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    let address = server.socket_address();
    assert_eq!(get(address, PATH, &[]).await.status, 401);
    sender.share(&key(1)).await;

    // Selbst mit dem Schlüssel gehört der Tempshare weiter zum ersten Konto.
    let kim = server.cookie(KIM).await;
    let mut other = Sender::connect(address, &kim, &[file]).await;
    other.offer(&key(1), HOUR, None);
    assert_eq!(other.answer().await, Err(Refusal::BadOffer));
    let link = key(1).link();
    other.send(&DeviceMessage::End { link });
    other.send(&DeviceMessage::Extend {
        link,
        duration_ms: 1,
    });
    assert_eq!(other.answer().await, Err(Refusal::NotFound));
    assert_eq!(get(address, &link.path(), &[]).await.status, 200);

    // Dasselbe Gerät darf die Dateien unter dem Link nicht austauschen.
    sender.files.lock().unwrap()[0].name = "Anderes.pdf".into();
    sender.offer(&key(1), HOUR, None);
    assert_eq!(sender.answer().await, Err(Refusal::BadOffer));
    for (name, password) in [("", None), ("a", Some("")), (&*"a".repeat(256), None)] {
        sender.files.lock().unwrap()[0].name = name.to_owned();
        sender.offer(&key(2), HOUR, password);
        assert_eq!(sender.answer().await, Err(Refusal::BadOffer));
    }
}

#[tokio::test]
async fn each_account_has_limits() {
    let (server, mut sender) = start(&[File::new("Film.mov", 30 * MIB)]).await;
    let address = server.socket_address();
    for number in 0..limits::SHARES as u8 {
        sender.share(&key(number)).await;
    }
    sender.offer(&key(200), HOUR, None);
    assert_eq!(sender.answer().await, Err(Refusal::TooMany));
    let link = key(0).link();
    sender.send(&DeviceMessage::End { link });
    sender.share(&key(200)).await;

    sender.allow_only(0);
    let mut downloads = Vec::new();
    for number in 0..limits::DOWNLOADS as u8 {
        let path = first_file(key(number + 1).link());
        downloads.push(get(address, &path, &[]).await);
    }
    assert!(downloads.iter().all(|download| download.status == 200));
    let path = first_file(key(1).link());
    assert_eq!(get(address, &path, &[]).await.status, 503);
    // Bricht einer ab, ist sofort wieder Platz.
    downloads.pop();
    eventually("ein Platz ist frei", async || {
        (get(address, &path, &[]).await.status == 200).then_some(())
    })
    .await;
}

#[tokio::test]
async fn previews_are_no_downloads_and_take_no_place_from_them() {
    let film = File::new("Film.mov", 30 * MIB);
    let files = [film.clone(), File::new("Seite.html", 9)];
    let (server, mut sender) = start(&files).await;
    let address = server.socket_address();
    sender.share(&key(1)).await;
    let link = key(1).link();
    let show = format!("{}?show=true", first_file(link));
    let page = get(address, &link.path(), &[]).await.text().await;
    assert!(page.contains(&format!("src=\"{show}#t=0.1\"")), "{page}");

    // Ein Teil aus der Mitte, so wie beim Springen im Video.
    let part = get(address, &show, &[("Range", "bytes=1000-1999")]).await;
    assert_eq!(part.status, 206);
    assert_eq!(part.headers["content-type"], "video/mp4");
    assert!(part.headers["content-disposition"].starts_with("inline; "));
    assert_eq!(part.read().await, (film.all()[1000..2000].to_vec(), true));
    let html = format!("{}/1?show=true", link.path());
    let html = get(address, &html, &[]).await;
    assert_eq!(html.headers["content-type"], "application/octet-stream");
    assert!(html.read().await.1);
    // Davon erfährt der Absender nichts.
    assert!(sender.news.try_recv().is_err());

    sender.allow_only(0);
    let mut previews = Vec::new();
    for _ in 0..limits::PREVIEWS {
        previews.push(get(address, &show, &[]).await);
    }
    assert!(previews.iter().all(|preview| preview.status == 200));
    // Eine weitere wartet, ein Download nicht.
    let waiting = {
        let show = show.clone();
        tokio::spawn(async move { get(address, &show, &[]).await.status })
    };
    assert_eq!(get(address, &first_file(link), &[]).await.status, 200);
    assert!(!waiting.is_finished());
    previews.pop();
    assert_eq!(timeout(PATIENCE * 3, waiting).await.unwrap().unwrap(), 200);
}

#[tokio::test]
async fn slow_recipient_slows_the_sender_down() {
    let (server, mut sender) = start(&[File::new("Film.mov", 500 * MIB)]).await;
    let address = server.socket_address();
    sender.share(&key(1)).await;
    // Mit festem Puffer. Sonst nähme das Betriebssystem hier bis zu 32 MiB an, ohne
    // dass der Empfänger etwas liest.
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(256 * 1024).unwrap();
    let stream = socket.connect(address).await.unwrap();
    let path = first_file(key(1).link());
    let text = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
    let mut download = exchange(stream, &text).await;
    let mut read = 0;
    for _ in 0..5 {
        // Der Empfänger nimmt nichts ab: Die Anforderungen müssen aufhören.
        let requested = eventually("keine neuen Anforderungen", async || {
            let before = sender.requested.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(500)).await;
            let after = sender.requested.load(Ordering::SeqCst);
            (before == after).then_some(after)
        })
        .await;
        // 4 MiB im Server, der Rest ist vor allem der Puffer zum Senden.
        let ahead = requested - read;
        assert!(ahead <= 12 * MIB, "{ahead} Bytes voraus");
        let mut buffer = vec![0; 20 * MIB as usize];
        download.body.read_exact(&mut buffer).await.unwrap();
        read += buffer.len() as u64;
    }
}

/// Das echte Programm, damit Protokoll und Speicherbedarf nur von ihm stammen.
struct Program {
    child: Child,
    address: SocketAddr,
    code: String,
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Program {
    /// Schreibt sein ganzes Protokoll in den Ordner `logs`.
    async fn start(data: &Path, logs: &Path) -> Self {
        let output = logs.join("stdout.txt");
        let child = Command::new(env!("CARGO_BIN_EXE_ep-server"))
            .env("EP_DATA_DIR", data)
            .env("EP_LISTEN", "127.0.0.1:0")
            .env("EP_LOG", "debug")
            .stdout(fs::File::create(&output).unwrap())
            .stderr(fs::File::create(logs.join("stderr.txt")).unwrap())
            .spawn()
            .unwrap();
        let after = async |mark: &str| {
            eventually(mark, async || {
                let text = fs::read_to_string(&output).unwrap();
                let (_, rest) = text.split_once(mark)?;
                let (value, _) = rest.split_once([' ', '\n'])?;
                Some(value.to_owned())
            })
            .await
        };
        let address = after("http://").await;
        Self {
            child,
            address: address.parse().unwrap(),
            code: after("Hauptserver: ").await,
        }
    }

    /// Der höchste Bedarf an Arbeitsspeicher seit dem Start, in Bytes.
    #[cfg(target_os = "linux")]
    fn peak_memory(&self) -> u64 {
        let status = fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap();
        let line = status.lines().find(|line| line.starts_with("VmHWM:"));
        let kilobytes = line.unwrap().split_whitespace().nth(1).unwrap();
        kilobytes.parse::<u64>().unwrap() * 1024
    }
}

/// Alle Dateien in einem Ordner samt Unterordnern.
fn files_in(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_in(&path));
        } else if let Ok(content) = fs::read(&path) {
            // Unter Windows sind gesperrte Dateien nicht lesbar.
            found.push((path, content));
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn large_file_passes_through_without_leaving_a_trace() {
    const NAME: &str = "Geheimer-Showname";
    const PASSWORD: &str = "Kabeltrommel-81";
    let folder = tempfile::TempDir::new().unwrap();
    let (data, logs) = (folder.path().join("data"), folder.path().join("logs"));
    fs::create_dir(&data).unwrap();
    fs::create_dir(&logs).unwrap();
    let program = Program::start(&data, &logs).await;
    let address = program.address;

    let setup = json!({ "code": program.code, "name": "Kim", "password": PASSWORD });
    assert_eq!(
        http(address, "POST", "/api/setup", "", &setup).await.status,
        201
    );
    let login = json!({ "name": "Kim", "password": PASSWORD });
    let login = http(address, "POST", "/api/session", "", &login).await;
    let (_, cookie) = login.head.split_once("set-cookie: ").unwrap();
    let cookie = cookie.split(';').next().unwrap();

    let file = File::new(&format!("{NAME}.mov"), 4 * 1024 * MIB + 12_345);
    let mut sender = Sender::connect(address, cookie, std::slice::from_ref(&file)).await;
    let link = key(1).link();
    sender.share(&key(1)).await;

    // Kein Teil des Inhalts, des Namens oder der Geheimnisse liegt irgendwo.
    let secret = link.path().replace("/s/", "");
    let private = hex(&[1; 32]);
    let traces: [&[u8]; 4] = [
        NAME.as_bytes(),
        secret.as_bytes(),
        private.as_bytes(),
        &file.content.read(100, 32),
    ];
    let check = |folder: &Path| {
        let files = files_in(folder);
        assert!(!files.is_empty());
        for (path, content) in files {
            assert!(content.len() < 10_000_000, "{path:?} ist zu groß");
            for (number, trace) in traces.iter().enumerate() {
                let has_trace = content.windows(trace.len()).any(|part| part == *trace);
                assert!(!has_trace, "Spur {number} in {path:?}");
            }
        }
    };

    let mut download = get(address, &first_file(link), &[]).await;
    assert_eq!(download.headers["content-length"], file.size.to_string());
    let mut position = 0;
    let mut buffer = vec![0; MIB as usize];
    while position < file.size {
        let length = (file.size - position).min(MIB) as usize;
        let reading = download.body.read_exact(&mut buffer[..length]);
        timeout(PATIENCE, reading).await.unwrap().unwrap();
        let expected = file.content.read(position, length as u64);
        // Ohne `assert_eq!`, sonst stünden Megabytes in der Meldung.
        assert!(buffer[..length] == expected, "anderer Inhalt ab {position}");
        position += length as u64;
        if position == 100 * MIB {
            check(&data);
        }
    }
    assert_eq!(sender.result().await, DownloadResult::Finished);
    #[cfg(target_os = "linux")]
    {
        let peak = program.peak_memory() / MIB;
        assert!(peak < 200, "Der Server brauchte {peak} MiB");
    }
    check(&data);

    // Auch Fehler hinterlassen nichts im Protokoll.
    get(address, &format!("{}/7", link.path()), &[]).await;
    sender.send(&DeviceMessage::End { link });
    sender.ended().await;
    get(address, &link.path(), &[]).await;
    sender
        .outgoing
        .send(Message::text(format!("{NAME} {secret}")))
        .unwrap();
    sender
        .wait_for("Grund für das Trennen", |message| {
            matches!(message, ServerMessage::Fault { .. }).then_some(())
        })
        .await;
    check(&data);
    check(&logs);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Braucht nginx auf dem Rechner. Aufruf: `cargo test -p ep-server --test
/// temp_share -- --ignored nginx`.
#[cfg(unix)]
#[tokio::test]
#[ignore = "braucht nginx"]
async fn nginx_passes_files_on_without_a_temporary_file() {
    // nginx meldet jede Zwischendatei mit diesem Satz.
    const NOTICE: &str = "is buffered to a temporary file";
    let file = File::new("Film.mov", 60 * MIB);
    let (server, mut sender) = start(std::slice::from_ref(&file)).await;
    sender.share(&key(1)).await;
    let link = key(1).link();

    let folder = tempfile::TempDir::new().unwrap();
    let root = folder.path().display();
    let port = {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    };
    // Der zweite Server übergeht die Angabe von uns. Daran zeigt sich, dass der
    // Test eine Zwischendatei auch wirklich bemerkt.
    let upstream = server.socket_address();
    let other = port.checked_add(1).unwrap();
    let config = format!(
        "daemon off; pid {root}/pid; error_log {root}/error.log warn;
         events {{}}
         http {{
           access_log off;
           client_body_temp_path {root}/body; proxy_temp_path {root}/proxy;
           fastcgi_temp_path {root}/f; uwsgi_temp_path {root}/u; scgi_temp_path {root}/s;
           server {{ listen 127.0.0.1:{port};
             location / {{ proxy_pass http://{upstream}; proxy_read_timeout 120s; }} }}
           server {{ listen 127.0.0.1:{other};
             location / {{ proxy_pass http://{upstream};
               proxy_ignore_headers X-Accel-Buffering; }} }}
         }}"
    );
    let path = folder.path().join("nginx.conf");
    fs::write(&path, config).unwrap();
    let child = Command::new("nginx")
        .arg("-e")
        .arg(folder.path().join("error.log"))
        .arg("-c")
        .arg(&path)
        .spawn()
        .unwrap();
    let nginx = Nginx(child);
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    eventually("nginx antwortet", async || {
        TcpStream::connect(address).await.ok()
    })
    .await;

    for (port, is_buffered) in [(port, false), (other, true)] {
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let download = get(address, &first_file(link), &[]).await;
        // Ein langsamer Empfänger. Sonst hätte nginx nichts zwischenzuspeichern.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let (content, is_complete) = download.read().await;
        assert!(is_complete && content == file.all());
        assert_eq!(sender.result().await, DownloadResult::Finished);
        let log = fs::read_to_string(folder.path().join("error.log")).unwrap();
        assert_eq!(log.contains(NOTICE), is_buffered, "{log}");
    }

    // Auch hinter nginx sieht ein Abbruch nicht wie fertig aus.
    sender.allow_only(5);
    let download = get(address, &first_file(link), &[]).await;
    sender.send(&DeviceMessage::End { link });
    assert!(!download.read().await.1);
    drop(nginx);
}

#[cfg(unix)]
struct Nginx(Child);

#[cfg(unix)]
impl Drop for Nginx {
    fn drop(&mut self) {
        // Mit `kill` allein liefen die Arbeitsprozesse weiter.
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn devices_learn_the_local_address_and_only_admins_change_it() {
    let local = "/api/local-address";
    let (server, mut sender) = start(&[]).await;
    let address = server.socket_address();
    let next = async |sender: &mut Sender| {
        let find = |message: &ServerMessage| match message {
            ServerMessage::LocalAddress { address } => Some(address.clone()),
            _ => None,
        };
        sender.wait_for("Adresse im lokalen Netz", find).await
    };
    assert_eq!(next(&mut sender).await, None);

    let (alex, kim) = (server.cookie(ALEX).await, server.cookie(KIM).await);
    let call = async |method: &str, cookie: &str, body: &str| {
        let headers = [("Cookie", cookie), ("Content-Type", "application/json")];
        let reply = request(address, method, local, &headers, body).await;
        let status = reply.status;
        let text = if status == 204 {
            String::new()
        } else {
            reply.text().await
        };
        (status, text)
    };
    let lan = r#"{"address":"https://LAN.example.com:443/"}"#;
    for (cookie, status) in [("", 401), (alex.as_str(), 403)] {
        for method in ["GET", "PUT", "DELETE"] {
            assert_eq!(call(method, cookie, lan).await.0, status, "{method}");
        }
    }
    let wrong = r#"{"address":"http://lan.example.com"}"#;
    for (body, status) in [(wrong, 422), ("{}", 422), (r#"{"address":null}"#, 422)] {
        assert_eq!(call("PUT", &kim, body).await.0, status, "{body}");
    }
    let nothing = r#"{"address":null}"#;
    assert_eq!(call("GET", &kim, "").await, (200, nothing.to_owned()));
    // Nichts davon hat etwas geändert, sonst käme hier zuerst eine Nachricht.
    let saved = (200, r#"{"address":"https://lan.example.com"}"#.to_owned());
    assert_eq!(call("PUT", &kim, lan).await, saved);
    assert_eq!(call("GET", &kim, "").await, saved);
    let expected = Some("https://lan.example.com".to_owned());
    assert_eq!(next(&mut sender).await, expected);

    // Wer sich später verbindet, erfährt sie zuerst.
    let mut later = Sender::connect(address, &alex, &[]).await;
    let first = later.news.recv().await.unwrap();
    assert!(first == ServerMessage::LocalAddress { address: expected });

    assert_eq!(call("DELETE", &kim, "").await.0, 204);
    assert_eq!(next(&mut sender).await, None);
    assert_eq!(next(&mut later).await, None);
}
