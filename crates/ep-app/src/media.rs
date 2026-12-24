//! Ton und Video für die Oberfläche, immer nur in kleinen Stücken.
//!
//! Der Player der Oberfläche kann sich nicht selbst beim Hauptserver anmelden. Darum
//! fragt er die App, und die holt jedes Stück mit der Anmeldung der Person. Ob sie es
//! sehen darf, prüft der Hauptserver jedes Mal neu.
//!
//! Unter Windows und macOS fragt der Player über ein eigenes Schema, das nur im Fenster
//! der App gilt. `WebKitGTK` spielt darüber nichts ab, dort gibt es [`MediaServer`].

use std::{
    io,
    net::{Ipv4Addr, TcpListener},
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{
        HeaderMap, HeaderValue, Response, StatusCode, Uri,
        header::{
            ACCEPT_RANGES, ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_LENGTH,
            CONTENT_RANGE, CONTENT_TYPE, ETAG, HOST, IF_RANGE, ORIGIN, RANGE,
            X_CONTENT_TYPE_OPTIONS,
        },
    },
    routing::get,
    serve,
};
use ep_core::{ByteRange, FileContent, FileName, Id, ObjectRef, Preview};
use futures_util::stream;
use reqwest::Url;
use sha2::{Digest, Sha256};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
    time::sleep,
};

use crate::{
    AppError, Backend,
    browser_login::random_text,
    lan_files::{LanFile, LanFiles},
    offline_files::Copy,
    server::etag,
};

/// So viel holt die App auf einmal. Mehr liegt nie im Speicher.
const PIECE: u64 = 1024 * 1024;

/// So viel bekommt der Player für ein Vorschaubild sofort. Danach kommt ein Stück nach
/// jeder Pause. `WebKitGTK` lädt sonst, so schnell es geht, bis die Liste das Bild hat.
const THUMBNAIL_START: u64 = 8 * PIECE;
const THUMBNAIL_PAUSE: Duration = Duration::from_millis(100);

/// So nennt sich die Oberfläche der App in ihren Anfragen.
const OWN_PAGE: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};

/// Eine Datei, die der Player abspielen will.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaFile {
    /// Aus einem Projekt. Ohne `version` ist es die geltende Fassung.
    Project {
        file: ObjectRef,
        version: Option<Id>,
    },
    /// An einer Chat-Nachricht.
    Attachment { message: Id, number: usize },
}

impl MediaFile {
    /// Liest dieselbe Adresse, die auch die Website beim Hauptserver benutzt. So kommt
    /// hierüber niemand an andere Teile seiner Schnittstelle.
    fn from_address(address: &str) -> Option<Self> {
        let url = Url::parse("http://localhost/").ok()?.join(address).ok()?;
        let value = |wanted: &str| {
            let mut pairs = url.query_pairs();
            pairs.find_map(|(name, value)| (name == wanted).then_some(value))
        };
        let id = |name| value(name)?.parse::<Id>().ok();
        match url.path() {
            "/api/files/content" => Some(Self::Project {
                file: ObjectRef {
                    project: id("project")?,
                    object: id("entry")?,
                },
                version: match value("version") {
                    Some(version) => Some(version.parse().ok()?),
                    None => None,
                },
            }),
            "/api/chat/content" => Some(Self::Attachment {
                message: id("message")?,
                number: value("attachment")?.parse().ok()?,
            }),
            _ => None,
        }
    }
}

/// Ein Stück einer Datei.
struct Piece {
    content: Vec<u8>,
    /// Größe der ganzen Datei.
    size: u64,
    media_type: HeaderValue,
    /// Ändert sich, sobald es eine neue Fassung gibt.
    etag: Option<HeaderValue>,
}

enum Failure {
    App(AppError),
    /// So weit reicht die Datei nicht.
    OutOfRange,
}

impl From<AppError> for Failure {
    fn from(error: AppError) -> Self {
        Self::App(error)
    }
}

