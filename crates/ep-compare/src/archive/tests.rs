use std::io::Write;

use proptest::prelude::*;
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;
use crate::{Comparison, FileKind, Text};

const STORED: CompressionMethod = CompressionMethod::Stored;
const DEFLATED: CompressionMethod = CompressionMethod::Deflated;

/// Beginn eines Eintrags im Verzeichnis und vor den Daten
const CENTRAL: &[u8] = b"PK\x01\x02";
const LOCAL: &[u8] = b"PK\x03\x04";

const SMALL: Limits = Limits {
    entries: 5,
    entry_bytes: 200_000,
    total_bytes: 700_000,
    depth: 2,
};

fn pack_with(method: CompressionMethod, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(method);
    for (path, content) in files {
        if path.ends_with('/') {
            writer.add_directory(*path, options).unwrap();
        } else {
            writer.start_file(*path, options).unwrap();
            writer.write_all(content).unwrap();
        }
    }
    writer.finish().unwrap().into_inner()
}

fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
    pack_with(DEFLATED, files)
}

/// Ersetzt überall gleich lange Bytes, für Archive, die kein ordentliches
/// Programm schreibt.
fn replace(content: &mut [u8], from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let mut found = false;
    for start in 0..=content.len() - from.len() {
        if content[start..].starts_with(from) {
            content[start..start + from.len()].copy_from_slice(to);
            found = true;
        }
    }
    assert!(found);
}

/// Überschreibt ein Feld hinter jeder Kennung.
fn patch(content: &mut [u8], signature: &[u8], offset: usize, bytes: &[u8]) {
    let starts: Vec<usize> = (0..content.len())
        .filter(|start| content[*start..].starts_with(signature))
        .collect();
    assert!(!starts.is_empty());
    for start in starts {
        content[start + offset..][..bytes.len()].copy_from_slice(bytes);
    }
}

fn small(content: &[u8]) -> Result<Archive<'_>, ArchiveError> {
    Archive::open_with(content.into(), SMALL, 0)
}

/// Kurzschrift: `=` gleich, `~` geändert, `-` entfernt, `+` neu.
fn show(old: &Archive<'_>, new: &Archive<'_>) -> Result<Vec<String>, ArchiveError> {
    let changes = old.compare(new)?;
    Ok(changes
        .iter()
        .map(|change| match change {
            EntryChange::Same { old, .. } => format!("={}", old.path),
            EntryChange::Changed { old, .. } => format!("~{}", old.path),
            EntryChange::Removed(entry) => format!("-{}", entry.path),
            EntryChange::Added(entry) => format!("+{}", entry.path),
        })
        .collect())
}

fn compare(old: &[u8], new: &[u8]) -> Result<Vec<String>, ArchiveError> {
    show(&Archive::open(old)?, &Archive::open(new)?)
}

fn paths<'e>(archive: &'e Archive<'_>) -> Vec<&'e str> {
    archive.entries().iter().map(|e| e.path.as_str()).collect()
}

#[test]
fn differences_are_listed_by_path() {
    let old = pack(&[
        ("models/", b""),
        ("weg.txt", b"alt"),
        ("scene.xml", b"<a/>"),
        ("gleich.txt", b"gleich"),
    ]);
    let new = pack(&[
        ("gleich.txt", b"gleich"),
        ("scene.xml", b"<b/>"),
        ("Neu.txt", b"neu"),
        ("models/", b""),
    ]);
    assert_eq!(
        compare(&old, &new).unwrap(),
        [
            "+Neu.txt",
            "=gleich.txt",
            "=models/",
            "~scene.xml",
            "-weg.txt"
        ]
    );
}

#[test]
fn other_compression_is_no_change() {
    let content = b"immer dasselbe ".repeat(10_000);
    let files: &[(&str, &[u8])] = &[("a", &content), ("leer", b"")];
    let (stored, deflated) = (pack_with(STORED, files), pack(files));
    assert_ne!(stored.len(), deflated.len());
    assert_eq!(compare(&stored, &deflated).unwrap(), ["=a", "=leer"]);

    let mut longer = content.clone();
    longer.push(b'!');
    let longer = pack(&[("a", &longer), ("leer", b"")]);
    assert_eq!(compare(&stored, &longer).unwrap(), ["~a", "=leer"]);
}

