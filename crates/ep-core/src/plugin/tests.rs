use proptest::prelude::*;

use super::*;
use crate::{Change, Decisions, WallTime};

const PERSON: Id = Id::from_u128(100);
const OTHER: Id = Id::from_u128(200);
const PLUGIN: Id = Id::from_u128(7);

/// Ein Verlauf, dessen Uhr bei jeder Änderung weitergeht.
#[derive(Default)]
struct Log(History);

impl Log {
    fn write(&mut self, author: Id, object: ObjectRef, action: Action) {
        let count = self.0.iter().count() as u64;
        let time = WallTime::from_unix_millis(count);
        let id = Id::from_u128(1000 + u128::from(count));
        let content = self
            .0
            .next_change(id, time, author, author, object, action)
            .unwrap();
        self.0.insert(Change {
            content,
            signature: None,
        });
    }

    fn act(&mut self, action: Action) {
        self.write(PERSON, Plugin::object(PLUGIN), action);
    }

    fn with_plugin() -> Self {
        let mut log = Self::default();
        for action in page().check().unwrap().create() {
            log.act(action);
        }
        log
    }

    fn add(&mut self, version: &PluginVersionDraft) -> Result<(), AddVersionError> {
        let action = version.check().unwrap().add(&self.0, PLUGIN)?;
        self.act(action);
        Ok(())
    }

    fn all(&self) -> Vec<PluginVersion> {
        let decisions = Decisions::default();
        PluginVersion::all(&ConflictView::new(&self.0, &decisions, &|_| false), PLUGIN)
    }

    /// Nummer, erste Zahl der ersten Prüfsumme und ob gelöscht.
    fn versions(&self) -> Vec<(String, u8, bool)> {
        let versions = self.all();
        let show = |version: &PluginVersion| {
            let details = &version.details;
            let hash = details.files()[0].content.hash[0];
            (
                details.number().as_str().to_owned(),
                hash,
                version.is_deleted,
            )
        };
        versions.iter().map(show).collect()
    }
}

fn content(hash: u8, size: u64) -> FileContent {
    FileContent {
        hash: [hash; 32],
        size,
    }
}

fn image(hash: u8) -> PluginImage {
    PluginImage {
        content: content(hash, 1234),
        format: ImageFormat::Png,
    }
}

fn file(name: &str, hash: u8) -> PluginFile {
    PluginFile {
        name: FileName::new(name).unwrap(),
        content: content(hash, 10),
    }
}

fn page() -> PluginDraft {
    PluginDraft {
        title: "Farbkreis".into(),
        description: "Legt Farben an.\n\nAufruf über das Menü.".into(),
        desk: "grandMA3".into(),
        author: "Beispielperson".into(),
        images: vec![image(1), image(2)],
    }
}

fn version(number: &str, hash: u8) -> PluginVersionDraft {
    PluginVersionDraft {
        number: number.into(),
        software: "2.1 oder neuer".into(),
        notes: "Neu:\n- schneller".into(),
        files: vec![file("Farbkreis.xml", hash), file("Farbkreis.lua", hash)],
    }
}

/// So stehen Plugins in gespeicherten Änderungen. Das darf sich nicht ändern.
#[test]
fn stored_form_is_fixed() {
    let set = |field: &str, text: String| Action::Set {
        field: Field::new(field),
        value: Value::Text(text),
    };
    let (one, two) = ("01".repeat(32), "02".repeat(32));
    assert_eq!(
        page().check().unwrap().create(),
        [
            set("plugin.title", "Farbkreis".into()),
            set(
                "plugin.description",
                "Legt Farben an.\n\nAufruf über das Menü.".into()
            ),
            set("plugin.desk", "grandMA3".into()),
            set("plugin.author", "Beispielperson".into()),
            set("plugin.images", format!("{one} 1234 png\n{two} 1234 png")),
        ]
    );
    let log = Log::with_plugin();
    let details = version("v1.0-Beta", 1).check().unwrap();
    assert_eq!(
        details.add(&log.0, PLUGIN),
        Ok(set(
            "plugin.version.1.0-beta",
            format!(
                "1.0-Beta\n2.1 oder neuer\n2\n{one} 10 Farbkreis.xml\n{one} 10 Farbkreis.lua\nNeu:\n- schneller"
            )
        ))
    );
    assert_eq!(Plugin::object(PLUGIN).project, Id::from_u128(4));
    let codes = ImageFormat::ALL.map(ImageFormat::code);
    assert_eq!(codes, ["png", "jpeg", "webp"]);
}

