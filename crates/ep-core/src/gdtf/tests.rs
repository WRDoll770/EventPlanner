use proptest::prelude::*;

use super::*;
use crate::{Change, WallTime};

const A: Id = Id::from_u128(100);
const B: Id = Id::from_u128(200);
const TYPE: &str = "CC000000-0000-0000-0000-000000000001";

/// Ein Gerät mit eigenem Verlauf. Die Uhr geht bei jeder Änderung weiter.
struct Device {
    id: Id,
    history: History,
}

impl Device {
    fn new(id: Id) -> Self {
        Self {
            id,
            history: History::default(),
        }
    }

    fn write(&mut self, object: ObjectRef, action: Action) {
        let count = self.history.iter().count() as u128;
        let content = self
            .history
            .next_change(
                Id::from_u128(self.id.as_u128() * 1000 + count),
                WallTime::from_unix_millis(count as u64),
                self.id,
                self.id,
                object,
                action,
            )
            .unwrap();
        self.history.insert(Change {
            content,
            signature: None,
        });
    }

    /// Lädt eine Datei hoch und meldet, wie viele Änderungen das ergab.
    fn add(&mut self, hash: u8, details: &GdtfDetails) -> usize {
        let actions = GdtfFile::add(&self.history, content(hash), details);
        let count = actions.len();
        for action in actions {
            self.write(GdtfFile::object(content(hash)), action);
        }
        count
    }

    fn delete(&mut self, hash: u8) {
        self.write(GdtfFile::object(content(hash)), Action::Delete);
    }

    fn sync(&mut self, other: &mut Self) {
        let changes = |history: &History| -> Vec<Change> {
            let changes = history.iter().map(|(content, _)| Change {
                content: content.clone(),
                signature: None,
            });
            changes.collect()
        };
        let (own, others) = (changes(&self.history), changes(&other.history));
        for change in others {
            self.history.insert(change);
        }
        for change in own {
            other.history.insert(change);
        }
    }

    /// Je Gerät der Name und die erste Zahl der Prüfsumme jeder Fassung.
    fn shown(&self) -> Vec<(String, Vec<u8>)> {
        let fixtures = GdtfFixture::all(&self.history);
        let show = |fixture: &GdtfFixture| {
            let hashes = fixture.versions().iter().map(|file| file.content.hash[0]);
            (fixture.newest().details.name.clone(), hashes.collect())
        };
        fixtures.iter().map(show).collect()
    }
}

fn content(hash: u8) -> FileContent {
    FileContent {
        hash: [hash; 32],
        size: 1234,
    }
}

fn mode(name: &str, channels: Option<u32>) -> GdtfMode {
    GdtfMode {
        name: name.to_owned(),
        channels,
    }
}

fn details(fixture_type: &str, manufacturer: &str, name: &str, revision: &str) -> GdtfDetails {
    let modes = [mode("Basic", Some(16)), mode("Pixel", None)];
    GdtfDetails::new(fixture_type, manufacturer, name, revision, modes).unwrap()
}

/// So steht eine Datei in gespeicherten Änderungen. Das darf sich nicht ändern.
#[test]
fn stored_form_is_fixed() {
    let details = details(TYPE, "Beispiel", "Spot 1", "Neu");
    let actions = GdtfFile::add(&History::default(), content(0xab), &details);
    let hash = "ab".repeat(32);
    let text = format!(
        "{hash} 1234\ncc000000000000000000000000000001\nBeispiel\nSpot 1\nNeu\n16 Basic\n? Pixel"
    );
    let expected = Action::Set {
        field: Field::new("gdtf.file"),
        value: Value::Text(text),
    };
    assert_eq!(actions, [expected]);
    let object = GdtfFile::object(content(0xab));
    assert_eq!(object.project, Id::from_u128(3));
    assert_eq!(object.object.to_string(), "ab".repeat(16));
}

#[test]
fn the_same_file_is_listed_once() {
    let (mut a, mut b) = (Device::new(A), Device::new(B));
    let details = details(TYPE, "Beispiel", "Spot", "");
    assert_eq!(a.add(1, &details), 1);
    assert_eq!(a.add(1, &details), 0);
    // Gleichzeitig auf einem anderen Gerät.
    assert_eq!(b.add(1, &details), 1);
    a.sync(&mut b);
    assert_eq!(a.shown(), [("Spot".to_owned(), vec![1])]);
    assert_eq!(a.shown(), b.shown());
    let file = GdtfFile::find(&b.history, GdtfFile::object(content(1)).object).unwrap();
    assert_eq!((file.author, &file.details), (A, &details));
}

#[test]
fn a_deleted_file_comes_back_when_uploaded_again() {
    let mut a = Device::new(A);
    let details = details("", "Beispiel", "Spot", "");
    a.add(1, &details);
    a.delete(1);
    assert_eq!(a.shown(), []);
    assert_eq!(
        GdtfFile::add(&a.history, content(1), &details),
        [Action::Restore]
    );
    a.add(1, &details);
    assert_eq!(a.shown(), [("Spot".to_owned(), vec![1])]);
}

