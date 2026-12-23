//! Hält die Verbindung zum Server, solange etwas geteilt wird, und liest ihm die
//! verlangten Teile der Dateien vor.

use std::time::Duration;

use ep_core::{FileStamp, WallTime};
use ep_sync::{
    Fault, Retry,
    temp_share::{
        CHECKSUM_BLOCK, DeviceMessage, OfferedFile, PATH, PartHeader, ReadProblem, ServerMessage,
    },
};
use ep_web_store::{local_time, random_bytes};
use futures_channel::mpsc::UnboundedReceiver;
use futures_util::{
    StreamExt,
    future::{Either, select},
};
use js_sys::{ArrayBuffer, Uint8Array};
use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use super::{Nudge, Sharing};
use crate::{
    browser::sleep,
    session::{Connection, Session},
    socket::{Outgoing, Socket, SocketEvent},
};

const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// So lange wartet die Seite mindestens zwischen zwei Versuchen.
const MIN_PAUSE: Duration = Duration::from_millis(500);

/// So viel liest die Seite auf einmal, um eine Prüfsumme zu berechnen.
const CHECKSUM_PART: u64 = 4 * 1024 * 1024;

enum End {
    /// Es wird nichts mehr geteilt.
    NothingToDo,
    Disconnected,
    Fault(Fault),
}

pub async fn run(sharing: Sharing, session: Session, mut nudges: UnboundedReceiver<Nudge>) {
    let mut retry = Retry::default();
    loop {
        while !sharing
            .shares
            .with_untracked(|shares| shares.needs_server())
        {
            if nudges.next().await.is_none() {
                return;
            }
        }
        let end = connect(sharing, &mut nudges, &mut retry).await;
        sharing.is_connected.set(false);
        let is_signed_out = matches!(end, End::Fault(Fault::NotSignedIn))
            || session.connection.get_untracked() == Connection::Expired;
        sharing.shares.update(|shares| {
            if is_signed_out {
                shares.signed_out();
            } else {
                shares.disconnected();
            }
        });
        sharing.problem.set(match end {
            End::Fault(fault) if !is_signed_out => Some(format!("{fault}.")),
            _ => None,
        });
        let is_done = matches!(end, End::NothingToDo);
        sharing.is_broken.set(!is_done);
        if is_done {
            continue;
        }
        let random = random_bytes().map_or(0, u32::from_ne_bytes);
        let pause = sleep(retry.next_pause(random));
        if let Either::Right(_) = select(Box::pin(pause), nudges.next()).await {
            sleep(MIN_PAUSE).await;
        }
    }
}

/// Verbindet und bedient den Server, bis die Verbindung endet.
async fn connect(
    sharing: Sharing,
    nudges: &mut UnboundedReceiver<Nudge>,
    retry: &mut Retry,
) -> End {
    let Some(mut socket) = Socket::open(PATH) else {
        return End::Disconnected;
    };
    let opened = select(Box::pin(socket.next()), Box::pin(sleep(SETUP_TIMEOUT))).await;
    let is_open = matches!(opened, Either::Left((SocketEvent::Open, _)));
    drop(opened);
    if !is_open {
        return End::Disconnected;
    }
    // Alles, was bis hierher wartet, steckt schon in der Begrüßung.
    while nudges.try_recv().is_ok() {}
    let greeting = sharing
        .shares
        .try_update(|shares| shares.greeting(local_time()));
    for message in greeting.unwrap_or_default() {
        socket.send(&message.to_json());
    }
    sharing.is_connected.set(true);
    sharing.is_broken.set(false);
    sharing.problem.set(None);
    loop {
        if !sharing
            .shares
            .with_untracked(|shares| shares.needs_server())
        {
            return End::NothingToDo;
        }
        let next = match select(Box::pin(socket.next()), nudges.next()).await {
            Either::Left((event, _)) => Either::Left(event),
            Either::Right((nudge, _)) => Either::Right(nudge),
        };
        match next {
            Either::Left(SocketEvent::Text(text)) => {
                let Ok(message) = ServerMessage::from_json(&text) else {
                    return End::Disconnected;
                };
                if let ServerMessage::Fault { fault } = message {
                    return End::Fault(fault);
                }
                retry.reset();
                handle(message, sharing, &socket);
            }
            Either::Left(_) => return End::Disconnected,
            Either::Right(Some(Nudge::Send(message))) => socket.send(&message.to_json()),
            Either::Right(Some(Nudge::Ended)) => {
                let ends = sharing.shares.try_update(|shares| shares.take_ends());
                for message in ends.unwrap_or_default() {
                    socket.send(&message.to_json());
                }
            }
            Either::Right(Some(Nudge::Reconnect) | None) => return End::Disconnected,
        }
    }
}

