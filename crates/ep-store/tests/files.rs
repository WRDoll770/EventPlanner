use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::PathBuf,
    sync::Barrier,
    thread,
    time::{Duration, SystemTime},
};

use ep_core::Id;
use ep_store::{ContentHash, FileLimits, FileStore, FileStoreError, StoredFile, Upload};
use proptest::prelude::*;
use tempfile::TempDir;

const ROOMY: FileLimits = FileLimits {
    max_file: 1 << 20,
    max_total: 1 << 30,
};
const TEXT: &[u8] = b"Beispielinhalt einer Datei";

fn id(number: u128) -> Id {
    Id::from_u128(number)
}

fn open(folder: &TempDir) -> FileStore {
    FileStore::open(folder.path(), ROOMY).unwrap()
}

fn start(files: &FileStore, number: u128, content: &[u8]) -> Upload {
    files
        .upload(id(number), ContentHash::of(content), content.len() as u64)
        .unwrap()
}

/// Sendet alles, was noch fehlt, in kleinen Teilen.
fn send_rest(upload: &mut Upload, content: &[u8]) {
    let start = usize::try_from(upload.received()).unwrap();
    for part in content[start..].chunks(7) {
        upload
            .write_part(upload.received(), part, ContentHash::of(part))
            .unwrap();
    }
}

fn put(files: &FileStore, number: u128, content: &[u8]) -> StoredFile {
    let mut upload = start(files, number, content);
    send_rest(&mut upload, content);
    upload.finish().unwrap()
}

fn read(file: &StoredFile) -> Vec<u8> {
    let mut bytes = Vec::new();
    file.open().unwrap().read_to_end(&mut bytes).unwrap();
    bytes
}

fn names(folder: &TempDir, part: &str) -> Vec<PathBuf> {
    fs::read_dir(folder.path().join(part))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

#[test]
fn stored_file_can_be_read_after_restart() {
    let folder = TempDir::new().unwrap();
    for content in [TEXT, b""] {
        let stored = put(&open(&folder), 1, content);
        assert_eq!(stored.hash(), ContentHash::of(content));
        drop(stored);

        let found = open(&folder).find(ContentHash::of(content)).unwrap();
        let found = found.unwrap();
        assert_eq!(found.size(), content.len() as u64);
        assert_eq!(read(&found), content);
    }
    assert!(names(&folder, "uploads").is_empty());
}

#[test]
fn interrupted_upload_continues_after_restart() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let mut upload = start(&files, 1, TEXT);
    upload
        .write_part(0, &TEXT[..10], ContentHash::of(&TEXT[..10]))
        .unwrap();
    drop(upload);
    drop(files);

    let files = open(&folder);
    assert!(files.find(ContentHash::of(TEXT)).unwrap().is_none());
    let mut upload = start(&files, 1, TEXT);
    assert_eq!(upload.received(), 10);
    send_rest(&mut upload, TEXT);
    assert_eq!(read(&upload.finish().unwrap()), TEXT);
}

#[test]
fn unfinished_upload_is_never_accepted() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let mut upload = start(&files, 1, TEXT);
    upload
        .write_part(0, &TEXT[..10], ContentHash::of(&TEXT[..10]))
        .unwrap();
    assert!(matches!(
        upload.finish(),
        Err(FileStoreError::Incomplete { received: 10, size }) if size == TEXT.len() as u64
    ));
    assert!(files.find(ContentHash::of(TEXT)).unwrap().is_none());
    assert_eq!(start(&files, 1, TEXT).received(), 10);
}

#[test]
fn damaged_part_is_refused_and_can_be_sent_again() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let mut upload = start(&files, 1, TEXT);
    let part = &TEXT[..10];
    let mut damaged = part.to_vec();
    damaged[3] ^= 1;

    let result = upload.write_part(0, &damaged, ContentHash::of(part));
    assert!(matches!(result, Err(FileStoreError::DamagedPart)));
    assert_eq!(upload.received(), 0);

    send_rest(&mut upload, TEXT);
    assert_eq!(read(&upload.finish().unwrap()), TEXT);
}

#[test]
fn damage_on_disk_is_found_before_the_file_counts_as_complete() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let mut upload = start(&files, 1, TEXT);
    send_rest(&mut upload, TEXT);
    drop(upload);
    let mut damaged = TEXT.to_vec();
    damaged[3] ^= 1;
    fs::write(&names(&folder, "uploads")[0], damaged).unwrap();

    let upload = start(&files, 1, TEXT);
    assert_eq!(upload.received(), TEXT.len() as u64);
    assert!(matches!(upload.finish(), Err(FileStoreError::DamagedFile)));
    assert!(files.find(ContentHash::of(TEXT)).unwrap().is_none());
    assert_eq!(files.used(), 0);

    assert_eq!(read(&put(&files, 1, TEXT)), TEXT);
}

