use crate::{Change, Inventory, Project, WallTime};

use super::*;

const PAGE: Id = Id::from_u128(50);
const OTHER: Id = Id::from_u128(51);
const A: Id = Id::from_u128(100);
const B: Id = Id::from_u128(200);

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

    fn write(&mut self, page: Id, actions: Vec<Action>) {
        for action in actions {
            let count = self.history.iter().count() as u128;
            let content = self
                .history
                .next_change(
                    Id::from_u128(self.id.as_u128() * 1000 + count),
                    WallTime::from_unix_millis(count as u64),
                    self.id,
                    self.id,
                    WikiPage::object(page),
                    action,
                )
                .unwrap();
            self.history.insert(Change {
                content,
                signature: None,
            });
        }
    }

    fn edit(&mut self, page: Id, title: &str, text: &str) {
        let details = draft(title, text).check().unwrap();
        let actions = match self.page(page) {
            None => details.create(),
            Some(now) => details.update(&now, Some(&now)).unwrap(),
        };
        self.write(page, actions);
    }

    fn page(&self, id: Id) -> Option<WikiPage> {
        WikiPage::find(&self.history, id)
    }

    /// Bringt beide Geräte auf denselben Verlauf.
    fn sync(&mut self, other: &mut Self) {
        let changes = |history: &History| -> Vec<Change> {
            history
                .iter()
                .map(|(content, signature)| Change {
                    content: content.clone(),
                    signature: signature.cloned(),
                })
                .collect()
        };
        let (mine, theirs) = (changes(&self.history), changes(&other.history));
        self.history.extend(theirs);
        other.history.extend(mine);
        assert_eq!(self.history, other.history);
    }
}

fn draft(title: &str, text: &str) -> WikiDraft {
    WikiDraft {
        title: title.to_owned(),
        text: text.to_owned(),
    }
}

fn contents(device: &Device) -> Vec<(WikiField, String, bool)> {
    WikiVersion::all(&device.history, PAGE)
        .into_iter()
        .map(|version| (version.field, version.content, version.is_current))
        .collect()
}

#[test]
fn pages_are_sorted_and_do_not_mix_with_other_objects() {
    let mut device = Device::new(A);
    device.edit(PAGE, "nebel", "Fluid nachfüllen");
    device.edit(OTHER, "Licht", "");
    let titles: Vec<String> = WikiPage::all(&device.history)
        .into_iter()
        .map(|page| page.title)
        .collect();
    assert_eq!(titles, ["Licht", "nebel"]);
    assert_eq!(Project::all(&device.history), []);
    assert_eq!(
        Inventory::from_history(&device.history),
        Inventory::default()
    );
}

#[test]
fn deleted_page_is_gone_and_restoring_a_version_does_not_bring_it_back() {
    let mut device = Device::new(A);
    device.edit(PAGE, "Nebel", "alt");
    let version = WikiVersion::all(&device.history, PAGE).remove(0);
    device.write(PAGE, vec![Action::Delete]);
    assert_eq!(device.page(PAGE), None);
    assert_eq!(version.restore(None), Err(UpdateError::Deleted));
}

#[test]
fn restoring_an_old_text_keeps_the_newer_one_in_the_history() {
    let mut device = Device::new(A);
    device.edit(PAGE, "Nebel", "alt");
    device.edit(PAGE, "Nebel", "neu");
    let old = WikiVersion::all(&device.history, PAGE)
        .into_iter()
        .find(|version| version.content == "alt")
        .unwrap();
    assert!(!old.is_current);

    let actions = old.restore(device.page(PAGE).as_ref()).unwrap();
    device.write(PAGE, actions);
    assert_eq!(device.page(PAGE).unwrap().text, "alt");
    let text = |content: &str, is_current| (WikiField::Text, content.to_owned(), is_current);
    assert_eq!(
        contents(&device),
        [
            text("alt", true),
            text("neu", false),
            text("alt", true),
            (WikiField::Title, "Nebel".to_owned(), true),
        ]
    );
    // Gilt sie schon, ist nichts zu tun.
    assert_eq!(old.restore(device.page(PAGE).as_ref()), Ok(vec![]));
}