#[test]
fn a_page_is_found_changed_and_deleted() {
    let mut log = Log::with_plugin();
    let before = Plugin::find(&log.0, PLUGIN).unwrap();
    assert_eq!(before.title, "Farbkreis");
    assert_eq!(before.images, [image(1), image(2)]);

    let mut draft = page();
    draft.images = vec![image(2)];
    draft.author.clear();
    let details = draft.check().unwrap();
    let actions = details.update(&before, Some(&before)).unwrap();
    assert_eq!(actions.len(), 2);
    for action in actions {
        log.act(action);
    }
    let now = Plugin::find(&log.0, PLUGIN).unwrap();
    assert_eq!(
        (now.author.as_str(), &now.images[..]),
        ("", &[image(2)][..])
    );

    // Dieselbe Angabe hat inzwischen jemand anders geändert.
    draft.author = "Andere Person".into();
    let details = draft.check().unwrap();
    assert_eq!(
        details.update(&before, Some(&now)),
        Err(UpdateError::ChangedMeanwhile(vec![PluginField::Author]))
    );
    assert_eq!(details.update(&before, None), Err(UpdateError::Deleted));

    log.act(Action::Delete);
    assert_eq!(Plugin::find(&log.0, PLUGIN), None);
    assert_eq!(Plugin::all(&log.0), []);
    let details = version("1.0", 1).check().unwrap();
    let error = AddVersionError::PluginDeleted;
    assert_eq!(details.add(&log.0, PLUGIN), Err(error));
}

#[test]
fn plugins_are_sorted_and_separate_from_other_objects() {
    let mut log = Log::default();
    let title = |text: &str| Action::Set {
        field: PluginField::Title.to_field(),
        value: Value::Text(text.into()),
    };
    for (id, text) in [(1, "beta"), (2, "Alpha"), (3, "Gamma")] {
        log.write(PERSON, Plugin::object(Id::from_u128(id)), title(text));
    }
    let elsewhere = ObjectRef {
        project: Id::from_u128(99),
        object: PLUGIN,
    };
    log.write(PERSON, elsewhere, title("Projekt"));
    let titles = Plugin::all(&log.0).into_iter().map(|plugin| plugin.title);
    assert_eq!(titles.collect::<Vec<_>>(), ["Alpha", "beta", "Gamma"]);
}

#[test]
fn page_mistakes_are_all_reported() {
    let draft = PluginDraft {
        title: " \n ".into(),
        description: "x".repeat(20_001),
        ..PluginDraft::default()
    };
    let too_long = PluginError::TooLong {
        field: PluginField::Description,
        max: 20_000,
    };
    assert_eq!(
        draft.check(),
        Err(vec![
            PluginError::TitleMissing,
            PluginError::DeskMissing,
            too_long
        ])
    );

    let with_images = |images: Vec<PluginImage>| {
        let draft = PluginDraft { images, ..page() };
        let errors = draft.check().err()?;
        assert_eq!(errors.len(), 1, "{errors:?}");
        Some(errors[0])
    };
    let sized = |size| PluginImage {
        content: content(1, size),
        format: ImageFormat::Jpeg,
    };
    assert_eq!(with_images((1..=10).map(image).collect()), None);
    let error = Some(PluginError::TooManyImages);
    assert_eq!(with_images((1..=11).map(image).collect()), error);
    assert_eq!(with_images(vec![sized(PluginImage::MAX_BYTES)]), None);
    let error = Some(PluginError::ImageTooLarge);
    assert_eq!(with_images(vec![sized(PluginImage::MAX_BYTES + 1)]), error);
    let error = Some(PluginError::ImageTwice);
    assert_eq!(with_images(vec![image(1), image(1)]), error);
}