impl Failure {
    const fn status(&self) -> StatusCode {
        match self {
            Self::OutOfRange => StatusCode::RANGE_NOT_SATISFIABLE,
            Self::App(AppError::NotSignedIn) => StatusCode::UNAUTHORIZED,
            Self::App(AppError::NoAttachment | AppError::HandedOver) => StatusCode::NOT_FOUND,
            Self::App(_) => StatusCode::BAD_GATEWAY,
        }
    }
}

/// Holt höchstens `length` Bytes ab `start`.
async fn load(
    backend: &Backend,
    file: MediaFile,
    start: u64,
    length: u64,
) -> Result<Piece, Failure> {
    let length = length.clamp(1, PIECE);
    let copy = match file {
        MediaFile::Project { file, version } => backend.copy_here(file, version).await?,
        MediaFile::Attachment { message, number } => {
            backend.own_attachment(message, number).await?
        }
    };
    if let Some(copy) = copy {
        return read_copy(copy, start, length).await;
    }
    let at_pc = match file {
        MediaFile::Project {
            file,
            version: None,
        } => backend.lan_file(file).await?,
        MediaFile::Project { .. } => None,
        MediaFile::Attachment { message, number } => {
            backend.lan_attachment(message, number).await?
        }
    };
    if let Some((files, file)) = at_pc {
        let piece = match read_lan(&files, &file, start, length).await {
            Err(Failure::App(error)) => backend.unless_bridged(Err(error)).await?,
            piece => return piece,
        };
        if let Some(piece) = piece {
            return Ok(piece);
        }
    }
    let last = start.saturating_add(length - 1);
    let response = backend.media_part(file, start, last).await?;
    if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
        return Err(Failure::OutOfRange);
    }
    let headers = response.headers();
    let size = headers.get(CONTENT_RANGE).and_then(|range| {
        let (begin, size) = range.to_str().ok()?.split_once('/')?;
        begin
            .starts_with(&format!("bytes {start}-"))
            .then(|| size.parse().ok())?
    });
    let size = size.ok_or(AppError::NoPlanner)?;
    let is_media = |kind: &&HeaderValue| {
        let kind = kind.as_bytes();
        kind.starts_with(b"audio/") || kind.starts_with(b"video/")
    };
    // Bilder und Texte gehen andere Wege.
    let media_type = headers.get(CONTENT_TYPE).filter(is_media).cloned();
    let media_type = media_type.ok_or(AppError::NoAttachment)?;
    let etag = headers.get(ETAG).cloned();
    let content = crate::server::read_content(response, PIECE as usize).await?;
    if content.is_empty() {
        return Err(AppError::NoPlanner.into());
    }
    Ok(Piece {
        content,
        size,
        media_type,
        etag,
    })
}

/// Dasselbe aus einer Kopie auf diesem Rechner. Der `ETag` ist der des Servers, damit
/// der Player mittendrin zwischen beiden wechseln kann.
async fn read_copy(copy: Copy, start: u64, length: u64) -> Result<Piece, Failure> {
    let Copy {
        path,
        name,
        content: FileContent { size, .. },
    } = copy;
    let media_type = media_type(&name)?;
    if start >= size {
        return Err(Failure::OutOfRange);
    }
    let reading = async {
        let mut file = File::open(&path).await?;
        file.seek(SeekFrom::Start(start)).await?;
        let mut content = Vec::new();
        file.take(length).read_to_end(&mut content).await?;
        Ok::<_, io::Error>(content)
    };
    let content = reading.await.map_err(AppError::Folder)?;
    if content.is_empty() {
        return Err(AppError::NoAttachment.into());
    }
    Ok(Piece {
        content,
        size,
        media_type,
        etag: Some(etag_of(copy.content)),
    })
}

/// Dasselbe vom temporären Server.
async fn read_lan(
    files: &LanFiles,
    file: &LanFile,
    start: u64,
    length: u64,
) -> Result<Piece, Failure> {
    let media_type = media_type(&file.name)?;
    let FileContent { size, .. } = file.content();
    if start >= size {
        return Err(Failure::OutOfRange);
    }
    let end = start.saturating_add(length).min(size);
    let content = files.open(file, start..end).await?.read_all().await?;
    Ok(Piece {
        content,
        size,
        media_type,
        etag: Some(etag_of(file.content())),
    })
}

