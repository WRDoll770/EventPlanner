//! Der Download eines Empfängers.

use std::{
    error::Error,
    fmt,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode,
        header::{
            ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
            CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_RANGE, RANGE, X_CONTENT_TYPE_OPTIONS,
        },
    },
    response::{IntoResponse, Response},
};
use ep_core::{Chunk, Download, DownloadStopped, FileStamp, NextStep};
use ep_sync::temp_share::{DownloadResult, Link, ReadProblem};
use futures_util::Stream;
use tokio::{sync::mpsc, time::timeout};

use super::{
    page::{self, access_from},
    relay::{NotAvailable, Part, Pending, Slot},
};
use crate::server::AppState;

/// So lange darf das Gerät vor dem Beginn brauchen, um die Datei zu öffnen.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// So lange darf ein einzelnes Stück dauern, beim Gerät und beim Empfänger. Lang
/// genug für viele gleichzeitige Downloads über eine langsame Leitung.
const STALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// In so großen Teilen bekommt der Empfänger ein Stück. Kleiner als der Puffer von
/// HTTP, damit dort nie viel wartet.
const PIECE: usize = 64 * 1024;

/// nginx speichert große Antworten sonst auf der Festplatte zwischen.
const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");

pub async fn download(
    State(state): State<AppState>,
    Path((link, file)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Ok(link) = link.parse::<Link>() else {
        return page::not_available(&state, None, NotAvailable::NotFound);
    };
    match begin(&state, link, &file, &headers).await {
        Ok(started) => started.into_response(method == Method::HEAD),
        Err(reason) => page::not_available(&state, Some(link), reason),
    }
}

struct Started {
    slot: Slot,
    download: Download,
    file: FileStamp,
    name: String,
}

async fn begin(
    state: &AppState,
    link: Link,
    file: &str,
    headers: &HeaderMap,
) -> Result<Started, NotAvailable> {
    let relay = &state.temp_shares;
    let file: usize = file.parse().map_err(|_| NotAvailable::NotFound)?;
    let password = relay.check_access(link, access_from(headers));
    let slot = relay.reserve(link, file, password)?;

    // Erst nachsehen, ob es die Datei noch gibt und wie groß sie jetzt ist.
    let nothing = Chunk {
        start: 0,
        length: 0,
    };
    let mut pending = slot.request(nothing);
    let part = timeout(START_TIMEOUT, pending.part())
        .await
        .map_err(|_| NotAvailable::DeviceSilent)?
        .ok_or(NotAvailable::NotFound)?;
    let (stamp, _) = part.map_err(|_| NotAvailable::Unreadable)?;

    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    // Eine geänderte Datei beginnt von vorn, sonst mischten sich alte und neue Teile.
    let is_same = match headers.get(IF_RANGE) {
        None => true,
        Some(tag) => tag.as_bytes() == etag(stamp).as_bytes(),
    };
    let range = header(RANGE).filter(|_| is_same);
    let download = slot.start(password, stamp, range)?;
    let overview = relay.overview(link).ok_or(NotAvailable::NotFound)?;
    let name = overview.files.into_iter().nth(file);
    Ok(Started {
        slot,
        download,
        file: stamp,
        name: name.ok_or(NotAvailable::NotFound)?.name,
    })
}

/// Ändert sich mit jeder Änderung der Datei.
fn etag(file: FileStamp) -> String {
    let modified_at = file.modified_at.as_unix_millis();
    format!("\"{:x}-{modified_at:x}\"", file.size)
}

impl Started {
    fn into_response(self, is_head: bool) -> Response {
        let Self {
            mut slot,
            download,
            file,
            name,
        } = self;
        let range = download.range();
        let length = range.end() - range.start();
        let mut headers = HeaderMap::new();
        let mut set = |name, value: String| {
            let value = HeaderValue::try_from(value).expect("besteht nur aus ASCII-Zeichen");
            headers.insert(name, value);
        };
        // Der Browser soll die Datei immer speichern und nie anzeigen. Sonst liefe
        // eine geteilte HTML-Seite unter der Adresse dieses Servers.
        set(CONTENT_DISPOSITION, disposition(&name));
        set(CONTENT_TYPE, "application/octet-stream".to_owned());
        set(X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned());
        set(
            CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; frame-ancestors 'none'".to_owned(),
        );
        // Auch kein Proxy darf die Datei behalten oder umpacken.
        set(CACHE_CONTROL, "no-store, no-transform".to_owned());
        set(X_ACCEL_BUFFERING, "no".to_owned());
        set(ETAG, etag(file));
        set(ACCEPT_RANGES, "bytes".to_owned());
        // Fehlt am Ende etwas, erkennt der Browser daran den Abbruch.
        set(CONTENT_LENGTH, length.to_string());
        let status = if range.is_partial() {
            let last = range.end() - 1;
            let text = format!("bytes {}-{last}/{}", range.start(), file.size);
            set(CONTENT_RANGE, text);
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };
        if !is_head {
            slot.announce(range);
        }
        let body = if is_head || length == 0 {
            slot.finish(DownloadResult::Finished);
            Body::empty()
        } else {
            let (sender, pieces) = mpsc::channel(1);
            let taken = Arc::new(AtomicU64::new(0));
            let transfer = Transfer {
                slot,
                download,
                pieces: sender,
                taken: Arc::clone(&taken),
            };
            tokio::spawn(transfer.run());
            Body::from_stream(Pieces {
                pieces,
                taken,
                length,
            })
        };
        (status, headers, body).into_response()
    }
}

/// Der Name in zwei Formen: für alte Programme nur mit ASCII, dahinter der echte.
fn disposition(name: &str) -> String {
    let simple: String = name
        .chars()
        .map(|character| match character {
            '"' | '\\' | '%' => '_',
            ' '..='~' => character,
            _ => '_',
        })
        .collect();
    let mut exact = String::new();
    for byte in name.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                exact.push(byte.into());
            }
            _ => exact.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("attachment; filename=\"{simple}\"; filename*=UTF-8''{exact}")
}

