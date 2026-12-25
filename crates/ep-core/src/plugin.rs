//! Plugin-Share: wie Plugins für Lichtpulte im Verlauf stehen und welche
//! Angaben, Dateien und Bilder erlaubt sind.
//!
//! Der Event Planner verteilt diese Dateien nur und führt sie nie aus. Ihr Inhalt
//! liegt in der Dateiablage, im Verlauf stehen nur Prüfsumme, Größe und Name.
//!
//! Die Seite eines Plugins lässt sich ändern, eine veröffentlichte Version nie.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    str::FromStr,
};

use crate::{
    Action, ChangeContent, ConflictView, Denied, Field, FileContent, FileName, History, Id, Object,
    ObjectRef, ObjectState, Permission, Person, Refusal, Timestamp, UnseenDeletion, UpdateError,
    Value,
    edit::{Edit, changes, text_value},
    gdtf::clean,
};

mod check;
mod version;

pub use check::plugin_contents;
pub(crate) use check::{check_plugin_change, creates_plugin, is_about_version, is_plugin_deletion};
pub use version::{
    AddVersionError, PluginFile, PluginNumber, PluginVersion, PluginVersionDetails,
    PluginVersionDraft, PluginVersionError,
};

/// Plugins gehören zu keinem Projekt und stehen im Verlauf unter dieser Kennung,
/// so wie das Wiki unter seiner.
pub(crate) const PLUGINS: Id = Id::from_u128(4);

/// Die Seite eines Plugins. Seine Versionen liefert [`PluginVersion::all`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub id: Id,
    pub title: String,
    pub description: String,
    /// Für welches Pult es ist, zum Beispiel „grandMA3“.
    pub desk: String,
    /// Wer es geschrieben hat. Das muss nicht sein, wer es hochlädt.
    pub author: String,
    /// Das erste steht in der Übersicht.
    pub images: Vec<PluginImage>,
}

impl Plugin {
    pub const fn object(id: Id) -> ObjectRef {
        ObjectRef {
            project: PLUGINS,
            object: id,
        }
    }

    /// Darf die Person Dateien dieses Plugins herunterladen?
    pub fn check_download(person: Person, id: Id) -> Result<(), Denied> {
        Self::check_images(person, id)?;
        person.check(Permission::DownloadFiles, Object::Plugin(id))
    }

    /// Darf die Person die Bilder sehen? Wie im Chat genügt dafür das Leserecht,
    /// denn die App zeigt sie selbst an.
    pub fn check_images(person: Person, id: Id) -> Result<(), Denied> {
        person.check(Permission::ReadPlugins, Object::Plugin(id))
    }

    /// Name zum Herunterladen aller Dateien einer Version auf einmal.
    pub fn archive_name(&self, version: &PluginVersionDetails) -> FileName {
        let name = format!("{} {}", self.title, version.number().as_str());
        FileName::for_download(&name, ".zip")
    }

    /// `None`, wenn es unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        let state = history.object_state(Self::object(id))?;
        (!state.is_deleted()).then(|| Self::read(id, &state))
    }

    /// Alle nicht gelöschten Plugins, sortiert nach Titel.
    pub fn all(history: &History) -> Vec<Self> {
        let mut plugins: Vec<Self> = history
            .objects()
            .filter(|object| object.project == PLUGINS)
            .filter_map(|object| Self::find(history, object.object))
            .collect();
        plugins.sort_by_cached_key(|plugin| (plugin.title.to_lowercase(), plugin.id));
        plugins
    }

    pub(crate) fn read(id: Id, state: &ObjectState<'_>) -> Self {
        let text = |field: PluginField| {
            let field = state.fields.get(&field.to_field())?;
            match &field.current.action {
                Action::Set {
                    value: Value::Text(text),
                    ..
                } => Some(text.as_str()),
                _ => None,
            }
        };
        let owned = |field| text(field).unwrap_or_default().to_owned();
        let images = text(PluginField::Images).unwrap_or_default().lines();
        Self {
            id,
            title: owned(PluginField::Title),
            description: owned(PluginField::Description),
            desk: owned(PluginField::Desk),
            author: owned(PluginField::Author),
            // Ein unlesbares Bild soll nicht das ganze Plugin verstecken.
            images: images.filter_map(|line| line.parse().ok()).collect(),
        }
    }

    fn value(&self, field: PluginField) -> Value {
        match field {
            PluginField::Title => text_value(&self.title),
            PluginField::Description => text_value(&self.description),
            PluginField::Desk => text_value(&self.desk),
            PluginField::Author => text_value(&self.author),
            PluginField::Images => {
                let lines: Vec<String> = self.images.iter().map(ToString::to_string).collect();
                text_value(&lines.join("\n"))
            }
        }
    }
}

