//! Steht allein in dieser Datei, damit kein anderer Test im selben Prozess die
//! Messung des Arbeitsspeichers verfälscht.
#![cfg(target_os = "linux")]

mod common;

use std::fs;

use common::{Device, KIM, Server, eventually};
use ep_core::{FileContent, FileName, FileNode, Id};
use ep_store::ContentHash;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const PROJECT: Id = Id::from_u128(10);
const PLAN: Id = Id::from_u128(101);
const PART: usize = 8 << 20;
const PARTS: usize = 64;
const SIZE: usize = PART * PARTS;
/// Ein Viertel der Datei. Der Test selbst braucht davon auch etwas.
const MAX_MEMORY: u64 = 128 << 20;

/// Höchster Verbrauch des Prozesses seit seinem Start, in Bytes.
fn peak_memory() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:"));
    let kib = line.and_then(|line| line.split_whitespace().nth(1));
    kib.unwrap().parse::<u64>().unwrap() * 1024
}

async fn send(server: &Server, cookie: &str, request: &str, body: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(server.socket_address()).await.unwrap();
    let head = format!(
        "{request} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nCookie: {cookie}\r\n\
         Content-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    stream
}

#[tokio::test]
async fn half_a_gigabyte_never_fills_the_memory() {
    let server = Server::start(&[]).await;
    let cookie = server.cookie(KIM).await;
    // Alle Teile sind gleich. Für den Speicher macht das keinen Unterschied.
    let part = common::noise(PART, 1);
    let hash = {
        let whole = (0..PARTS).fold(Box::new(std::io::empty()) as Box<dyn std::io::Read>, {
            |before, _| Box::new(std::io::Read::chain(before, part.as_slice()))
        });
        ContentHash::of_reader(whole).unwrap()
    };
    let checksum = ContentHash::of(&part);
    for number in 0..PARTS {
        let offset = number * PART;
        let request = format!(
            "PUT /api/files/upload?hash={hash}&size={SIZE}&offset={offset}&checksum={checksum}"
        );
        let mut answer = String::new();
        let mut stream = send(&server, &cookie, &request, &part).await;
        stream.read_to_string(&mut answer).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }

    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    let content = FileContent {
        hash: *hash.as_bytes(),
        size: SIZE as u64,
    };
    for action in FileNode::create_file(&FileName::new("Film.mov").unwrap(), None, content) {
        kim.change(FileNode::object(PROJECT, PLAN), action).await;
    }
    eventually("die Datei steht im Verlauf", async || {
        kim.waiting().await.is_empty().then_some(())
    })
    .await;

    let request = format!("GET /api/files/content?project={PROJECT}&entry={PLAN}");
    let mut stream = send(&server, &cookie, &request, b"").await;
    let mut buffer = vec![0; 1 << 16];
    let mut received = 0;
    loop {
        let count = stream.read(&mut buffer).await.unwrap();
        if count == 0 {
            break;
        }
        received += count;
    }
    assert!(received > SIZE, "nur {received} Bytes angekommen");
    let peak = peak_memory();
    assert!(peak < MAX_MEMORY, "{} MiB belegt", peak >> 20);
}