/// Bilder und Texte gehen andere Wege.
fn media_type(name: &str) -> Result<HeaderValue, AppError> {
    let preview = FileName::new(name).ok().as_ref().and_then(Preview::of);
    match preview {
        Some(Preview::Audio(kind) | Preview::Video(kind)) => Ok(HeaderValue::from_static(kind)),
        _ => Err(AppError::NoAttachment),
    }
}

fn etag_of(content: FileContent) -> HeaderValue {
    HeaderValue::try_from(etag(content)).expect("nur Ziffern und Buchstaben")
}

/// Der erste Teil einer Antwort. Was danach noch fehlt, reicht bis `range.end()`.
struct Beginning {
    file: MediaFile,
    range: ByteRange,
    piece: Piece,
    /// Fragt die Oberfläche der App selbst?
    is_own_page: bool,
}

async fn begin(
    backend: &Backend,
    address: &str,
    request: &HeaderMap,
) -> Result<Beginning, Failure> {
    let file = MediaFile::from_address(address).ok_or(AppError::NoAttachment)?;
    let wanted = request.get(RANGE).and_then(|range| range.to_str().ok());
    let (start, length) = wanted.and_then(first_part).unwrap_or((0, PIECE));
    let mut piece = load(backend, file, start, length).await?;
    // Gibt es inzwischen eine neue Fassung, beginnt der Player von vorn.
    let is_same = |tag| Some(tag) == piece.etag.as_ref();
    let wanted = wanted.filter(|_| request.get(IF_RANGE).is_none_or(is_same));
    let range = ByteRange::from_header(wanted, piece.size).map_err(|_| Failure::OutOfRange)?;
    // Etwa bei `bytes=-500`. Wo das beginnt, zeigt erst die Größe.
    if range.start() != start {
        piece = load(backend, file, range.start(), PIECE).await?;
    }
    let length = usize::try_from(range.end() - range.start()).unwrap_or(usize::MAX);
    piece.content.truncate(length);
    let origin = request.get(ORIGIN);
    Ok(Beginning {
        file,
        range,
        piece,
        is_own_page: origin.is_some_and(|origin| origin == OWN_PAGE),
    })
}

/// Anfang und Länge aus `bytes=5-9` oder `bytes=5-`.
fn first_part(range: &str) -> Option<(u64, u64)> {
    let (first, last) = range.strip_prefix("bytes=")?.split_once('-')?;
    let first = first.parse().ok()?;
    let length = match last.parse::<u64>() {
        Ok(last) => last.checked_sub(first)?.saturating_add(1),
        Err(_) => PIECE,
    };
    Some((first, length))
}

fn headers(beginning: &Beginning, end: u64, is_partial: bool) -> HeaderMap {
    let (piece, start) = (&beginning.piece, beginning.range.start());
    let mut headers = HeaderMap::new();
    // Nur damit darf die Oberfläche ein Bild aus dem Video als Vorschau behalten.
    if beginning.is_own_page {
        let page = HeaderValue::from_static(OWN_PAGE);
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, page);
    }
    headers.insert(CONTENT_TYPE, piece.media_type.clone());
    headers.insert(CONTENT_LENGTH, (end - start).into());
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Sonst läge die Datei nach dem Abmelden noch auf der Festplatte.
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(etag) = &piece.etag {
        headers.insert(ETAG, etag.clone());
    }
    if is_partial {
        let text = format!("bytes {start}-{}/{}", end - 1, piece.size);
        let text = HeaderValue::try_from(text).expect("besteht nur aus ASCII-Zeichen");
        headers.insert(CONTENT_RANGE, text);
    }
    headers
}