/// Eine einzeln änderbare Angabe der Seite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PluginField {
    Title,
    Description,
    Desk,
    Author,
    Images,
}

impl PluginField {
    pub const ALL: [Self; 5] = [
        Self::Title,
        Self::Description,
        Self::Desk,
        Self::Author,
        Self::Images,
    ];

    // Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::Title => "plugin.title",
            Self::Description => "plugin.description",
            Self::Desk => "plugin.desk",
            Self::Author => "plugin.author",
            Self::Images => "plugin.images",
        })
    }
}

/// Ein Bild auf der Seite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PluginImage {
    pub content: FileContent,
    pub format: ImageFormat,
}

impl PluginImage {
    /// Höchstgröße in Bytes.
    pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
    /// So viele Bilder darf eine Seite haben.
    pub const MAX_COUNT: usize = 10;

    /// Alle Bilder, die diese Änderung nennt.
    pub fn of_change(change: &ChangeContent) -> Vec<Self> {
        match &change.action {
            Action::Set {
                field,
                value: Value::Text(text),
            } if change.object.project == PLUGINS && *field == PluginField::Images.to_field() => {
                text.lines().filter_map(|line| line.parse().ok()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Name zum Herunterladen.
    pub fn download_name(&self) -> FileName {
        FileName::for_download("Bild", &format!(".{}", self.format.code()))
    }
}

/// `<Inhalt> <Format>`
impl fmt::Display for PluginImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.content, self.format.code())
    }
}

impl FromStr for PluginImage {
    type Err = ParsePluginImageError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let read = || {
            let (content, code) = text.rsplit_once(' ')?;
            let content: FileContent = content.parse().ok()?;
            let format = ImageFormat::ALL.into_iter().find(|f| f.code() == code)?;
            (content.size <= Self::MAX_BYTES).then_some(Self { content, format })
        };
        read().ok_or(ParsePluginImageError)
    }
}

/// Der Text nennt kein gültiges Bild.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsePluginImageError;

impl fmt::Display for ParsePluginImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Das Bild ist nicht lesbar")
    }
}

impl Error for ParsePluginImageError {}

/// Erlaubte Bildformate. SVG fehlt absichtlich, denn es kann Skripte enthalten.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImageFormat {
    Png,
    Jpeg,
    WebP,
}

impl ImageFormat {
    pub const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::WebP];
    /// So viele Bytes vom Anfang braucht [`Self::of`] höchstens.
    pub const START: usize = 12;

    /// Erkennt das Format am Inhalt. Dateiname und Angaben des Browsers können
    /// falsch sein. `None`, wenn es kein erlaubtes ist.
    pub fn of(content: &[u8]) -> Option<Self> {
        if content.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if content.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else if content.starts_with(b"RIFF") && content.get(8..12) == Some(b"WEBP") {
            Some(Self::WebP)
        } else {
            None
        }
    }

    /// Für den Browser.
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::WebP => "image/webp",
        }
    }

    // Diese Wörter stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
    const fn code(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::WebP => "webp",
        }
    }
}

/// Eingaben für die Seite, noch ungeprüft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginDraft {
    pub title: String,
    pub description: String,
    pub desk: String,
    pub author: String,
    pub images: Vec<PluginImage>,
}

impl From<&Plugin> for PluginDraft {
    fn from(plugin: &Plugin) -> Self {
        Self {
            title: plugin.title.clone(),
            description: plugin.description.clone(),
            desk: plugin.desk.clone(),
            author: plugin.author.clone(),
            images: plugin.images.clone(),
        }
    }
}

impl PluginDraft {
    /// Wie [`crate::ProjectDraft::rebase`].
    pub fn rebase(&mut self, before: &Plugin, now: &Plugin) {
        for (mine, before, now) in [
            (&mut self.title, &before.title, &now.title),
            (&mut self.description, &before.description, &now.description),
            (&mut self.desk, &before.desk, &now.desk),
            (&mut self.author, &before.author, &now.author),
        ] {
            if mine.trim() == before {
                mine.clone_from(now);
            }
        }
        if self.images == before.images {
            self.images.clone_from(&now.images);
        }
    }

