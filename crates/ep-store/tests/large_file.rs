//! Steht allein in dieser Datei, damit kein anderer Test im selben Prozess die
//! Messung des Arbeitsspeichers verfälscht.
#![cfg(target_os = "linux")]

use std::{fs, io::Read, iter};

use ep_core::Id;
use ep_store::{ContentHash, FileLimits, FileStore};

const SIZE: u64 = 2 << 30;
const PART: usize = 8 << 20;
const MAX_MEMORY: u64 = 64 << 20;

/// Höchster Verbrauch des Prozesses seit seinem Start, in Bytes.
fn peak_memory() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:"));
    let kib: u64 = line
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap()
        .parse()
        .unwrap();
    kib * 1024
}

/// Füllt den Teil so, dass sich alle Teile unterscheiden.
fn fill(part: &mut [u8], number: u64) {
    part.fill(0x5a);
    part[..8].copy_from_slice(&number.to_le_bytes());
}

#[test]
fn two_gigabytes_never_fill_the_memory() {
    let folder = tempfile::tempdir().unwrap();
    let limits = FileLimits {
        max_file: SIZE,
        max_total: SIZE,
    };
    let files = FileStore::open(folder.path(), limits).unwrap();
    let count = SIZE / PART as u64;
    let mut part = vec![0; PART];

    let hash = {
        let mut number = 0;
        let parts = iter::from_fn(|| {
            (number < count).then(|| {
                fill(&mut part, number);
                number += 1;
                std::io::Cursor::new(part.clone())
            })
        });
        ContentHash::of_reader(Chain(parts, None)).unwrap()
    };

    let mut upload = files.upload(Id::from_u128(1), hash, SIZE).unwrap();
    for number in 0..count {
        fill(&mut part, number);
        upload
            .write_part(upload.received(), &part, ContentHash::of(&part))
            .unwrap();
    }
    let stored = upload.finish().unwrap();
    assert_eq!(stored.size(), SIZE);
    assert_eq!(
        ContentHash::of_reader(stored.open().unwrap()).unwrap(),
        hash
    );

    let peak = peak_memory();
    assert!(peak < MAX_MEMORY, "{peak} Bytes Arbeitsspeicher belegt");
}

/// Liest mehrere Quellen nacheinander.
struct Chain<I, R>(I, Option<R>);

impl<R: Read, I: Iterator<Item = R>> Read for Chain<I, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.1.is_none() {
                self.1 = self.0.next();
            }
            let Some(current) = &mut self.1 else {
                return Ok(0);
            };
            match current.read(buffer)? {
                0 => self.1 = None,
                count => return Ok(count),
            }
        }
    }
}
