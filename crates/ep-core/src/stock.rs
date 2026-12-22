//! Material im Lager: welche Angaben erlaubt sind und wie sie im Verlauf stehen.

use std::{error::Error, fmt};

use crate::{
    Action, Field, History, Id, Material, ObjectRef, ObjectState, StockUnit, UpdateError, Value,
    edit::{Edit, changes, text_value},
};

/// Material gehört zu keinem Projekt. Im Verlauf steht es deshalb unter dieser
/// Kennung, die nie an ein Projekt vergeben wird.
pub(crate) const STOCK: Id = Id::from_u128(0);

/// Eine Sorte Material, wie sie sich aus dem Verlauf ergibt.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StockItem {
    pub id: Id,
    pub title: String,
    pub quantity: u32,
    /// Wo es liegt. Leer, wenn es nicht eingetragen ist.
    pub place: String,
    pub description: String,
    pub specifics: String,
}

impl StockItem {
    pub const fn object(id: Id) -> ObjectRef {
        ObjectRef {
            project: STOCK,
            object: id,
        }
    }

    /// `None`, wenn es unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        Self::from_state(id, &history.object_state(Self::object(id))?)
    }

    /// Alles nicht gelöschte Material, sortiert nach Titel.
    pub fn all(history: &History) -> Vec<Self> {
        let mut items: Vec<Self> = history
            .state()
            .iter()
            .filter(|(object, _)| object.project == STOCK)
            .filter_map(|(object, state)| Self::from_state(object.object, state))
            .collect();
        items.sort_by_cached_key(|item| (item.title.to_lowercase(), item.id));
        items
    }

    fn from_state(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        // Einzelne Geräte stehen unter derselben Kennung, sind aber kein Material.
        let is_shown = !state.is_deleted() && !StockUnit::is_unit(state);
        is_shown.then(|| Self::read(id, state))
    }

    /// Die Angaben, auch wenn es gelöscht ist.
    pub(crate) fn read(id: Id, state: &ObjectState<'_>) -> Self {
        let value = |field: StockField| match &state.fields.get(&field.to_field())?.current.action {
            Action::Set { value, .. } => Some(value),
            Action::Delete | Action::Restore => None,
        };
        let text = |field| match value(field) {
            Some(Value::Text(text)) => text.clone(),
            _ => String::new(),
        };
        Self {
            id,
            title: text(StockField::Title),
            quantity: value(StockField::Quantity).map_or(0, read_quantity),
            place: text(StockField::Place),
            description: text(StockField::Description),
            specifics: text(StockField::Specifics),
        }
    }

    /// Für die Berechnung der Verfügbarkeit.
    pub(crate) fn to_material<'a>(&self, units: impl Iterator<Item = &'a StockUnit>) -> Material {
        Material {
            id: self.id,
            title: self.title.clone(),
            quantity: self.quantity,
            units: units.map(|unit| (unit.id, unit.to_unit())).collect(),
        }
    }

    fn value(&self, field: StockField) -> Value {
        match field {
            StockField::Title => text_value(&self.title),
            StockField::Quantity => Value::Integer(self.quantity.into()),
            StockField::Place => text_value(&self.place),
            StockField::Description => text_value(&self.description),
            StockField::Specifics => text_value(&self.specifics),
        }
    }
}

/// Beschädigte Mengen zählen als 0, damit nichts als frei gilt, was fehlt.
pub(crate) fn read_quantity(value: &Value) -> u32 {
    match value {
        Value::Integer(number) => u32::try_from(*number).unwrap_or(0),
        _ => 0,
    }
}

/// Eine einzeln änderbare Angabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StockField {
    Title,
    Quantity,
    Place,
    Description,
    Specifics,
}

impl StockField {
    pub const ALL: [Self; 5] = [
        Self::Title,
        Self::Quantity,
        Self::Place,
        Self::Description,
        Self::Specifics,
    ];

    // Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::Title => "title",
            Self::Quantity => "quantity",
            Self::Place => "place",
            Self::Description => "description",
            Self::Specifics => "specifics",
        })
    }
}