    /// Prüft die Eingaben und entfernt überflüssigen Leerraum. Bei Fehlern stehen
    /// alle auf einmal im Ergebnis.
    pub fn check(&self) -> Result<PluginDetails, Vec<PluginError>> {
        let page = Plugin {
            id: PLUGINS,
            title: clean(&self.title),
            description: self.description.trim().to_owned(),
            desk: clean(&self.desk),
            author: clean(&self.author),
            images: self.images.clone(),
        };
        let mut errors = Vec::new();
        if page.title.is_empty() {
            errors.push(PluginError::TitleMissing);
        }
        if page.desk.is_empty() {
            errors.push(PluginError::DeskMissing);
        }
        for (field, text) in [
            (PluginField::Title, &page.title),
            (PluginField::Description, &page.description),
            (PluginField::Desk, &page.desk),
            (PluginField::Author, &page.author),
        ] {
            let max = max_length(field);
            if text.chars().count() > max {
                errors.push(PluginError::TooLong { field, max });
            }
        }
        if page.images.len() > PluginImage::MAX_COUNT {
            errors.push(PluginError::TooManyImages);
        }
        let too_large = |image: &PluginImage| image.content.size > PluginImage::MAX_BYTES;
        if page.images.iter().any(too_large) {
            errors.push(PluginError::ImageTooLarge);
        }
        let different: BTreeSet<_> = page.images.iter().map(|image| image.content).collect();
        if different.len() < page.images.len() {
            errors.push(PluginError::ImageTwice);
        }
        if errors.is_empty() {
            Ok(PluginDetails(page))
        } else {
            Err(errors)
        }
    }
}

/// Höchstlänge in Zeichen. Jedes Gerät lädt die Angaben beim Abgleich mit.
const fn max_length(field: PluginField) -> usize {
    match field {
        PluginField::Title | PluginField::Author => 200,
        PluginField::Desk => 100,
        PluginField::Description => 20_000,
        // Für Bilder gilt ihre Anzahl.
        PluginField::Images => usize::MAX,
    }
}

/// Was an den Eingaben für die Seite nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginError {
    TitleMissing,
    DeskMissing,
    TooLong { field: PluginField, max: usize },
    TooManyImages,
    ImageTooLarge,
    ImageTwice,
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TitleMissing => f.write_str("Bitte gib einen Titel ein."),
            Self::DeskMissing => f.write_str("Bitte gib an, für welches Pult das Plugin ist."),
            Self::TooLong { max, .. } => {
                write!(f, "Das ist zu lang. Erlaubt sind {max} Zeichen.")
            }
            Self::TooManyImages => write!(
                f,
                "Das sind zu viele Bilder. Möglich sind bis zu {}.",
                PluginImage::MAX_COUNT
            ),
            Self::ImageTooLarge => write!(
                f,
                "Ein Bild ist zu groß. Möglich sind bis zu {} MB.",
                PluginImage::MAX_BYTES / (1024 * 1024)
            ),
            Self::ImageTwice => f.write_str("Dasselbe Bild ist doppelt dabei."),
        }
    }
}

impl Error for PluginError {}

/// Geprüfte Angaben, entstanden aus [`PluginDraft::check`].
// Die Kennung darin ist bedeutungslos und nach außen nicht sichtbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginDetails(Plugin);

impl PluginDetails {
    /// Aktionen, die ein neues Plugin anlegen. Leere Angaben fehlen darin.
    pub fn create(&self) -> Vec<Action> {
        PluginField::ALL
            .into_iter()
            .map(|field| (field, self.0.value(field)))
            .filter(|(_, value)| *value != Value::Empty)
            .map(|(field, value)| Action::Set {
                field: field.to_field(),
                value,
            })
            .collect()
    }

    /// Wie [`crate::ProjectDetails::update`].
    pub fn update(
        &self,
        before: &Plugin,
        now: Option<&Plugin>,
    ) -> Result<Vec<Action>, UpdateError<PluginField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let edits = PluginField::ALL.map(|field| Edit {
            field,
            before: before.value(field),
            now: now.value(field),
            new: self.0.value(field),
        });
        changes(edits, PluginField::to_field).map_err(UpdateError::ChangedMeanwhile)
    }
}

#[cfg(test)]
mod tests;