/// Holt die Stücke beim Gerät und reicht sie weiter.
struct Transfer {
    slot: Slot,
    download: Download,
    pieces: mpsc::Sender<Bytes>,
    /// So viele Bytes hat der Empfänger abgenommen.
    taken: Arc<AtomicU64>,
}

impl Transfer {
    async fn run(mut self) {
        let range = self.download.range();
        let recipient = self.pieces.clone();
        let result = tokio::select! {
            result = self.transfer() => result,
            () = recipient.closed() => DownloadResult::RecipientGone,
        };
        // Nach dem letzten Byte legt der Empfänger sofort auf. Das ist kein Abbruch.
        let is_complete = self.taken.load(Ordering::SeqCst) == range.end() - range.start();
        self.slot.finish(if is_complete {
            DownloadResult::Finished
        } else {
            result
        });
    }

    async fn transfer(&mut self) -> DownloadResult {
        // Schon angeforderte Stücke in ihrer Reihenfolge, höchstens 4 MiB.
        let mut waiting: Vec<(Chunk, Pending)> = Vec::new();
        loop {
            match self.slot.next_step(&mut self.download) {
                NextStep::Request(chunk) => waiting.push((chunk, self.slot.request(chunk))),
                NextStep::Finished => return DownloadResult::Finished,
                NextStep::Stop(reason) => return stopped(reason),
                NextStep::Wait => {
                    let (chunk, pending) = waiting.remove(0);
                    if let Err(result) = self.pass_on(chunk, pending).await {
                        return result;
                    }
                }
            }
        }
    }

    async fn pass_on(&mut self, chunk: Chunk, mut pending: Pending) -> Result<(), DownloadResult> {
        let part: Part = timeout(STALL_TIMEOUT, pending.part())
            .await
            .map_err(|_| DownloadResult::Failed)?
            .ok_or(DownloadResult::ShareEnded)?;
        let (file, mut content) = part.map_err(|problem| match problem {
            ReadProblem::FileChanged => DownloadResult::FileChanged,
            ReadProblem::Unreadable => DownloadResult::Unreadable,
        })?;
        let received = Chunk {
            start: chunk.start,
            length: content.len() as u64,
        };
        self.slot
            .received(&mut self.download, received, file)
            .map_err(stopped)?;
        let ended = self.slot.ended().clone();
        while !content.is_empty() {
            let piece = content.split_to(content.len().min(PIECE));
            tokio::select! {
                // Zuerst, damit nach dem Beenden nichts mehr hinausgeht.
                biased;
                () = ended.cancelled() => return Err(DownloadResult::ShareEnded),
                room = timeout(STALL_TIMEOUT, self.pieces.reserve()) => match room {
                    Ok(Ok(room)) => room.send(piece),
                    _ => return Err(DownloadResult::RecipientGone),
                },
            }
        }
        // Wieder Platz heißt: Auch der letzte Teil ist abgenommen.
        tokio::select! {
            biased;
            () = ended.cancelled() => return Err(DownloadResult::ShareEnded),
            room = timeout(STALL_TIMEOUT, self.pieces.reserve()) => match room {
                Ok(Ok(_)) => {}
                _ => return Err(DownloadResult::RecipientGone),
            },
        }
        self.download.forwarded(chunk).map_err(stopped)?;
        self.slot.report_progress(chunk.start + chunk.length);
        Ok(())
    }
}

const fn stopped(reason: DownloadStopped) -> DownloadResult {
    match reason {
        DownloadStopped::ShareEnded => DownloadResult::ShareEnded,
        DownloadStopped::FileChanged => DownloadResult::FileChanged,
        DownloadStopped::UnexpectedChunk => DownloadResult::Failed,
    }
}

/// Der Inhalt der Antwort. Endet er zu früh, meldet er einen Fehler. Dann trennt
/// der Server die Verbindung, und der Download sieht nicht wie fertig aus.
struct Pieces {
    pieces: mpsc::Receiver<Bytes>,
    taken: Arc<AtomicU64>,
    length: u64,
}

impl Stream for Pieces {
    type Item = Result<Bytes, Incomplete>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.pieces.poll_recv(context).map(|piece| match piece {
            Some(piece) => {
                self.taken.fetch_add(piece.len() as u64, Ordering::SeqCst);
                Some(Ok(piece))
            }
            None if self.taken.load(Ordering::SeqCst) == self.length => None,
            None => Some(Err(Incomplete)),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Incomplete;

impl fmt::Display for Incomplete {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der Download ist abgebrochen")
    }
}

impl Error for Incomplete {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_break_out_of_the_header() {
        assert_eq!(
            disposition("Plan.pdf"),
            "attachment; filename=\"Plan.pdf\"; filename*=UTF-8''Plan.pdf"
        );
        assert_eq!(
            disposition("a\"; b=ü%.html"),
            "attachment; filename=\"a_; b=__.html\"; filename*=UTF-8''a%22%3B%20b%3D%C3%BC%25.html"
        );
    }
}