#[test]
fn entries_can_be_passed_on_to_the_text_comparison() {
    let (old, new) = (pack(&[("a.xml", b"x\n")]), pack(&[("a.xml", b"y\n")]));
    assert_eq!(FileKind::of(&old), FileKind::Zip);
    let (old, new) = (Archive::open(&old).unwrap(), Archive::open(&new).unwrap());
    let changes = old.compare(&new).unwrap();
    let [EntryChange::Changed { old: a, new: b }] = changes[..] else {
        panic!("{changes:?}");
    };
    let read = |archive: &Archive<'_>, entry| Text::read(&archive.read(entry).unwrap()).unwrap();
    assert!(!Comparison::new(&read(&old, a), &read(&new, b)).is_same());
}

// Seltsame Pfade

#[test]
fn dangerous_paths_are_only_text() {
    let mut content = pack(&[("xx/xx/boese", b"1"), ("Xetc/passwd", b"2"), ("C__x", b"3")]);
    replace(&mut content, b"xx/xx/boese", b"../../boese");
    replace(&mut content, b"Xetc/passwd", b"/etc/passwd");
    replace(&mut content, b"C__x", b"C:\\x");
    let archive = Archive::open(&content).unwrap();
    assert_eq!(paths(&archive), ["../../boese", "/etc/passwd", "C:\\x"]);
    assert_eq!(archive.read(&archive.entries()[0]).unwrap(), b"1");
    assert_eq!(archive.read(&archive.entries()[1]).unwrap(), b"2");
}

#[test]
fn entries_with_the_same_path_are_all_kept() {
    let mut old = pack(&[("a1", b"eins"), ("a2", b"zwei")]);
    replace(&mut old, b"a2", b"a1");
    let archive = Archive::open(&old).unwrap();
    assert_eq!(paths(&archive), ["a1", "a1"]);
    assert_eq!(archive.read(&archive.entries()[1]).unwrap(), b"zwei");

    let new = pack(&[("a1", b"eins")]);
    assert_eq!(compare(&old, &new).unwrap(), ["=a1", "-a1"]);
}

#[test]
fn links_are_not_followed() {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    writer.add_symlink("link", "/etc/passwd", options).unwrap();
    let content = writer.finish().unwrap().into_inner();
    let archive = Archive::open(&content).unwrap();
    let entry = &archive.entries()[0];
    assert_eq!(entry.kind, EntryKind::Link);
    assert_eq!(archive.read(entry).unwrap(), b"/etc/passwd");
    // Eine Datei mit demselben Inhalt ist etwas anderes.
    let file = pack(&[("link", b"/etc/passwd")]);
    assert_eq!(compare(&content, &file).unwrap(), ["~link"]);
}

// Grenzen

#[test]
fn number_of_entries_is_limited() {
    let names = ["1", "2", "3", "4", "5", "6"];
    let files: Vec<(&str, &[u8])> = names.iter().map(|name| (*name, &b""[..])).collect();
    assert!(small(&pack(&files[..5])).is_ok());
    assert_eq!(
        small(&pack(&files)).unwrap_err(),
        ArchiveError::TooManyEntries
    );
}

#[test]
fn size_of_an_entry_is_counted_while_unpacking() {
    let limit = SMALL.entry_bytes as usize;
    let too_large = |path: &str| ArchiveError::EntryTooLarge {
        path: path.to_owned(),
        limit: SMALL.entry_bytes,
    };
    let content = pack(&[("ok", &vec![0; limit]), ("gross", &vec![0; limit + 1])]);
    assert!(content.len() < 2_000);
    let archive = small(&content).unwrap();
    assert_eq!(archive.read(&archive.entries()[0]).unwrap().len(), limit);
    let error = archive.read(&archive.entries()[1]).unwrap_err();
    assert_eq!(error, too_large("gross"));

    // Beim Vergleich genauso, hier verschieden gepackt.
    let stored = pack_with(STORED, &[("gross", &vec![0; limit + 1])]);
    let deflated = pack(&[("gross", &vec![0; limit + 1])]);
    let error = show(&small(&stored).unwrap(), &small(&deflated).unwrap()).unwrap_err();
    assert_eq!(error, too_large("gross"));
}

/// Das Archiv behauptet eine falsche Größe. Zu viel entpackt wird trotzdem
/// nie, und falscher Inhalt wird nicht für richtig gehalten.
#[test]
fn wrong_sizes_in_the_archive_do_not_help() {
    let real = vec![0; 1_000_000];
    for claimed in [0u32, 10, 4_000_000_000] {
        let mut content = pack(&[("bombe", &real)]);
        patch(&mut content, CENTRAL, 24, &claimed.to_le_bytes());
        patch(&mut content, LOCAL, 22, &claimed.to_le_bytes());
        let archive = small(&content).unwrap();
        let entry = &archive.entries()[0];
        assert_eq!(entry.claimed_size, u64::from(claimed));
        let error = archive.read(entry).unwrap_err();
        let expected = if u64::from(claimed) > SMALL.entry_bytes {
            entry.too_large(SMALL)
        } else {
            entry.damaged()
        };
        assert_eq!(error, expected, "{claimed}");
    }
}