#[test]
fn parts_must_follow_each_other_and_fit_the_size() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let mut upload = start(&files, 1, b"abcd");
    let mut write = |offset, part: &[u8]| upload.write_part(offset, part, ContentHash::of(part));

    write(0, b"ab").unwrap();
    for offset in [0, 1, 3, u64::MAX] {
        assert!(matches!(
            write(offset, b"c"),
            Err(FileStoreError::WrongOffset { expected: 2 })
        ));
    }
    assert!(matches!(
        write(2, b"cde"),
        Err(FileStoreError::TooMuchData { size: 4 })
    ));
    write(2, b"cd").unwrap();
    upload.finish().unwrap();
}

#[test]
fn simultaneous_uploads_of_the_same_file_store_it_once() {
    const COUNT: usize = 8;
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let barrier = Barrier::new(COUNT);
    thread::scope(|scope| {
        for number in 0..COUNT {
            let (files, barrier) = (&files, &barrier);
            scope.spawn(move || {
                let mut upload = start(files, number as u128, TEXT);
                barrier.wait();
                send_rest(&mut upload, TEXT);
                barrier.wait();
                assert_eq!(read(&upload.finish().unwrap()), TEXT);
            });
        }
    });
    assert_eq!(names(&folder, "contents").len(), 1);
    assert!(names(&folder, "uploads").is_empty());
    assert_eq!(files.used(), TEXT.len() as u64);
}

#[test]
fn same_upload_cannot_run_twice_at_once() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let upload = start(&files, 1, TEXT);
    let again = files.upload(id(1), ContentHash::of(TEXT), TEXT.len() as u64);
    assert!(matches!(again, Err(FileStoreError::UploadBusy)));
    drop(upload);
    start(&files, 1, TEXT);
}

#[test]
fn limits_are_enforced_and_space_is_given_back() {
    let folder = TempDir::new().unwrap();
    let limits = FileLimits {
        max_file: 6,
        max_total: 10,
    };
    let files = FileStore::open(folder.path(), limits).unwrap();
    let upload = |number, content: &[u8]| {
        files.upload(id(number), ContentHash::of(content), content.len() as u64)
    };

    assert!(matches!(
        upload(1, b"1234567"),
        Err(FileStoreError::FileTooLarge { size: 7, limit: 6 })
    ));
    let first = upload(1, b"123456").unwrap();
    // Der Platz ist schon reserviert, bevor Daten ankommen.
    assert!(matches!(
        upload(2, b"12345"),
        Err(FileStoreError::LimitReached {
            size: 5,
            available: 4
        })
    ));
    drop(upload(2, b"1234").unwrap());
    assert_eq!(files.used(), 10);

    first.discard().unwrap();
    assert_eq!(files.used(), 4);
    // Fortsetzen reserviert nicht noch einmal.
    drop(upload(2, b"1234").unwrap());
    assert_eq!(files.used(), 4);
    drop(put(&files, 3, b"123456"));
    drop(files);

    // Auch nach einem Neustart zählt alles mit.
    let files = FileStore::open(folder.path(), limits).unwrap();
    assert_eq!(files.used(), 10);
}

/// `/dev/full` meldet bei jedem Schreiben ein volles Laufwerk.
#[cfg(target_os = "linux")]
#[test]
fn full_disk_is_reported_and_upload_continues_later() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let mut upload = start(&files, 1, TEXT);
    let part = &TEXT[..10];
    upload.write_part(0, part, ContentHash::of(part)).unwrap();
    drop(upload);
    let path = names(&folder, "uploads").remove(0);
    let kept = folder.path().join("kept");
    fs::rename(&path, &kept).unwrap();
    std::os::unix::fs::symlink("/dev/full", &path).unwrap();

    let mut upload = start(&files, 1, TEXT);
    let result = upload.write_part(0, part, ContentHash::of(part));
    assert!(matches!(result, Err(FileStoreError::DiskFull(_))));
    assert_eq!(upload.received(), 0);
    drop(upload);

    fs::rename(&kept, &path).unwrap();
    let mut upload = start(&files, 1, TEXT);
    assert_eq!(upload.received(), 10);
    send_rest(&mut upload, TEXT);
    assert_eq!(read(&upload.finish().unwrap()), TEXT);
}

