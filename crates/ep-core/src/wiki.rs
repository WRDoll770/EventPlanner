//! Wiki: welche Angaben erlaubt sind und wie Seiten im Verlauf stehen.

use std::{cmp::Reverse, error::Error, fmt};

use crate::{
    Action, Field, FieldState, History, Id, ObjectRef, ObjectState, Timestamp, UpdateError, Value,
    edit::{Edit, changes, text_value},
};

/// Das Wiki gehört zu keinem Projekt. Im Verlauf steht es deshalb unter dieser
/// Kennung, die nie an ein Projekt vergeben wird. Unter 0 steht das Material.
pub(crate) const WIKI: Id = Id::from_u128(1);

/// Eine Seite, wie sie sich aus dem Verlauf ergibt.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WikiPage {
    pub id: Id,
    pub title: String,
    /// Der Text in Markdown.
    pub text: String,
}

impl WikiPage {
    pub const fn object(id: Id) -> ObjectRef {
        ObjectRef {
            project: WIKI,
            object: id,
        }
    }

    /// `None`, wenn sie unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        Self::from_state(id, &history.object_state(Self::object(id))?)
    }

    /// Alle nicht gelöschten Seiten, sortiert nach Titel.
    pub fn all(history: &History) -> Vec<Self> {
        let mut pages: Vec<Self> = history
            .state()
            .iter()
            .filter(|(object, _)| object.project == WIKI)
            .filter_map(|(object, state)| Self::from_state(object.object, state))
            .collect();
        pages.sort_by_cached_key(|page| (page.title.to_lowercase(), page.id));
        pages
    }

    fn from_state(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        (!state.is_deleted()).then(|| Self::read(id, state))
    }

    /// Liest die Angaben, auch die einer gelöschten Seite.
    pub(crate) fn read(id: Id, state: &ObjectState<'_>) -> Self {
        let text = |field: WikiField| {
            let state = state.fields.get(&field.to_field())?;
            text_of(&state.current.action).map(str::to_owned)
        };
        Self {
            id,
            title: text(WikiField::Title).unwrap_or_default(),
            text: text(WikiField::Text).unwrap_or_default(),
        }
    }

    fn value(&self, field: WikiField) -> Value {
        text_value(self.get(field))
    }

    fn get(&self, field: WikiField) -> &str {
        match field {
            WikiField::Title => &self.title,
            WikiField::Text => &self.text,
        }
    }

    /// Angaben, die jemand gleichzeitig anders geändert hat. Zu sehen ist die
    /// neueste Fassung, die andere steht nur im Verlauf.
    pub fn overridden(history: &History, id: Id) -> Vec<WikiField> {
        let Some(state) = history.object_state(Self::object(id)) else {
            return Vec::new();
        };
        let has_other_text = |field: &FieldState<'_>| {
            let current = text_of(&field.current.action);
            let mut others = field.concurrent.iter();
            others.any(|change| text_of(&change.action) != current)
        };
        WikiField::ALL
            .into_iter()
            .filter(|field| {
                state
                    .fields
                    .get(&field.to_field())
                    .is_some_and(has_other_text)
            })
            .collect()
    }
}

/// Der gesetzte Text. Ein geleertes oder beschädigtes Feld zählt als leer.
fn text_of(action: &Action) -> Option<&str> {
    match action {
        Action::Set {
            value: Value::Text(text),
            ..
        } => Some(text),
        Action::Set { .. } => Some(""),
        _ => None,
    }
}

/// Eine frühere oder die jetzige Fassung einer Angabe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WikiVersion {
    /// Kennung der Änderung, aus der sie stammt.
    pub change: Id,
    pub timestamp: Timestamp,
    pub author: Id,
    pub field: WikiField,
    pub content: String,
    /// Ist das der Inhalt, den die Seite jetzt zeigt?
    pub is_current: bool,
}

impl WikiVersion {
    /// Alle Fassungen einer Seite, die neueste zuerst.
    pub fn all(history: &History, page: Id) -> Vec<Self> {
        let object = WikiPage::object(page);
        let mut versions = Vec::new();
        for field in WikiField::ALL {
            let name = field.to_field();
            let mut current = None;
            for change in history.field_changes(object, &name) {
                let content = text_of(&change.action).unwrap_or_default();
                let current = *current.get_or_insert(content);
                versions.push(Self {
                    change: change.id,
                    timestamp: change.timestamp,
                    author: change.author,
                    field,
                    content: content.to_owned(),
                    is_current: content == current,
                });
            }
        }
        versions.sort_by_key(|version| Reverse((version.timestamp, version.change)));
        versions
    }