/// Eingaben für Material, noch ungeprüft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StockDraft {
    pub title: String,
    /// `None`, wenn keine Zahl dasteht.
    pub quantity: Option<u32>,
    pub place: String,
    pub description: String,
    pub specifics: String,
}

impl From<&StockItem> for StockDraft {
    fn from(item: &StockItem) -> Self {
        Self {
            title: item.title.clone(),
            quantity: Some(item.quantity),
            place: item.place.clone(),
            description: item.description.clone(),
            specifics: item.specifics.clone(),
        }
    }
}

impl StockDraft {
    /// Wie [`crate::ProjectDraft::rebase`].
    pub fn rebase(&mut self, before: &StockItem, now: &StockItem) {
        if self.quantity == Some(before.quantity) {
            self.quantity = Some(now.quantity);
        }
        for (mine, before, now) in [
            (&mut self.title, &before.title, &now.title),
            (&mut self.place, &before.place, &now.place),
            (&mut self.description, &before.description, &now.description),
            (&mut self.specifics, &before.specifics, &now.specifics),
        ] {
            if mine.trim() == before {
                mine.clone_from(now);
            }
        }
    }

    /// Prüft die Eingaben und entfernt Leerraum am Rand. Bei Fehlern stehen
    /// alle auf einmal im Ergebnis.
    pub fn check(&self) -> Result<StockDetails, Vec<StockError>> {
        let trimmed = StockItem {
            id: STOCK,
            title: self.title.trim().to_owned(),
            quantity: self.quantity.unwrap_or(0),
            place: self.place.trim().to_owned(),
            description: self.description.trim().to_owned(),
            specifics: self.specifics.trim().to_owned(),
        };
        let mut errors = Vec::new();
        if trimmed.title.is_empty() {
            errors.push(StockError::TitleMissing);
        }
        if !(1..=StockDetails::MAX_QUANTITY).contains(&trimmed.quantity) {
            errors.push(StockError::QuantityInvalid);
        }
        for (field, text) in [
            (StockField::Title, &trimmed.title),
            (StockField::Place, &trimmed.place),
            (StockField::Description, &trimmed.description),
            (StockField::Specifics, &trimmed.specifics),
        ] {
            if text.chars().count() > StockDetails::max_length(field) {
                errors.push(StockError::TooLong(field));
            }
        }
        if errors.is_empty() {
            Ok(StockDetails(trimmed))
        } else {
            Err(errors)
        }
    }
}

/// Was an den Eingaben nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StockError {
    TitleMissing,
    QuantityInvalid,
    TooLong(StockField),
}

impl fmt::Display for StockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TitleMissing => f.write_str("Bitte gib einen Titel ein."),
            Self::QuantityInvalid => write!(
                f,
                "Bitte gib eine ganze Zahl von 1 bis {} ein.",
                StockDetails::MAX_QUANTITY
            ),
            Self::TooLong(field) => write!(
                f,
                "Das ist zu lang. Erlaubt sind {} Zeichen.",
                StockDetails::max_length(*field)
            ),
        }
    }
}

impl Error for StockError {}

/// Geprüfte Angaben, entstanden aus [`StockDraft::check`].
// Die Kennung darin ist bedeutungslos und nach außen nicht sichtbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StockDetails(StockItem);

impl StockDetails {
    pub const MAX_QUANTITY: u32 = 1_000_000;

    /// Höchstlänge in Zeichen.
    pub const fn max_length(field: StockField) -> usize {
        match field {
            StockField::Description | StockField::Specifics => 10_000,
            _ => 200,
        }
    }

    /// Aktionen, die neues Material anlegen. Leere Angaben fehlen darin.
    pub fn create(&self) -> Vec<Action> {
        StockField::ALL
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
        before: &StockItem,
        now: Option<&StockItem>,
    ) -> Result<Vec<Action>, UpdateError<StockField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let edits = StockField::ALL.map(|field| Edit {
            field,
            before: before.value(field),
            now: now.value(field),
            new: self.0.value(field),
        });
        changes(edits, StockField::to_field).map_err(UpdateError::ChangedMeanwhile)
    }
}