fn handle(message: ServerMessage, sharing: Sharing, socket: &Socket) {
    if let ServerMessage::LocalAddress { address } = message {
        sharing.local_address.set(address);
        return;
    }
    let (ServerMessage::Read {
        request,
        link,
        file,
        start,
        length,
    }
    | ServerMessage::Checksum {
        request,
        link,
        file,
        start,
        length,
    }) = message
    else {
        sharing
            .shares
            .update(|shares| shares.apply(&message, local_time()));
        return;
    };
    let wants_content = matches!(message, ServerMessage::Read { .. });
    let source = sharing.file(link, file);
    let outgoing = socket.outgoing();
    // Jede Antwort läuft für sich. So wartet die Frage nach Größe und Zeit nicht
    // auf Stücke, die gerade gelesen werden.
    spawn_local(async move {
        let result = if wants_content {
            read(source.as_ref(), start, length).await
        } else {
            checksum(source.as_ref(), start, length).await
        };
        match result {
            Ok((stamp, content)) => send_part(&outgoing, request, stamp, &content),
            Err(problem) => {
                // Wer erst laden will, taucht beim Absender sonst gar nicht auf.
                sharing
                    .shares
                    .update(|shares| shares.unreadable(link, file));
                outgoing.send(&DeviceMessage::Failed { request, problem }.to_json());
            }
        }
    });
}

fn send_part(outgoing: &Outgoing, request: u64, file: FileStamp, content: &Uint8Array) {
    let header = PartHeader { request, file }.frame(&[]);
    let frame = Uint8Array::new_with_length(PartHeader::LENGTH as u32 + content.length());
    frame.set(&Uint8Array::from(header.as_slice()), 0);
    frame.set(content, PartHeader::LENGTH as u32);
    outgoing.send_bytes(&frame);
}

/// Liest einen Teil der Datei. Hat sie sich seit der Auswahl geändert, lehnt der
/// Browser das Lesen ab. Größe und Zeit gelten deshalb für alles Gelesene.
async fn read(
    file: Option<&web_sys::File>,
    start: u64,
    length: u64,
) -> Result<(FileStamp, Uint8Array), ReadProblem> {
    let file = file.ok_or(ReadProblem::Unreadable)?;
    // Auch ohne verlangten Inhalt ein Byte lesen. Sonst fiele erst mitten im
    // Download auf, dass es die Datei so nicht mehr gibt.
    let bytes = read_bytes(file, start, length.max(1))
        .await
        .map_err(|_| ReadProblem::Unreadable)?;
    if length == 0 {
        return Ok((describe(file).stamp(), Uint8Array::new_with_length(0)));
    }
    if u64::from(bytes.length()) != length {
        return Err(ReadProblem::FileChanged);
    }
    Ok((describe(file).stamp(), bytes))
}

/// Berechnet die Prüfsumme eines Teils, siehe [`ServerMessage::Checksum`]. Nach jedem
/// Stück kommt die Seite wieder zum Zug.
async fn checksum(
    file: Option<&web_sys::File>,
    start: u64,
    length: u64,
) -> Result<(FileStamp, Uint8Array), ReadProblem> {
    if length > CHECKSUM_BLOCK {
        return Err(ReadProblem::Unreadable);
    }
    let stamp = file.map(describe).ok_or(ReadProblem::Unreadable)?.stamp();
    let mut hasher = blake3::Hasher::new();
    let end = start.saturating_add(length);
    let mut position = start;
    while position < end {
        let part = (end - position).min(CHECKSUM_PART);
        let (_, bytes) = read(file, position, part).await?;
        hasher.update(&bytes.to_vec());
        position += part;
    }
    let checksum = Uint8Array::from(hasher.finalize().as_bytes().as_slice());
    Ok((stamp, checksum))
}

async fn read_bytes(file: &web_sys::File, start: u64, length: u64) -> Result<Uint8Array, JsValue> {
    let end = start.saturating_add(length);
    let part = file.slice_with_f64_and_f64(start as f64, end as f64)?;
    let buffer = JsFuture::from(part.array_buffer()).await?;
    Ok(Uint8Array::new(buffer.unchecked_ref::<ArrayBuffer>()))
}

pub fn describe(file: &web_sys::File) -> OfferedFile {
    let modified_at = WallTime::from_unix_millis(file.last_modified() as u64);
    OfferedFile {
        name: file.name(),
        size: file.size() as u64,
        modified_at: modified_at.as_unix_millis(),
    }
}