#[test]
fn total_size_is_limited_for_the_whole_comparison() {
    let part = vec![7; 150_000];
    let files: &[(&str, &[u8])] = &[("a", &part), ("b", &part), ("c", &part)];
    let (stored, deflated) = (pack_with(STORED, files), pack(files));
    // Zwei Einträge ergeben 600.000 Bytes, der dritte ist zu viel.
    let two = pack(&files[..2]);
    let old = small(&stored).unwrap();
    assert_eq!(show(&old, &small(&two).unwrap()).unwrap().len(), 3);
    let error = show(&old, &small(&deflated).unwrap()).unwrap_err();
    let limit = SMALL.total_bytes;
    assert_eq!(error, ArchiveError::TooLarge { limit });
    // Unverändertes muss nicht entpackt werden und zählt nicht.
    let same = show(&small(&deflated).unwrap(), &small(&deflated).unwrap());
    assert_eq!(same.unwrap(), ["=a", "=b", "=c"]);
}

/// Das Prüfen zählt mit denselben Grenzen, aber nur ein Archiv.
#[test]
fn checking_unpacks_everything() {
    let part = vec![7; 175_000];
    let files: &[(&str, &[u8])] = &[
        ("a", &part),
        ("b", &part),
        ("ordner/", b""),
        ("c", &part),
        ("d", &part),
    ];
    assert_eq!(small(&pack(files)).unwrap().check(), Ok(()));

    let more = vec![7; 175_001];
    let content = pack(&[("a", &part), ("b", &part), ("c", &part), ("d", &more)]);
    let limit = SMALL.total_bytes;
    let error = ArchiveError::TooLarge { limit };
    assert_eq!(small(&content).unwrap().check(), Err(error));

    let content = pack(&[("gross", &vec![0; SMALL.entry_bytes as usize + 1])]);
    let archive = small(&content).unwrap();
    let error = archive.entries()[0].too_large(SMALL);
    assert_eq!(archive.check(), Err(error));

    let mut content = pack_with(STORED, &[("ok", b"heil"), ("kaputt", b"Inhalt")]);
    replace(&mut content, b"Inhalt", b"Anders");
    let archive = small(&content).unwrap();
    let error = archive.entries()[1].damaged();
    assert_eq!(archive.check(), Err(error));
}

#[test]
fn entries_sharing_their_data_are_rejected() {
    let block = vec![1; 1_000];
    let mut content = pack_with(STORED, &[("a", &block), ("b", b"")]);
    // Der zweite Eintrag zeigt auf die Daten des ersten.
    let second = content
        .windows(4)
        .rposition(|bytes| bytes == CENTRAL)
        .unwrap();
    content[second + 20..][..4].copy_from_slice(&1_000u32.to_le_bytes());
    content[second + 24..][..4].copy_from_slice(&1_000u32.to_le_bytes());
    content[second + 42..][..4].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(small(&content).unwrap_err(), ArchiveError::Damaged);
}

#[test]
fn archives_inside_archives_open_two_levels_deep() {
    let mut content = pack(&[("text", b"ganz innen")]);
    for _ in 0..3 {
        content = pack(&[("innen.zip", &content)]);
    }
    let outer = Archive::open(&content).unwrap();
    let first = outer.open_inner(&outer.entries()[0]).unwrap();
    let second = first.open_inner(&first.entries()[0]).unwrap();
    assert_eq!(paths(&second), ["innen.zip"]);
    let error = second.open_inner(&second.entries()[0]).unwrap_err();
    assert_eq!(error, ArchiveError::TooDeep);
}

// Beschädigt oder verschlüsselt

#[test]
fn long_work_pauses_after_every_step() {
    let steps = 3;
    let long = vec![7; steps * STEP];
    let old = pack(&[("a", &long), ("gleich", b"x")]);
    // Anders gepackt, damit wirklich entpackt wird.
    let new = pack_with(STORED, &[("a", &long), ("gleich", b"x")]);
    let (old, new) = (Archive::open(&old).unwrap(), Archive::open(&new).unwrap());

    let mut pauses = 0;
    let content = at_once(old.read_in_steps(&old.entries()[0], async || pauses += 1));
    assert_eq!((content.unwrap(), pauses), (long, steps));

    let mut pauses = 0;
    let changes = at_once(old.compare_in_steps(&new, async || pauses += 1)).unwrap();
    let is_same = |change: &EntryChange<'_>| matches!(change, EntryChange::Same { .. });
    assert!(changes.iter().all(is_same));
    // Dazu eine vor jedem Paar und eine für den kleinen Eintrag.
    assert_eq!(pauses, steps + 3);
}

