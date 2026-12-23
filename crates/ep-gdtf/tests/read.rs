//! Alle Dateien hier sind selbst erzeugt.

use std::io::{Cursor, Write};

use ep_compare::ArchiveError;
use ep_core::GdtfDetails;
use ep_gdtf::{GdtfError, MAX_FILE, read};
use proptest::prelude::*;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const XML: &str = r#"<?xml version="1.0"?><GDTF DataVersion="1.2">
<FixtureType Name="Spot 1" Manufacturer="Beispiel" FixtureTypeID="CC000000-0000-0000-0000-000000000001">
<Geometries><Geometry Name="Body"/></Geometries>
<DMXModes><DMXMode Name="Basic" Geometry="Body"><DMXChannels>
<DMXChannel DMXBreak="1" Geometry="Body" Offset="1,2"/><DMXChannel DMXBreak="2" Geometry="Body" Offset="3"/>
</DMXChannels></DMXMode><DMXMode Name="Leer" Geometry="Body"/></DMXModes>
<Revisions><Revision Text="Erste Fassung" Date="2026-01-01T00:00:00"/></Revisions>
</FixtureType></GDTF>"#;

type Files<'a> = &'a [(&'a str, &'a [u8])];

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
}

/// Schreibt die Pfade genau so ins Archiv, auch unerlaubte.
fn pack(files: Files<'_>) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in files {
        writer.start_file(*path, options()).unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn with_description(more: Files<'_>) -> Vec<u8> {
    let mut files = vec![("description.xml", XML.as_bytes())];
    files.extend(more);
    pack(&files)
}

/// Ersetzt überall gleich lange Bytes.
fn replace(content: &mut [u8], from: &str, to: &str) {
    assert_eq!(from.len(), to.len());
    for start in 0..=content.len() - from.len() {
        if content[start..].starts_with(from.as_bytes()) {
            content[start..start + from.len()].copy_from_slice(to.as_bytes());
        }
    }
}

fn modes(details: &GdtfDetails) -> Vec<(&str, Option<u32>)> {
    let modes = details.modes.iter();
    modes
        .map(|mode| (mode.name.as_str(), mode.channels))
        .collect()
}

#[test]
fn details_come_from_the_description() {
    let file = with_description(&[("models/gltf/body.glb", b"3D"), ("wheels/rot.png", b"Bild")]);
    let details = read(&file).unwrap();
    assert_eq!(details.manufacturer, "Beispiel");
    assert_eq!(details.name, "Spot 1");
    assert_eq!(details.revision, "Erste Fassung");
    let id = details.fixture_type.unwrap().to_string();
    assert_eq!(id, "cc000000000000000000000000000001");
    assert_eq!(modes(&details), [("Basic", Some(5)), ("Leer", Some(0))]);
}

#[test]
fn uncertain_channel_counts_stay_open() {
    // Das Gerät enthält sich selbst.
    let endless =
        r#"<Geometry Name="Body"><GeometryReference Name="r" Geometry="Body"/></Geometry>"#;
    let xml = XML.replace(r#"<Geometry Name="Body"/>"#, endless);
    let details = read(&pack(&[("description.xml", xml.as_bytes())])).unwrap();
    assert_eq!(modes(&details), [("Basic", None), ("Leer", None)]);
}

#[test]
fn unsafe_paths_are_rejected() {
    for path in [
        "../boese.txt",
        "models/../../boese.txt",
        "..\\boese.txt",
        "models\\..\\..\\boese.txt",
        "models/.. /boese.txt",
        "..",
        "/etc/boese",
        "\\\\server\\boese",
        "C:\\boese.txt",
        "C:boese.txt",
        "bild.png:versteckt",
        "zeile\numbruch",
    ] {
        // Das Programm zum Schreiben könnte den Pfad sonst selbst bereinigen.
        let place = "x".repeat(path.len());
        let mut file = with_description(&[(&place, b"1")]);
        replace(&mut file, &place, path);
        let path = path.to_owned();
        assert_eq!(read(&file), Err(GdtfError::UnsafePath { path }));
    }
    for path in ["a..b/c.png", "...", "models/..b", "Größe (1).png"] {
        assert!(read(&with_description(&[(path, b"1")])).is_ok(), "{path}");
    }
}

#[test]
fn links_are_rejected() {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer.start_file("description.xml", options()).unwrap();
    writer.write_all(XML.as_bytes()).unwrap();
    writer
        .add_symlink("bild", "/etc/passwd", options())
        .unwrap();
    let file = writer.finish().unwrap().into_inner();
    let path = "bild".to_owned();
    assert_eq!(read(&file), Err(GdtfError::UnsafePath { path }));
}

#[test]
fn ambiguous_archives_are_rejected() {
    let file = with_description(&[("Description.XML", b"<GDTF/>")]);
    let path = "Description.XML".to_owned();
    assert_eq!(read(&file), Err(GdtfError::DuplicatePath { path }));
}

#[test]
fn other_files_are_rejected() {
    let damaged = GdtfError::Archive(ArchiveError::Damaged);
    for content in [&b""[..], b"kein Archiv", XML.as_bytes()] {
        assert_eq!(read(content), Err(damaged.clone()));
    }
    let deeper = pack(&[("ordner/description.xml", XML.as_bytes())]);
    for file in [pack(&[]), pack(&[("liesmich.txt", b"x")]), deeper] {
        assert_eq!(read(&file), Err(GdtfError::NoDescription));
    }
    for xml in ["", "<GDTF/>", "<GDTF><FixtureType></GDTF>"] {
        let error = read(&pack(&[("description.xml", xml.as_bytes())])).unwrap_err();
        assert!(matches!(error, GdtfError::BadDescription(_)), "{error}");
    }
}

/// XML kann sich aus wenigen Zeilen zu Gigabytes aufblähen oder fremde Dateien
/// einbinden. Beides beginnt mit einer Dokumenttypdefinition.
#[test]
fn entities_are_rejected() {
    let bomb = XML.replace(
        "<GDTF ",
        r#"<!DOCTYPE GDTF [<!ENTITY a SYSTEM "file:///etc/passwd">]><GDTF "#,
    );
    let error = read(&pack(&[("description.xml", bomb.as_bytes())])).unwrap_err();
    assert!(matches!(error, GdtfError::BadDescription(_)), "{error}");
}

#[test]
fn oversized_files_are_rejected() {
    assert_eq!(read(&vec![0; MAX_FILE + 1]), Err(GdtfError::TooLarge));

    let mut large = XML.as_bytes().to_vec();
    large.resize(17 * 1024 * 1024, b' ');
    let file = pack(&[("description.xml", &large)]);
    assert!(file.len() < 100_000);
    assert_eq!(read(&file), Err(GdtfError::DescriptionTooLarge));

    let name = "n".repeat(GdtfDetails::MAX_BYTES);
    let xml = XML.replace("Erste Fassung", &name);
    let error = read(&pack(&[("description.xml", xml.as_bytes())])).unwrap_err();
    assert!(matches!(error, GdtfError::DetailsTooLong(_)), "{error}");
}

/// Auch eine Datei, die Event Planner selbst nicht braucht, muss heil sein.
#[test]
fn damage_in_any_entry_is_found() {
    let picture: Vec<u8> = (0..200u8).collect();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = options().compression_method(CompressionMethod::Stored);
    for (path, content) in [("description.xml", XML.as_bytes()), ("bild.png", &picture)] {
        writer.start_file(path, stored).unwrap();
        writer.write_all(content).unwrap();
    }
    let mut file = writer.finish().unwrap().into_inner();
    assert!(read(&file).is_ok());
    let start = file.windows(200).position(|part| part == picture).unwrap();
    file[start + 100] ^= 1;
    let path = "bild.png".to_owned();
    let expected = ArchiveError::EntryDamaged { path };
    assert_eq!(read(&file), Err(GdtfError::Archive(expected)));
}

proptest! {
    #[test]
    fn damaged_files_never_panic(
        position in any::<prop::sample::Index>(),
        change in 1..=u8::MAX,
        cut in any::<prop::sample::Index>(),
    ) {
        let good = with_description(&[("bild.png", b"Bild")]);
        prop_assert!(read(&good[..cut.index(good.len())]).is_err());
        let mut bad = good;
        let position = position.index(bad.len());
        bad[position] ^= change;
        let _ = read(&bad);
    }
}