#[test]
fn emptied_text_is_a_version_too() {
    let mut device = Device::new(A);
    device.edit(PAGE, "Nebel", "alt");
    device.edit(PAGE, "Nebel", "");
    assert_eq!(device.page(PAGE).unwrap().text, "");
    assert_eq!(contents(&device)[0], (WikiField::Text, String::new(), true));
}

#[test]
fn parallel_edits_are_reported_and_nothing_is_lost() {
    let (mut a, mut b) = (Device::new(A), Device::new(B));
    a.edit(PAGE, "Nebel", "Anfang");
    a.sync(&mut b);
    assert_eq!(WikiPage::overridden(&a.history, PAGE), []);

    // Beide ohne Verbindung. A benennt dazu um, das stört niemanden.
    a.edit(PAGE, "Hazer", "von A");
    b.edit(PAGE, "Nebel", "von B");
    a.sync(&mut b);
    assert_eq!(a.page(PAGE), b.page(PAGE));
    assert_eq!(a.page(PAGE).unwrap().title, "Hazer");
    assert_eq!(WikiPage::overridden(&a.history, PAGE), [WikiField::Text]);
    let authors: Vec<(String, Id)> = WikiVersion::all(&a.history, PAGE)
        .into_iter()
        .map(|version| (version.content, version.author))
        .collect();
    assert!(authors.contains(&("von A".to_owned(), A)));
    assert!(authors.contains(&("von B".to_owned(), B)));

    // Wer danach speichert, hat beide Fassungen vor sich gehabt.
    b.edit(PAGE, "Hazer", "beides");
    assert_eq!(WikiPage::overridden(&b.history, PAGE), []);
}

#[test]
fn the_same_text_twice_is_no_reason_to_warn() {
    let (mut a, mut b) = (Device::new(A), Device::new(B));
    a.edit(PAGE, "Nebel", "Anfang");
    a.sync(&mut b);
    a.edit(PAGE, "Nebel", "gleich");
    b.edit(PAGE, "Nebel", "gleich");
    a.sync(&mut b);
    assert_eq!(WikiPage::overridden(&a.history, PAGE), []);
}

#[test]
fn update_writes_only_what_changed_and_asks_before_overwriting() {
    let page = |title: &str, text: &str| WikiPage {
        id: PAGE,
        title: title.to_owned(),
        text: text.to_owned(),
    };
    let before = page("Nebel", "alt");
    let mut mine = draft("Nebel", "meins");

    // Umbenannt, während ich den Text schreibe: beides gilt.
    let renamed = page("Hazer", "alt");
    let actions = mine.check().unwrap().update(&before, Some(&renamed));
    assert_eq!(
        actions,
        Ok(vec![Action::Set {
            field: Field::new("text"),
            value: Value::Text("meins".to_owned()),
        }])
    );

    let now = page("Hazer", "deins");
    assert_eq!(
        mine.check().unwrap().update(&before, Some(&now)),
        Err(UpdateError::ChangedMeanwhile(vec![WikiField::Text]))
    );
    mine.rebase(&before, &now);
    assert_eq!(mine, draft("Hazer", "meins"));
    assert_eq!(
        mine.check()
            .unwrap()
            .update(&now, Some(&now))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        mine.check().unwrap().update(&before, None),
        Err(UpdateError::Deleted)
    );
}

#[test]
fn wrong_input_is_explained() {
    let long = |length| "ä".repeat(length);
    assert_eq!(draft(" ", "").check(), Err(vec![WikiError::TitleMissing]));
    assert!(draft(&long(200), &long(100_000)).check().is_ok());
    assert_eq!(
        draft(&long(201), &long(100_001)).check(),
        Err(vec![
            WikiError::TooLong(WikiField::Title),
            WikiError::TooLong(WikiField::Text)
        ])
    );
}

#[test]
fn indentation_of_the_first_line_survives() {
    for (input, expected) in [
        ("    code\n", "    code"),
        ("\n \n    code  \n\n", "    code"),
        ("Text", "Text"),
        ("  \n ", ""),
        ("", ""),
    ] {
        assert_eq!(trim_text(input), expected, "{input:?}");
    }
}