#[test]
fn names_on_disk_consist_only_of_numbers() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    // Auch ein Inhalt, der wie ein Pfad aussieht, ändert daran nichts.
    let content = b"../../etc/passwd";
    drop(start(&files, u128::MAX, content));
    drop(put(&files, 1, content));

    let hash = ContentHash::of(content);
    let upload = format!("{}-{hash}-{}", id(u128::MAX), content.len());
    assert_eq!(
        names(&folder, "uploads"),
        [folder.path().join("uploads").join(upload)]
    );
    assert_eq!(
        names(&folder, "contents"),
        [folder.path().join("contents").join(hash.to_string())]
    );
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
}

/// Damit zählt beim Aufräumen alles als alt.
fn tomorrow() -> SystemTime {
    SystemTime::now() + Duration::from_secs(86_400)
}

#[test]
fn foreign_files_are_ignored_and_kept() {
    let folder = TempDir::new().unwrap();
    drop(open(&folder));
    let foreign = ["contents/.DS_Store", "uploads/notiz.txt"].map(|name| folder.path().join(name));
    for path in &foreign {
        File::create(path).unwrap().write_all(b"x").unwrap();
    }

    let files = open(&folder);
    assert_eq!(files.used(), 0);
    let removed = files
        .start_cleanup()
        .remove_unused(&HashSet::new(), tomorrow());
    assert!(removed.unwrap().is_empty());
    assert_eq!(files.remove_stale_uploads(tomorrow()).unwrap(), 0);
    assert!(foreign.iter().all(|path| path.exists()));
}

#[test]
fn folder_can_only_be_open_once() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let stored = put(&files, 1, TEXT);
    drop(files);
    let second = FileStore::open(folder.path(), ROOMY);
    assert!(matches!(second, Err(FileStoreError::AlreadyOpen)));
    drop(stored);
    open(&folder);
}

#[test]
fn cleanup_removes_only_unused_contents() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let [used, held, unused] = [b"used", b"held", b"free"].map(|content| put(&files, 1, content));
    let in_use = HashSet::from([used.hash()]);
    let unused_hash = unused.hash();
    drop((used, unused));

    let cleanup = files.start_cleanup();
    assert_eq!(
        cleanup.find_unused(&in_use, tomorrow()).unwrap(),
        [unused_hash]
    );
    assert_eq!(
        cleanup.remove_unused(&in_use, tomorrow()).unwrap(),
        [unused_hash]
    );
    assert!(files.find(unused_hash).unwrap().is_none());
    assert_eq!(read(&held), b"held");
    assert_eq!(files.used(), 8);
}

#[test]
fn cleanup_keeps_what_arrived_recently() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let hash = put(&files, 1, TEXT).hash();
    let hour_ago = SystemTime::now() - Duration::from_secs(3600);
    let unused = HashSet::new();
    let removed = files.start_cleanup().remove_unused(&unused, hour_ago);
    assert!(removed.unwrap().is_empty());
    let removed = files.start_cleanup().remove_unused(&unused, tomorrow());
    assert_eq!(removed.unwrap(), [hash]);
}

/// Jemand verwendet einen Inhalt, nachdem das Aufräumen die Verwendungen schon
/// gelesen hat, und lässt ihn vor dem Entfernen wieder los.
#[test]
fn content_used_during_cleanup_is_kept() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let old = put(&files, 1, b"old").hash();
    let held = put(&files, 1, b"held");

    let cleanup = files.start_cleanup();
    let in_use = HashSet::new();
    drop(files.find(old).unwrap().unwrap());
    let held_hash = held.hash();
    drop(held);
    let new = put(&files, 1, b"new").hash();
    assert!(
        cleanup
            .remove_unused(&in_use, tomorrow())
            .unwrap()
            .is_empty()
    );

    for hash in [old, held_hash, new] {
        assert!(files.find(hash).unwrap().is_some());
    }
    let removed = files
        .start_cleanup()
        .remove_unused(&in_use, tomorrow())
        .unwrap();
    assert_eq!(removed.len(), 3);
    assert_eq!(files.used(), 0);
}

#[test]
fn damaged_content_is_repaired_by_a_new_upload() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    drop(put(&files, 1, TEXT));
    fs::write(&names(&folder, "contents")[0], b"kaputt").unwrap();
    drop(files);

    let files = open(&folder);
    assert_eq!(read(&put(&files, 2, TEXT)), TEXT);
    assert_eq!(files.used(), TEXT.len() as u64);
}