#[test]
fn versions_belong_to_the_same_fixture() {
    let mut a = Device::new(A);
    a.add(1, &details(TYPE, "Beispiel", "Spot", "erste"));
    // Umbenannt, aber mit derselben Kennung.
    a.add(
        2,
        &details(&TYPE.to_lowercase(), "Beispiel", "Spot Pro", "zweite"),
    );
    // Ohne Kennung zählen Hersteller und Name.
    a.add(3, &details("", "beispiel", "Wash", ""));
    a.add(4, &details("kaputt", "Beispiel", "WASH", ""));
    a.add(5, &details("", "Andere", "Wash", ""));
    // Mit Kennung ist es ein anderes Gerät, auch wenn es gleich heißt.
    a.add(
        6,
        &details(TYPE.replace('C', "D").as_str(), "Beispiel", "Wash", ""),
    );
    let expected = [
        ("Wash", vec![5]),
        ("Spot Pro", vec![2, 1]),
        ("WASH", vec![4, 3]),
        ("Wash", vec![6]),
    ];
    let mut shown = a.shown();
    // Bei gleichem Namen entscheidet die Kennung der Datei.
    assert_eq!(
        shown,
        expected.map(|(name, hashes)| (name.to_owned(), hashes))
    );

    a.delete(2);
    shown = a.shown();
    assert_eq!(shown[1], ("Spot".to_owned(), vec![1]));
}

#[test]
fn texts_are_cleaned_and_limited() {
    let dirty = details(TYPE, " Bei\nspiel ", "\tSpot \u{0} 1\r\n", "");
    assert_eq!(dirty.manufacturer, "Bei spiel");
    assert_eq!(dirty.name, "Spot 1");
    for id in ["", "0", "00000000-0000-0000-0000-000000000000", &TYPE[1..]] {
        assert_eq!(details(id, "", "", "").fixture_type, None, "{id}");
    }

    let long = |length: usize| GdtfDetails::new("", "", &"n".repeat(length), "", []);
    let other_bytes = "?\n\n\n".len();
    let limit = GdtfDetails::MAX_BYTES - other_bytes;
    assert!(long(limit).is_ok());
    assert_eq!(long(limit + 1), Err(GdtfDetailsTooLong));
}

#[test]
fn invalid_changes_are_ignored() {
    let good = "?\nHersteller\nSpot\n\n16 Basic";
    let hash = content(1).to_string();
    let read = |object: ObjectRef, field: Field, text: &str| {
        let mut device = Device::new(A);
        let value = Value::Text(text.to_owned());
        device.write(object, Action::Set { field, value });
        let (change, _) = device.history.iter().next().unwrap();
        GdtfFile::from_change(change)
    };
    let object = GdtfFile::object(content(1));
    let read_text = |text: &str| read(object, GdtfFile::field(), text);
    assert!(read_text(&format!("{hash}\n{good}")).is_some());

    for text in [
        String::new(),
        hash.clone(),
        format!("{hash}\n"),
        format!("{hash}\n?\nHersteller\nSpot"),
        format!("{hash}\n{good}\n"),
        format!("{hash}\n{good}\n016 Doppelt"),
        format!("{hash}\n{good}\n-1 Negativ"),
        format!("{hash}\n{good}\n1  Leerzeichen"),
        format!("{hash}\n{}", good.replace("Spot", " Spot")),
        format!("{hash}\n{}", good.replace('?', "x")),
        format!("{hash}\n{}", good.replace("Spot", &"n".repeat(33_000))),
        // Die Kennung gehört zu einem anderen Inhalt.
        format!("{}\n{good}", content(2)),
        format!("0{hash}\n{good}"),
    ] {
        assert_eq!(read_text(&text), None, "{text:.100}");
    }
    let text = format!("{hash}\n{good}");
    assert_eq!(read(object, Field::new("title"), &text), None);
    let elsewhere = ObjectRef {
        project: Id::from_u128(9),
        ..object
    };
    assert_eq!(read(elsewhere, GdtfFile::field(), &text), None);
}

#[test]
fn download_names_follow_the_standard() {
    for (parts, expected) in [
        (["Beispiel", "Spot 1", "Neu"], "Beispiel@Spot 1@Neu.gdtf"),
        (["Beispiel", "Spot", ""], "Beispiel@Spot.gdtf"),
        (["", "Spot", ""], "@Spot.gdtf"),
        (["", "", ""], ".gdtf"),
        (["../..", "a\\b@c", "x: \"y\"?"], ".._..@a_b_c@x_ _y__.gdtf"),
    ] {
        let [manufacturer, name, revision] = parts;
        let mut device = Device::new(A);
        device.add(1, &details("", manufacturer, name, revision));
        let fixtures = GdtfFixture::all(&device.history);
        let name = fixtures[0].newest().download_name();
        assert_eq!(name.as_str(), expected);
    }
}

proptest! {
    /// Was sich anlegen lässt, kommt genauso wieder heraus, und der Name zum
    /// Herunterladen ist immer erlaubt.
    #[test]
    fn details_survive_storing(
        id in prop_oneof![Just(TYPE.to_owned()), any::<String>()],
        texts in any::<[String; 3]>(),
        modes in prop::collection::vec((any::<String>(), any::<Option<u32>>()), 0..5),
    ) {
        let modes = modes.iter().map(|(name, channels)| mode(name, *channels));
        let [manufacturer, name, revision] = &texts;
        let details = GdtfDetails::new(&id, manufacturer, name, revision, modes).unwrap();
        let mut device = Device::new(A);
        device.add(1, &details);
        let fixtures = GdtfFixture::all(&device.history);
        prop_assert_eq!(&fixtures[0].newest().details, &details);
        fixtures[0].newest().download_name();
    }

    #[test]
    fn any_text_is_read_without_panic(text in any::<String>()) {
        GdtfDetails::from_lines(&text);
    }
}