#[test]
fn image_formats_are_found_by_content() {
    for (content, format) in [
        (b"\x89PNG\r\n\x1a\n\0\0".as_slice(), Some(ImageFormat::Png)),
        (b"\xff\xd8\xff\xe0", Some(ImageFormat::Jpeg)),
        (b"RIFF\x24\0\0\0WEBPVP8 ", Some(ImageFormat::WebP)),
        (b"RIFF\x24\0\0\0WAVEfmt ", None),
        (b"RIFF", None),
        (b"GIF89a", None),
        (b"<svg><script>alert(1)</script></svg>", None),
        (b"", None),
    ] {
        assert_eq!(ImageFormat::of(content), format, "{content:?}");
    }
}

#[test]
fn unreadable_images_are_left_out() {
    let mut log = Log::with_plugin();
    let hash = "03".repeat(32);
    let text = format!("{hash} 5 svg\n{hash} 99999999 png\nkaputt\n{hash} 5 webp");
    log.act(Action::Set {
        field: PluginField::Images.to_field(),
        value: Value::Text(text),
    });
    let images = Plugin::find(&log.0, PLUGIN).unwrap().images;
    let expected = PluginImage {
        content: content(3, 5),
        format: ImageFormat::WebP,
    };
    assert_eq!(images, [expected]);
}

#[test]
fn versions_stay_unchanged_and_the_newest_is_first() {
    let mut log = Log::with_plugin();
    log.add(&version("1.0", 1)).unwrap();
    log.add(&version("2.0", 2)).unwrap();
    // Eine Korrektur der alten Reihe ist trotzdem das Neueste.
    log.add(&version("1.1", 3)).unwrap();
    let show = |number: &str, hash| (number.to_owned(), hash, false);
    let expected = [show("1.1", 3), show("2.0", 2), show("1.0", 1)];
    assert_eq!(log.versions(), expected);

    // Auch wer die Prüfung umgeht, ändert die Dateien nicht.
    let other = version("1.0", 9).check().unwrap();
    log.write(OTHER, Plugin::object(PLUGIN), other.set());
    assert_eq!(log.versions(), expected);
    let versions = log.all();
    assert_eq!(versions[2].uploaded_by, PERSON);
}

#[test]
fn a_number_is_used_only_once() {
    let mut log = Log::with_plugin();
    log.add(&version("1.0-beta", 1)).unwrap();
    for same in ["1.0-beta", " v1.0-BETA "] {
        let error = AddVersionError::NumberTaken;
        assert_eq!(log.add(&version(same, 2)), Err(error), "{same}");
    }
    log.add(&version("1.0", 2)).unwrap();

    // Auch eine gelöschte Nummer bleibt vergeben.
    let beta = log.all().pop().unwrap();
    log.act(beta.delete());
    let show = |number: &str, hash, deleted| (number.to_owned(), hash, deleted);
    assert_eq!(
        log.versions(),
        [show("1.0", 2, false), show("1.0-beta", 1, true)]
    );
    let taken = Err(AddVersionError::NumberTaken);
    assert_eq!(log.add(&version("1.0-beta", 3)), taken);

    log.act(beta.restore());
    assert_eq!(
        log.versions(),
        [show("1.0", 2, false), show("1.0-beta", 1, false)]
    );
    // Datum und Person bleiben die der ersten Veröffentlichung.
    assert_eq!(log.all().pop(), Some(beta));
}

#[test]
fn numbers_are_checked() {
    for (text, expected) in [
        ("1", "1"),
        (" 1.2.3.4 ", "1.2.3.4"),
        ("v2.0", "2.0"),
        ("V2", "2"),
        ("2026-12-23", "2026-12-23"),
        ("beta2", "beta2"),
    ] {
        let number = PluginNumber::new(text).unwrap();
        assert_eq!(number.as_str(), expected);
    }
    let long = "1".repeat(41);
    for text in [
        "", " ", "v", "beta", "1 0", "1/0", "../1", "1\n2", "１", &long,
    ] {
        assert_eq!(PluginNumber::new(text), None, "{text}");
    }
}