#[test]
fn stale_uploads_are_removed_but_active_ones_stay() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    drop(start(&files, 1, b"stale"));
    let active = start(&files, 2, b"active");

    let hour = Duration::from_secs(3600);
    let now = SystemTime::now();
    assert_eq!(files.remove_stale_uploads(now - hour).unwrap(), 0);
    assert_eq!(files.remove_stale_uploads(now + hour).unwrap(), 1);
    assert_eq!(files.used(), 6);
    active.discard().unwrap();
    assert_eq!(files.used(), 0);
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Put(u8),
    Find(u8),
    /// Speichert die Verwendung. Geht nur, solange der Inhalt gehalten wird.
    Use(u8),
    Release(u8),
    StopUsing(u8),
    StartCleanup,
    ReadUsage,
    Remove,
}

fn step() -> impl Strategy<Value = Step> {
    let content = 0..3_u8;
    prop_oneof![
        content.clone().prop_map(Step::Put),
        content.clone().prop_map(Step::Find),
        content.clone().prop_map(Step::Use),
        content.clone().prop_map(Step::Release),
        content.prop_map(Step::StopUsing),
        Just(Step::StartCleanup),
        Just(Step::ReadUsage),
        Just(Step::Remove),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Egal in welcher Reihenfolge: Was verwendet oder gehalten wird, bleibt.
    #[test]
    fn used_content_survives_every_order(steps in prop::collection::vec(step(), 1..40)) {
        let folder = TempDir::new().unwrap();
        let files = open(&folder);
        let mut held: [Option<StoredFile>; 3] = [None, None, None];
        let mut in_use = HashSet::new();
        let mut cleanup = None;
        let mut usage_read = None;

        for step in steps {
            match step {
                Step::Put(n) => held[usize::from(n)] = Some(put(&files, 1, &[n])),
                Step::Find(n) => held[usize::from(n)] = files.find(ContentHash::of(&[n])).unwrap(),
                Step::Use(n) => in_use.extend(held[usize::from(n)].as_ref().map(StoredFile::hash)),
                Step::Release(n) => held[usize::from(n)] = None,
                Step::StopUsing(n) => {
                    in_use.remove(&ContentHash::of(&[n]));
                }
                Step::StartCleanup => {
                    cleanup = Some(files.start_cleanup());
                    usage_read = None;
                }
                Step::ReadUsage if cleanup.is_some() => usage_read = Some(in_use.clone()),
                Step::ReadUsage => {}
                Step::Remove => {
                    if let Some(usage) = usage_read.take() {
                        cleanup.take().unwrap().remove_unused(&usage, tomorrow()).unwrap();
                    }
                }
            }
            let on_disk = names(&folder, "contents");
            for hash in held.iter().flatten().map(StoredFile::hash).chain(in_use.iter().copied()) {
                prop_assert!(on_disk.iter().any(|path| path.ends_with(hash.to_string())));
            }
            prop_assert_eq!(files.used(), on_disk.len() as u64);
        }
    }
}

#[test]
fn nothing_is_removed_while_everything_is_kept() {
    let folder = TempDir::new().unwrap();
    let files = open(&folder);
    let hash = put(&files, 1, TEXT).hash();
    let in_use = HashSet::new();

    // Auch ein Aufräumen, das schon vorher begonnen hat, entfernt nichts.
    let cleanup = files.start_cleanup();
    let (first, second) = (files.keep_all(), files.keep_all());
    assert!(
        cleanup
            .remove_unused(&in_use, tomorrow())
            .unwrap()
            .is_empty()
    );
    drop(first);
    assert!(
        files
            .start_cleanup()
            .remove_unused(&in_use, tomorrow())
            .unwrap()
            .is_empty()
    );

    // Angefangene Übertragungen gehören nicht dazu.
    let _unfinished = start(&files, 2, b"anderer Inhalt");
    let contents = second.contents().unwrap();
    assert_eq!(contents.len(), 1);
    assert_eq!(
        (contents[0].hash(), read(&contents[0])),
        (hash, TEXT.to_vec())
    );

    // Die Liste schützt ihre Inhalte auch allein.
    drop(second);
    assert!(
        files
            .start_cleanup()
            .remove_unused(&in_use, tomorrow())
            .unwrap()
            .is_empty()
    );
    drop(contents);
    assert_eq!(
        files
            .start_cleanup()
            .remove_unused(&in_use, tomorrow())
            .unwrap(),
        [hash]
    );
}
