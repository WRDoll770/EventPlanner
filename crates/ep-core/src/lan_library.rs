//! Welche neuen Inhalte der GDTF-Ablage und der Plugins der temporäre Server herausgibt.
//!
//! Er hat nur, was seit dem Ausfall dazukam. Ob jemand die Ablage lesen und daraus
//! herunterladen darf, sagt [`DevicePass`](crate::DevicePass).

use std::collections::BTreeSet;

use crate::{
    FileContent, GdtfFile, History, Id, ImageFormat, LanPlace, ObjectRef, Plugin, PluginImage,
    PluginVersion,
};

/// Als was ein Inhalt in einer Ablage steht.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LibraryContent {
    /// Als Datei zum Herunterladen.
    pub is_file: bool,
    /// Als Bild auf der Seite eines Plugins. Das darf sehen, wer das Plugin lesen darf. Der
    /// Inhalt muss dafür wirklich dieses Format haben.
    pub image: Option<ImageFormat>,
}

impl LibraryContent {
    /// Als was steht `content` in der GDTF-Datei oder dem Plugin `object`?
    ///
    /// `history` enthält alles, was zu `object` bekannt ist. `brought` sind alle Konten, die
    /// den Inhalt selbst zum PC gebracht haben. Es zählt nur, was einer von ihnen eingetragen
    /// hat. Sonst bekäme jeder, der eine Prüfsumme kennt, mit einem eigenen Plugin Zugriff
    /// auf den Inhalt einer fremden Datei.
    pub fn find(
        history: &History,
        object: ObjectRef,
        content: FileContent,
        brought: &BTreeSet<Id>,
    ) -> Self {
        let changes = history.object_changes(object);
        let mut changes = changes.filter(|change| brought.contains(&change.author));
        let id = object.object;
        match LanPlace::library_of(object) {
            Some(LanPlace::Gdtf) => Self {
                is_file: GdtfFile::find(history, id).is_some()
                    && changes
                        .filter_map(GdtfFile::from_change)
                        .any(|file| file.content == content),
                image: None,
            },
            Some(LanPlace::Plugins) => {
                let Some(plugin) = Plugin::find(history, id) else {
                    return Self::default();
                };
                let mut found = Self::default();
                for change in changes.by_ref() {
                    found.is_file |= PluginVersion::from_change(change).is_some_and(|version| {
                        let mut files = version.details.files().iter();
                        version.exists(history, id) && files.any(|file| file.content == content)
                    });
                    // Ein früheres Bild ist nur noch im Verlauf.
                    let images = PluginImage::of_change(change).into_iter();
                    let mut shown = images.filter(|image| plugin.images.contains(image));
                    found.image = found.image.or(shown
                        .find(|image| image.content == content)
                        .map(|image| image.format));
                }
                found
            }
            _ => Self::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Action, Change, ChangeContent, FileName, GdtfDetails, PluginDraft, PluginField, PluginFile,
        PluginVersionDraft, Timestamp, Value, WallTime,
    };

    const KIM: Id = Id::from_u128(0x20);
    const ALEX: Id = Id::from_u128(0x21);
    const PLUGIN: Id = Id::from_u128(50);

    const fn content(number: u8) -> FileContent {
        FileContent {
            hash: [number; 32],
            size: 10,
        }
    }

    /// Trägt alles nacheinander ein, jede Änderung kennt alle davor am selben Feld.
    fn history(changes: Vec<(Id, ObjectRef, Action)>) -> History {
        let mut history = History::default();
        for (number, (author, object, action)) in (1..).zip(changes) {
            let field = |action: &Action| match action {
                Action::Set { field, .. } => Some(field.clone()),
                Action::Delete | Action::Restore => None,
            };
            let known = history.object_changes(object);
            let seen = known.filter(|known| field(&known.action) == field(&action));
            let content = ChangeContent {
                timestamp: Timestamp::from_parts(WallTime::from_unix_millis(number), 0, author),
                id: Id::from_u128(number.into()),
                author,
                object,
                seen: seen.map(|known| known.id).collect(),
                action,
                seen_decisions: [].into(),
            };
            history.insert(Change {
                content,
                signature: None,
            });
        }
        history
    }

    fn page(author: Id, images: &[u8]) -> Vec<(Id, ObjectRef, Action)> {
        let draft = PluginDraft {
            title: "Farben".into(),
            desk: "grandMA3".into(),
            images: images.iter().map(|one| image(*one)).collect(),
            ..PluginDraft::default()
        };
        let actions = draft.check().unwrap().create().into_iter();
        let object = Plugin::object(PLUGIN);
        actions.map(|action| (author, object, action)).collect()
    }

    const fn image(number: u8) -> PluginImage {
        PluginImage {
            content: content(number),
            format: ImageFormat::Png,
        }
    }

    fn version(author: Id, number: &str, file: u8) -> (Id, ObjectRef, Action) {
        let draft = PluginVersionDraft {
            number: number.into(),
            software: "2.1".into(),
            notes: String::new(),
            files: vec![PluginFile {
                name: FileName::new("farben.lua").unwrap(),
                content: content(file),
            }],
        };
        let details = draft.check().unwrap();
        let action = details.add(&history(page(author, &[])), PLUGIN).unwrap();
        (author, Plugin::object(PLUGIN), action)
    }

    const FILE: LibraryContent = LibraryContent {
        is_file: true,
        image: None,
    };
    const IMAGE: LibraryContent = LibraryContent {
        is_file: false,
        image: Some(ImageFormat::Png),
    };
    const NOTHING: LibraryContent = LibraryContent {
        is_file: false,
        image: None,
    };

    #[test]
    fn gdtf_file_is_there_until_it_is_deleted() {
        let details = GdtfDetails::new("", "Firma", "Lampe", "", []).unwrap();
        let object = GdtfFile::object(content(1));
        let add = GdtfFile::add(&History::default(), content(1), &details);
        let mut changes: Vec<_> = add.into_iter().map(|one| (KIM, object, one)).collect();
        let find = |changes: &[_], number, brought: &[Id]| {
            let brought = brought.iter().copied().collect();
            let history = history(changes.to_vec());
            LibraryContent::find(&history, object, content(number), &brought)
        };
        assert_eq!(find(&changes, 1, &[KIM]), FILE);
        assert_eq!(find(&changes, 1, &[ALEX, KIM]), FILE);
        assert_eq!(find(&changes, 2, &[KIM]), NOTHING);
        // Wer nur die Prüfsumme kennt, öffnet damit nichts.
        assert_eq!(find(&changes, 1, &[ALEX]), NOTHING);
        assert_eq!(find(&changes, 1, &[]), NOTHING);
        changes.push((ALEX, object, Action::Delete));
        assert_eq!(find(&changes, 1, &[KIM]), NOTHING);
    }

    #[test]
    fn plugin_offers_its_versions_and_its_images() {
        let object = Plugin::object(PLUGIN);
        let find = |changes: &[_], number, brought| {
            let history = history(changes.to_vec());
            LibraryContent::find(&history, object, content(number), &[brought].into())
        };
        let mut changes = page(KIM, &[1]);
        changes.push(version(KIM, "1.0", 2));
        assert_eq!(find(&changes, 1, KIM), IMAGE);
        assert_eq!(find(&changes, 2, KIM), FILE);
        assert_eq!(find(&changes, 3, KIM), NOTHING);

        // Alex trägt Kims Inhalte noch einmal ein, hat sie aber nie gebracht.
        let mut copied = page(ALEX, &[1]);
        copied.push(version(ALEX, "1.0", 2));
        for number in [1, 2] {
            assert_eq!(find(&copied, number, KIM), NOTHING);
            assert_ne!(find(&copied, number, ALEX), NOTHING);
        }

        let mut both = changes.clone();
        both.push(version(KIM, "1.1", 1));
        let expected = LibraryContent {
            is_file: true,
            ..IMAGE
        };
        assert_eq!(find(&both, 1, KIM), expected);

        // Gelöschte Versionen und frühere Bilder gibt es nicht mehr.
        let (_, _, Action::Set { field, .. }) = version(KIM, "1.0", 2) else {
            unreachable!()
        };
        let empty = |field| {
            let value = Value::Empty;
            (ALEX, object, Action::Set { field, value })
        };
        let mut less = changes.clone();
        less.extend([empty(field), empty(PluginField::Images.to_field())]);
        assert_eq!(find(&less, 1, KIM), NOTHING);
        assert_eq!(find(&less, 2, KIM), NOTHING);

        changes.push((ALEX, object, Action::Delete));
        for number in [1, 2] {
            assert_eq!(find(&changes, number, KIM), NOTHING);
        }
    }

    #[test]
    fn other_places_have_no_library() {
        let object = ObjectRef {
            project: Id::from_u128(10),
            object: PLUGIN,
        };
        let changes = page(KIM, &[1]).into_iter();
        let history = history(
            changes
                .map(|(who, _, action)| (who, object, action))
                .collect(),
        );
        let found = LibraryContent::find(&history, object, content(1), &[KIM].into());
        assert_eq!(found, NOTHING);
    }
}