fn answer<T: Default>(status: StatusCode, headers: HeaderMap, body: T) -> Response<T> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn refuse<T: Default>(status: StatusCode) -> Response<T> {
    answer(status, HeaderMap::new(), T::default())
}

/// Beantwortet eine Anfrage mit höchstens einem Stück, auch wenn der Player mehr will.
/// Den Rest fragt er danach selbst an. Für Systeme, auf denen eine Antwort als Ganzes
/// im Speicher stehen muss.
pub async fn media_piece(
    backend: Option<&Backend>,
    address: &str,
    request: &HeaderMap,
) -> Response<Vec<u8>> {
    // Die Oberfläche lädt immer zuerst ihre Daten.
    let Some(backend) = backend else {
        return refuse(StatusCode::NOT_FOUND);
    };
    match begin(backend, address, request).await {
        Ok(beginning) => {
            let end = beginning.range.start() + beginning.piece.content.len() as u64;
            let headers = headers(&beginning, end, true);
            answer(
                StatusCode::PARTIAL_CONTENT,
                headers,
                beginning.piece.content,
            )
        }
        Err(failure) => refuse(failure.status()),
    }
}

/// Gibt Ton und Video über eine Adresse auf dem eigenen Rechner an den Player.
///
/// Jedes Programm hier und jede Website im Browser könnte den Anschluss ansprechen.
/// Antwort bekommt nur, wer das Geheimnis in der Adresse kennt. Es gilt, solange die
/// App läuft, und steht nur im Speicher.
pub struct MediaServer {
    listener: TcpListener,
    host: String,
    secret: String,
}

struct Shared<F> {
    host: String,
    /// Prüfsumme des Geheimnisses. Wie lange ein Vergleich damit dauert, verrät nichts.
    secret: [u8; 32],
    backend: F,
}

impl MediaServer {
    /// Nur von diesem Rechner aus erreichbar. Den Anschluss sucht das System aus.
    pub fn bind() -> Result<Self, AppError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            host: listener.local_addr()?.to_string(),
            listener,
            secret: random_text()?,
        })
    }

    /// Endet mit `/`. Dahinter gehört der Pfad der Datei beim Hauptserver.
    pub fn address(&self) -> String {
        format!("http://{}/{}/", self.host, self.secret)
    }

    /// Läuft, bis die App endet. `backend` liefert `None`, solange die Daten noch nicht
    /// offen sind.
    pub async fn run(
        self,
        backend: impl Fn() -> Option<Backend> + Send + Sync + 'static,
    ) -> io::Result<()> {
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        let shared = Shared {
            host: self.host,
            secret: Sha256::digest(&self.secret).into(),
            backend,
        };
        let router = Router::new()
            .fallback(get(stream_media))
            .with_state(Arc::new(shared));
        serve(listener, router).await
    }
}

async fn stream_media<F: Fn() -> Option<Backend> + Send + Sync + 'static>(
    State(shared): State<Arc<Shared<F>>>,
    request: Request,
) -> Response<Body> {
    // Eine Website kann ihren eigenen Namen auf diesen Rechner zeigen lassen.
    let host = request.headers().get(HOST);
    let is_own = host.is_some_and(|host| host.as_bytes() == shared.host.as_bytes());
    let address = own_address(request.uri(), &shared.secret).filter(|_| is_own);
    let (Some(address), Some(backend)) = (address, (shared.backend)()) else {
        return refuse(StatusCode::NOT_FOUND);
    };
    match begin(&backend, &address, request.headers()).await {
        Ok(beginning) => stream_all(backend, beginning, is_for_thumbnail(&address)),
        Err(failure) => refuse(failure.status()),
    }
}

/// Der Teil der Adresse nach dem Geheimnis, falls es stimmt.
fn own_address(uri: &Uri, secret: &[u8; 32]) -> Option<String> {
    let address = uri.path_and_query()?.as_str().strip_prefix('/')?;
    let (given, address) = address.split_once('/')?;
    let given: [u8; 32] = Sha256::digest(given).into();
    (given == *secret).then(|| address.to_owned())
}