#[test]
fn version_mistakes_are_all_reported() {
    type E = PluginVersionError;
    let errors = PluginVersionDraft::default().check().unwrap_err();
    assert_eq!(errors, [E::InvalidNumber, E::SoftwareMissing, E::NoFiles]);

    let with_files = |files: Vec<PluginFile>| {
        let draft = PluginVersionDraft {
            files,
            ..version("1", 1)
        };
        draft.check().err().unwrap_or_default()
    };
    let named = |name: &str| FileName::new(name).unwrap();
    let many = |count: usize| (0..count).map(|n| file(&format!("{n}.lua"), 1)).collect();
    assert_eq!(with_files(many(50)), []);
    assert_eq!(with_files(many(51)), [E::TooManyFiles]);

    let sized = |name: &str, size| PluginFile {
        name: named(name),
        content: content(1, size),
    };
    let max = PluginVersionDetails::MAX_BYTES;
    assert_eq!(with_files(vec![sized("a", max - 1), sized("b", 1)]), []);
    for (a, b) in [(max, 1), (u64::MAX, u64::MAX)] {
        let errors = with_files(vec![sized("a", a), sized("b", b)]);
        assert_eq!(errors, [E::TooLarge]);
    }

    let errors = with_files(vec![file("Ä.lua", 1), file("ä.LUA", 2)]);
    assert_eq!(errors, [E::NameTwice(named("ä.LUA"))]);
    for name in ["a:b.lua", "a?.lua", "ende.", "NUL", "con.lua", "Com1.xml"] {
        let errors = with_files(vec![file(name, 1)]);
        assert_eq!(errors, [E::NameNotAllowed(named(name))], "{name}");
    }
    for name in [
        ".lua",
        "Mein Plugin (neu).lua",
        "console.lua",
        "com10",
        "nul_1",
    ] {
        assert_eq!(with_files(vec![file(name, 1)]), [], "{name}");
    }

    let mut long = version("1", 1);
    long.software = "x".repeat(101);
    long.notes = "x".repeat(5_001);
    let errors = long.check().unwrap_err();
    assert_eq!(errors, [E::SoftwareTooLong, E::NotesTooLong]);
}

#[test]
fn invalid_versions_are_ignored() {
    let hash = "01".repeat(32);
    let good = format!("1.0\n2.1\n1\n{hash} 10 a.lua\nNeu");
    let read = |object, field: &str, text: &str| {
        let mut log = Log::default();
        let action = Action::Set {
            field: Field::new(field),
            value: Value::Text(text.to_owned()),
        };
        log.write(PERSON, object, action);
        let (change, _) = log.0.iter().next().unwrap();
        PluginVersion::from_change(change)
    };
    let object = Plugin::object(PLUGIN);
    let field = "plugin.version.1.0";
    assert!(read(object, field, &good).is_some());

    for text in [
        String::new(),
        "1.0\n2.1".into(),
        "1.0\n2.1\n0\n".into(),
        good.replace("\nNeu", ""),
        good.replace("\nNeu", "\nNeu\n"),
        good.replace("\nNeu", "\nNeu\r\nZeile"),
        good.replace("1.0\n", "v1.0\n"),
        good.replace("2.1", " 2.1"),
        good.replace("\n1\n", "\n01\n"),
        good.replace("\n1\n", "\n2\n"),
        good.replace("\n1\n", "\n18446744073709551615\n"),
        good.replace(" 10 ", " 010 "),
        good.replace(" 10 ", " 104857601 "),
        good.replace("a.lua", "../a.lua"),
        good.replace("a.lua", "..\\a.lua"),
        good.replace("a.lua", "/a.lua"),
        good.replace("a.lua", ".."),
        good.replace("a.lua", " a.lua"),
        good.replace("a.lua", ""),
        good.replace("a.lua", "nul"),
    ] {
        assert_eq!(read(object, field, &text), None, "{text:?}");
    }
    // Die Nummer passt nicht zum Feld.
    for field in ["plugin.version.1.1", "plugin.version.", "plugin.title"] {
        assert_eq!(read(object, field, &good), None, "{field}");
    }
    let elsewhere = ObjectRef {
        project: Id::from_u128(9),
        ..object
    };
    assert_eq!(read(elsewhere, field, &good), None);
}