    /// Aktionen, die diese Fassung wieder zur jetzigen machen.
    ///
    /// Der bisherige Inhalt bleibt im Verlauf. Eine gelöschte Seite kommt
    /// dadurch nicht zurück, darum ist das ein Fehler.
    pub fn restore(&self, now: Option<&WikiPage>) -> Result<Vec<Action>, UpdateError<WikiField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        if now.get(self.field) == self.content {
            return Ok(Vec::new());
        }
        Ok(vec![Action::Set {
            field: self.field.to_field(),
            value: text_value(&self.content),
        }])
    }
}

/// Eine einzeln änderbare Angabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WikiField {
    Title,
    Text,
}

impl WikiField {
    pub const ALL: [Self; 2] = [Self::Title, Self::Text];

    // Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::Title => "title",
            Self::Text => "text",
        })
    }
}

/// Eingaben für eine Seite, noch ungeprüft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WikiDraft {
    pub title: String,
    pub text: String,
}

impl From<&WikiPage> for WikiDraft {
    fn from(page: &WikiPage) -> Self {
        Self {
            title: page.title.clone(),
            text: page.text.clone(),
        }
    }
}

impl WikiDraft {
    /// Wie [`crate::ProjectDraft::rebase`].
    pub fn rebase(&mut self, before: &WikiPage, now: &WikiPage) {
        if self.title.trim() == before.title {
            self.title.clone_from(&now.title);
        }
        if trim_text(&self.text) == before.text {
            self.text.clone_from(&now.text);
        }
    }

    /// Prüft die Eingaben und entfernt Leerraum am Rand. Bei Fehlern stehen
    /// alle auf einmal im Ergebnis.
    pub fn check(&self) -> Result<WikiDetails, Vec<WikiError>> {
        let trimmed = WikiPage {
            id: WIKI,
            title: self.title.trim().to_owned(),
            text: trim_text(&self.text).to_owned(),
        };
        let mut errors = Vec::new();
        if trimmed.title.is_empty() {
            errors.push(WikiError::TitleMissing);
        }
        for field in WikiField::ALL {
            if trimmed.get(field).chars().count() > WikiDetails::max_length(field) {
                errors.push(WikiError::TooLong(field));
            }
        }
        if errors.is_empty() {
            Ok(WikiDetails(trimmed))
        } else {
            Err(errors)
        }
    }
}

/// Leerzeichen am Anfang der ersten Zeile bleiben, weil Einrückung in Markdown
/// eine Bedeutung hat.
fn trim_text(text: &str) -> &str {
    let text = text.trim_end();
    let start = text.len() - text.trim_start().len();
    let line = text[..start].rfind('\n').map_or(0, |index| index + 1);
    &text[line..]
}

/// Was an den Eingaben nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WikiError {
    TitleMissing,
    TooLong(WikiField),
}

impl fmt::Display for WikiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TitleMissing => f.write_str("Bitte gib einen Titel ein."),
            Self::TooLong(field) => write!(
                f,
                "Das ist zu lang. Erlaubt sind {} Zeichen.",
                WikiDetails::max_length(*field)
            ),
        }
    }
}

impl Error for WikiError {}

/// Geprüfte Angaben, entstanden aus [`WikiDraft::check`].
// Die Kennung darin ist bedeutungslos und nach außen nicht sichtbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WikiDetails(WikiPage);

impl WikiDetails {
    /// Höchstlänge in Zeichen. Der Verlauf behält jede Fassung ganz, darum ist
    /// auch der Text begrenzt.
    pub const fn max_length(field: WikiField) -> usize {
        match field {
            WikiField::Title => 200,
            WikiField::Text => 100_000,
        }
    }

    /// Aktionen, die eine neue Seite anlegen. Leere Angaben fehlen darin.
    pub fn create(&self) -> Vec<Action> {
        WikiField::ALL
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
        before: &WikiPage,
        now: Option<&WikiPage>,
    ) -> Result<Vec<Action>, UpdateError<WikiField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let edits = WikiField::ALL.map(|field| Edit {
            field,
            before: before.value(field),
            now: now.value(field),
            new: self.0.value(field),
        });
        changes(edits, WikiField::to_field).map_err(UpdateError::ChangedMeanwhile)
    }
}

#[cfg(test)]
mod tests;