/// Die Dateiliste will nur ein Bild und kein ganzes Video.
fn is_for_thumbnail(address: &str) -> bool {
    address
        .split(['?', '&'])
        .any(|part| part == "thumbnail=true")
}

/// Holt das nächste Stück erst, wenn der Player das vorige abgenommen hat. Bei einer
/// Pause bleibt so keine Verbindung zum Hauptserver offen.
fn stream_all(backend: Backend, beginning: Beginning, is_for_thumbnail: bool) -> Response<Body> {
    let range = beginning.range;
    let headers = headers(&beginning, range.end(), range.is_partial());
    let Beginning { file, piece, .. } = beginning;
    let status = if range.is_partial() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let (etag, end) = (piece.etag, range.end());
    let start = (range.start(), Some(piece.content));
    let slow_from = range.start().saturating_add(THUMBNAIL_START);
    let pieces = stream::try_unfold(start, move |(start, loaded)| {
        let (backend, etag) = (backend.clone(), etag.clone());
        async move {
            if start >= end {
                return Ok(None);
            }
            let content = match loaded {
                Some(content) => content,
                None => {
                    if is_for_thumbnail && start >= slow_from {
                        sleep(THUMBNAIL_PAUSE).await;
                    }
                    let next = load(&backend, file, start, end - start).await;
                    // Sonst mischten sich zwei Fassungen.
                    let next = next.ok().filter(|next| next.etag == etag);
                    next.ok_or(io::ErrorKind::UnexpectedEof)?.content
                }
            };
            let next = start + content.len() as u64;
            Ok::<_, io::Error>(Some((content, (next, None))))
        }
    });
    answer(status, headers, Body::from_stream(pieces))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_contents_of_files_have_an_address() {
        let id = |number| Id::from_u128(number);
        let (one, two, three) = (id(1), id(2), id(3));
        let file = ObjectRef {
            project: one,
            object: two,
        };
        let project = format!("api/files/content?project={one}&entry={two}");
        for (address, found) in [
            (
                format!("{project}&show=true"),
                MediaFile::Project {
                    file,
                    version: None,
                },
            ),
            (
                format!("/{project}&version={three}&zone=Europe%2FBerlin&show=true"),
                MediaFile::Project {
                    file,
                    version: Some(three),
                },
            ),
            (
                format!("api/chat/content?message={one}&attachment=2&show=true"),
                MediaFile::Attachment {
                    message: one,
                    number: 2,
                },
            ),
        ] {
            assert_eq!(MediaFile::from_address(&address), Some(found), "{address}");
        }
        for foreign in [
            String::new(),
            "api/session".to_owned(),
            "api/files/content".to_owned(),
            format!("api/people?project={one}&entry={two}"),
            format!("api/files/content?project={one}"),
            format!("{project}&version=neu"),
            format!("api/chat/content?message={one}&attachment=-1"),
        ] {
            assert_eq!(MediaFile::from_address(&foreign), None, "{foreign}");
        }
    }

    #[test]
    fn first_part_follows_the_wish_of_the_player() {
        for (range, part) in [
            ("bytes=0-", Some((0, PIECE))),
            ("bytes=0-1", Some((0, 2))),
            ("bytes=7-7", Some((7, 1))),
            ("bytes=0-18446744073709551615", Some((0, u64::MAX))),
            ("bytes=-500", None),
            ("bytes=9-5", None),
            ("Zeilen=1-2", None),
            ("", None),
        ] {
            assert_eq!(first_part(range), part, "{range}");
        }
    }

    #[test]
    fn address_needs_the_secret() {
        let secret = Sha256::digest("abc").into();
        let read = |uri: &'static str| own_address(&Uri::from_static(uri), &secret);
        assert_eq!(read("/abc/api/x?a=b").as_deref(), Some("api/x?a=b"));
        for foreign in ["/", "/abc", "/abd/api/x", "//api/x", "/api/x?abc/"] {
            assert_eq!(read(foreign), None, "{foreign}");
        }
    }
}