proptest! {
    /// Was sich anlegen lässt, kommt genauso wieder heraus.
    #[test]
    fn versions_survive_storing(
        number in "[vV]?[0-9]{1,3}(\\.[0-9]{1,3}){0,3}(-[a-zA-Z]{1,5})?",
        software in any::<String>(),
        notes in any::<String>(),
        names in prop::collection::vec(any::<String>(), 1..5),
        size in 0..1000_u64,
    ) {
        let files = names.iter().filter_map(|name| FileName::new(name).ok());
        let files = files.map(|name| PluginFile { name, content: content(5, size) });
        let draft = PluginVersionDraft { number, software, notes, files: files.collect() };
        if let Ok(details) = draft.check() {
            let mut log = Log::with_plugin();
            log.add(&draft).unwrap();
            let versions = log.all();
            prop_assert_eq!(&versions[0].details, &details);
        }
    }

    #[test]
    fn pages_survive_storing(texts in any::<[String; 4]>()) {
        let [title, description, desk, author] = texts;
        let draft = PluginDraft { title, description, desk, author, images: vec![image(3)] };
        if let Ok(details) = draft.check() {
            let mut log = Log::default();
            for action in details.create() {
                log.act(action);
            }
            let read = Plugin::find(&log.0, PLUGIN).unwrap();
            prop_assert_eq!(read, Plugin { id: PLUGIN, ..details.0 });
        }
    }

    #[test]
    fn any_text_is_read_without_panic(text in any::<String>(), lines in "[0-9a ä\n]{0,60}") {
        PluginVersionDetails::read(&text);
        PluginVersionDetails::read(&format!("1\n2\n{lines}"));
        let _ = text.parse::<PluginImage>();
        let _ = lines.parse::<PluginImage>();
    }
}

#[test]
fn every_image_format_can_be_shown() {
    for format in ImageFormat::ALL {
        let name = PluginImage { format, ..image(1) }.download_name();
        let preview = crate::Preview::of(&name);
        assert!(
            matches!(preview, Some(crate::Preview::Image(_))),
            "{name:?}"
        );
    }
}

#[test]
fn archive_names_work_on_every_computer() {
    let plugin = |title: &str| Plugin {
        title: title.into(),
        ..page().check().unwrap().0
    };
    let version = version("1.0", 1).check().unwrap();
    let name = |title| plugin(title).archive_name(&version);
    assert_eq!(name("Farbkreis").as_str(), "Farbkreis 1.0.zip");
    assert_eq!(name("a/b: \"c\"?").as_str(), "a_b_ _c__ 1.0.zip");
    assert!(name(&"ü".repeat(200)).as_str().ends_with(".zip"));
}

#[test]
fn draft_takes_over_what_others_changed() {
    let before = Plugin::find(&Log::with_plugin().0, PLUGIN).unwrap();
    let now = Plugin {
        desk: "grandMA2".into(),
        images: vec![image(3)],
        ..before.clone()
    };
    let mut draft = PluginDraft::from(&before);
    assert_eq!(draft, page());
    draft.title = "Meiner".into();
    draft.rebase(&before, &now);
    let expected = PluginDraft {
        title: "Meiner".into(),
        ..PluginDraft::from(&now)
    };
    assert_eq!(draft, expected);

    // Eigene Bilder bleiben stehen.
    let mut draft = PluginDraft::from(&before);
    draft.images = vec![image(4)];
    draft.rebase(&before, &now);
    assert_eq!(draft.images, [image(4)]);
}

#[test]
fn number_is_read_from_the_field() {
    let Action::Set { field, value } = version("2.0-Beta", 1).check().unwrap().set() else {
        panic!("kein Feld");
    };
    let number = PluginNumber::of_field(&field).unwrap();
    assert_eq!(number.as_str(), "2.0-beta");
    let details = PluginVersionDetails::read_value(&value).unwrap();
    assert_eq!(
        (details.number().as_str(), details.size()),
        ("2.0-Beta", 20)
    );
    assert_eq!(PluginVersionDetails::read_value(&Value::Empty), None);
    for other in ["plugin.title", "plugin.version.", "plugin.version.V1"] {
        assert_eq!(PluginNumber::of_field(&Field::new(other)), None, "{other}");
    }
}

#[test]
fn version_exists_until_it_or_its_plugin_is_deleted() {
    let mut log = Log::with_plugin();
    log.add(&version("1.0", 1)).unwrap();
    let version = log.all().remove(0);
    let exists = |log: &Log| version.exists(&log.0, PLUGIN);
    assert!(exists(&log));
    log.act(version.delete());
    assert!(!exists(&log));
    log.act(version.restore());
    assert!(exists(&log));
    log.act(Action::Delete);
    assert!(!exists(&log));
}