#[test]
fn unreadable_archives_are_explained() {
    for content in [&b""[..], b"PK", b"PK\x03\x04", b"kein Archiv"] {
        assert_eq!(Archive::open(content).unwrap_err(), ArchiveError::Damaged);
    }
    let good = pack(&[("a.txt", b"Hallo Welt, Hallo Welt")]);
    let half = &good[..good.len() / 2];
    assert_eq!(Archive::open(half).unwrap_err(), ArchiveError::Damaged);

    let mut encrypted = good.clone();
    patch(&mut encrypted, CENTRAL, 8, &[1]);
    let error = Archive::open(&encrypted).unwrap_err();
    assert_eq!(error, ArchiveError::Encrypted);
    assert_eq!(
        error.to_string(),
        "Das Archiv ist mit einem Passwort geschützt."
    );

    // 12 ist bzip2.
    let mut other_method = good.clone();
    patch(&mut other_method, CENTRAL, 10, &[12]);
    patch(&mut other_method, LOCAL, 8, &[12]);
    let archive = Archive::open(&other_method).unwrap();
    let error = archive.read(&archive.entries()[0]).unwrap_err();
    assert!(matches!(error, ArchiveError::EntryUnsupported { .. }));
}

#[test]
fn damaged_entries_are_named() {
    let mut content = pack_with(STORED, &[("a.txt", b"Hallo Welt"), ("b.txt", b"gut")]);
    replace(&mut content, b"Hallo", b"Hollo");
    let archive = Archive::open(&content).unwrap();
    let error = archive.read(&archive.entries()[0]).unwrap_err();
    assert_eq!(error.to_string(), "„a.txt“ im Archiv ist beschädigt.");
    assert_eq!(archive.read(&archive.entries()[1]).unwrap(), b"gut");
}

/// Öffnet, liest und vergleicht alles, was sich öffnen lässt.
fn use_everything(content: &[u8], other: &[u8]) {
    let Ok(archive) = small(content) else {
        return;
    };
    for entry in archive.entries() {
        if let Ok(content) = archive.read(entry) {
            assert!(content.len() as u64 <= SMALL.entry_bytes);
        }
        let _ = archive.open_inner(entry);
    }
    let other = small(other).unwrap();
    let _ = archive.compare(&other);
    let _ = other.compare(&archive);
}

proptest! {
    #[test]
    fn random_bytes_never_panic(content in prop::collection::vec(any::<u8>(), 0..300)) {
        use_everything(&content, &pack(&[("a", b"1")]));
    }

    /// Fast richtige Archive kommen viel weiter als zufällige Bytes.
    #[test]
    fn damaged_archives_never_panic(
        changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
        cut in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let inner = pack(&[("innen", b"abc")]);
        let good = pack(&[("a.txt", &b"Hallo ".repeat(50)), ("b/", b""), ("c.zip", &inner)]);
        let mut content = good.clone();
        for (index, byte) in changes {
            let index = index.index(content.len());
            content[index] = byte;
        }
        if let Some(cut) = cut {
            content.truncate(cut.index(good.len()));
        }
        use_everything(&content, &good);
    }

    #[test]
    fn comparison_matches_the_contents(
        old in prop::collection::btree_map("[a-d]", "[xy]{0,3}", 0..4),
        new in prop::collection::btree_map("[a-d]", "[xy]{0,3}", 0..4),
        methods in (any::<bool>(), any::<bool>()),
    ) {
        let archive = |files: &BTreeMap<String, String>, stored: bool| {
            let files: Vec<_> = files.iter().map(|(p, c)| (p.as_str(), c.as_bytes())).collect();
            pack_with(if stored { STORED } else { DEFLATED }, &files)
        };
        let mut expected = Vec::new();
        for path in ["a", "b", "c", "d"] {
            let sign = match (old.get(path), new.get(path)) {
                (None, None) => continue,
                (Some(old), Some(new)) if old == new => '=',
                (Some(_), Some(_)) => '~',
                (Some(_), None) => '-',
                (None, Some(_)) => '+',
            };
            expected.push(format!("{sign}{path}"));
        }
        let found = compare(&archive(&old, methods.0), &archive(&new, methods.1));
        prop_assert_eq!(found.unwrap(), expected);
    }
}
