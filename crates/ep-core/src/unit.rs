//! Einzelne Geräte eines Materials, nur dort erfasst, wo es nötig ist.

use std::{error::Error, fmt};

use crate::{
    Action, Date, Day, Field, History, Id, ObjectRef, ObjectState, RestoreError, StockItem, Unit,
    UpdateError, Value,
    edit::{Edit, changes, text_value},
};

// Die Namen hier und in `UnitField::to_field` stehen in gespeicherten
// Änderungen und dürfen sich nicht ändern. Am Material erkennt man, dass ein
// Objekt ein einzelnes Gerät ist.
pub(crate) const MATERIAL: &str = "unit.material";

/// Ein einzelnes Gerät, wie es sich aus dem Verlauf ergibt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StockUnit {
    pub id: Id,
    /// Zu welchem Material es gehört. Das bleibt für immer gleich.
    pub material: Id,
    pub serial_number: String,
    pub inspection_date: Option<Day>,
    pub defective: bool,
    pub note: String,
}

impl StockUnit {
    /// Geräte stehen im Verlauf beim Material, nicht bei einem Projekt.
    pub const fn object(id: Id) -> ObjectRef {
        StockItem::object(id)
    }

    /// `None`, wenn es unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        Self::from_state(id, &history.object_state(Self::object(id))?)
    }

    /// Alle nicht gelöschten Geräte, sortiert nach Seriennummer.
    pub fn all(history: &History) -> Vec<Self> {
        let mut units: Vec<Self> = history
            .state()
            .iter()
            .filter(|(object, _)| **object == Self::object(object.object))
            .filter_map(|(object, state)| Self::from_state(object.object, state))
            .collect();
        units.sort_by_cached_key(|unit| (unit.serial_number.to_lowercase(), unit.id));
        units
    }

    /// Gehört dieser Stand zu einem Gerät, auch einem gelöschten?
    pub(crate) fn is_unit(state: &ObjectState<'_>) -> bool {
        state.fields.contains_key(&Field::new(MATERIAL))
    }

    fn from_state(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        if state.is_deleted() {
            return None;
        }
        Self::read(id, state)
    }

    /// Die Angaben, auch wenn es gelöscht ist.
    pub(crate) fn read(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        let value = |field: Field| match &state.fields.get(&field)?.current.action {
            Action::Set { value, .. } => Some(value),
            Action::Delete | Action::Restore => None,
        };
        let text = |field: UnitField| match value(field.to_field()) {
            Some(Value::Text(text)) => text.as_str(),
            _ => "",
        };
        let Some(Value::Id(material)) = value(Field::new(MATERIAL)) else {
            return None;
        };
        Some(Self {
            id,
            material: *material,
            serial_number: text(UnitField::SerialNumber).to_owned(),
            inspection_date: Date::from_iso(text(UnitField::InspectionDate)).and_then(Date::to_day),
            defective: value(UnitField::Defective.to_field()) == Some(&Value::Bool(true)),
            note: text(UnitField::Note).to_owned(),
        })
    }

    /// Muss das Gerät jetzt geprüft werden? Am eingetragenen Tag selbst gilt
    /// die alte Prüfung noch, aber es ist Zeit. Defekte Geräte sind nicht im
    /// Einsatz und brauchen keine Prüfung.
    pub fn needs_inspection(&self, today: Day) -> bool {
        !self.defective && self.inspection_date.is_some_and(|due| due <= today)
    }

    /// Aktionen, die bei `field` den alten Wert `old` zurückholen. Danach muss
    /// das Gerät dieselben Regeln erfüllen wie nach dem Bearbeiten.
    pub fn restore(&self, field: UnitField, old: &Value) -> Result<Vec<Action>, RestoreError> {
        let text = || match old {
            Value::Empty => Ok(""),
            Value::Text(text) => Ok(text.as_str()),
            _ => Err(RestoreError::Invalid),
        };
        let mut draft = UnitDraft::from(self);
        match field {
            UnitField::SerialNumber => draft.serial_number = text()?.to_owned(),
            UnitField::Note => draft.note = text()?.to_owned(),
            UnitField::InspectionDate => {
                draft.inspection_date = match text()? {
                    "" => None,
                    text => {
                        let day = Date::from_iso(text).and_then(Date::to_day);
                        Some(day.ok_or(RestoreError::Invalid)?)
                    }
                };
            }
            UnitField::Defective => match old {
                Value::Bool(defective) => draft.defective = *defective,
                _ => return Err(RestoreError::Invalid),
            },
        }
        let details = draft.check().map_err(|errors| {
            if errors.contains(&UnitError::NotRecognizable) {
                RestoreError::NotRecognizable
            } else {
                RestoreError::Invalid
            }
        })?;
        details
            .update(self, Some(self))
            .map_err(|_| RestoreError::Invalid)
    }

    /// Für die Berechnung der Verfügbarkeit.
    pub(crate) fn to_unit(&self) -> Unit {
        Unit {
            serial_number: (!self.serial_number.is_empty()).then(|| self.serial_number.clone()),
            inspection_date: self.inspection_date,
            defective: self.defective,
        }
    }

    fn value(&self, field: UnitField) -> Value {
        match field {
            UnitField::SerialNumber => text_value(&self.serial_number),
            UnitField::InspectionDate => self
                .inspection_date
                .map_or(Value::Empty, |day| Value::Text(Date::from(day).to_string())),
            UnitField::Defective => Value::Bool(self.defective),
            UnitField::Note => text_value(&self.note),
        }
    }
}

/// Eine einzeln änderbare Angabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnitField {
    SerialNumber,
    InspectionDate,
    Defective,
    Note,
}

impl UnitField {
    pub const ALL: [Self; 4] = [
        Self::SerialNumber,
        Self::InspectionDate,
        Self::Defective,
        Self::Note,
    ];

    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::SerialNumber => "unit.serial_number",
            Self::InspectionDate => "unit.inspection_date",
            Self::Defective => "unit.defective",
            Self::Note => "unit.note",
        })
    }
}

/// Eingaben für ein Gerät, noch ungeprüft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitDraft {
    pub serial_number: String,
    pub inspection_date: Option<Day>,
    pub defective: bool,
    pub note: String,
}

impl From<&StockUnit> for UnitDraft {
    fn from(unit: &StockUnit) -> Self {
        Self {
            serial_number: unit.serial_number.clone(),
            inspection_date: unit.inspection_date,
            defective: unit.defective,
            note: unit.note.clone(),
        }
    }
}

impl UnitDraft {
    /// Wie [`crate::ProjectDraft::rebase`].
    pub fn rebase(&mut self, before: &StockUnit, now: &StockUnit) {
        if self.serial_number.trim() == before.serial_number {
            self.serial_number.clone_from(&now.serial_number);
        }
        if self.inspection_date == before.inspection_date {
            self.inspection_date = now.inspection_date;
        }
        if self.defective == before.defective {
            self.defective = now.defective;
        }
        if self.note.trim() == before.note {
            self.note.clone_from(&now.note);
        }
    }

    /// Prüft die Eingaben und entfernt Leerraum am Rand. Bei Fehlern stehen
    /// alle auf einmal im Ergebnis.
    pub fn check(&self) -> Result<UnitDetails, Vec<UnitError>> {
        let trimmed = Self {
            serial_number: self.serial_number.trim().to_owned(),
            note: self.note.trim().to_owned(),
            ..*self
        };
        let mut errors = Vec::new();
        if trimmed.serial_number.is_empty() && trimmed.note.is_empty() {
            errors.push(UnitError::NotRecognizable);
        }
        for (field, text) in [
            (UnitField::SerialNumber, &trimmed.serial_number),
            (UnitField::Note, &trimmed.note),
        ] {
            if text.chars().count() > UnitDetails::max_length(field) {
                errors.push(UnitError::TooLong(field));
            }
        }
        if errors.is_empty() {
            Ok(UnitDetails(trimmed))
        } else {
            Err(errors)
        }
    }
}

/// Was an den Eingaben nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitError {
    /// Ohne Seriennummer und Bemerkung findet niemand das Gerät wieder.
    NotRecognizable,
    TooLong(UnitField),
}

impl fmt::Display for UnitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRecognizable => f.write_str(
                "Bitte gib eine Seriennummer ein. Hat das Gerät keine, beschreib es bei der \
                 Bemerkung.",
            ),
            Self::TooLong(field) => write!(
                f,
                "Das ist zu lang. Erlaubt sind {} Zeichen.",
                UnitDetails::max_length(*field)
            ),
        }
    }
}

impl Error for UnitError {}

/// Geprüfte Angaben, entstanden aus [`UnitDraft::check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitDetails(UnitDraft);

impl UnitDetails {
    /// Höchstlänge in Zeichen.
    pub const fn max_length(field: UnitField) -> usize {
        match field {
            UnitField::Note => 10_000,
            _ => 200,
        }
    }

    /// Aktionen, die ein Gerät bei `material` anlegen.
    pub fn create(&self, material: Id) -> Vec<Action> {
        let unit = self.with_ids(Id::from_u128(0), material);
        let details = UnitField::ALL
            .into_iter()
            .map(|field| (field.to_field(), unit.value(field)))
            .filter(|(_, value)| !matches!(value, Value::Empty | Value::Bool(false)));
        [(Field::new(MATERIAL), Value::Id(material))]
            .into_iter()
            .chain(details)
            .map(|(field, value)| Action::Set { field, value })
            .collect()
    }

    /// Wie [`crate::ProjectDetails::update`].
    pub fn update(
        &self,
        before: &StockUnit,
        now: Option<&StockUnit>,
    ) -> Result<Vec<Action>, UpdateError<UnitField>> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let new = self.with_ids(now.id, now.material);
        let edits = UnitField::ALL.map(|field| Edit {
            field,
            before: before.value(field),
            now: now.value(field),
            new: new.value(field),
        });
        changes(edits, UnitField::to_field).map_err(UpdateError::ChangedMeanwhile)
    }

    fn with_ids(&self, id: Id, material: Id) -> StockUnit {
        let draft = self.0.clone();
        StockUnit {
            id,
            material,
            serial_number: draft.serial_number,
            inspection_date: draft.inspection_date,
            defective: draft.defective,
            note: draft.note,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Option<Day> {
        Date::from_iso(text)?.to_day()
    }

    fn unit() -> StockUnit {
        StockUnit {
            id: Id::from_u128(1),
            material: Id::from_u128(2),
            serial_number: "BEISPIEL-1".to_owned(),
            inspection_date: day("2027-03-01"),
            defective: false,
            note: String::new(),
        }
    }

    #[test]
    fn inspection_is_needed_from_its_day_on() {
        let unit = unit();
        for (today, expected) in [
            ("2027-02-28", false),
            ("2027-03-01", true),
            ("2027-03-02", true),
        ] {
            assert_eq!(unit.needs_inspection(day(today).unwrap()), expected);
        }
        let today = day("2028-01-01").unwrap();
        let defective = StockUnit {
            defective: true,
            ..unit.clone()
        };
        let undated = StockUnit {
            inspection_date: None,
            ..unit
        };
        assert!(!defective.needs_inspection(today));
        assert!(!undated.needs_inspection(today));
    }

    #[test]
    fn input_must_identify_the_unit() {
        let empty = UnitDraft {
            serial_number: " ".to_owned(),
            defective: true,
            ..UnitDraft::default()
        };
        assert_eq!(empty.check(), Err(vec![UnitError::NotRecognizable]));
        let described = UnitDraft {
            note: "Delle am Bügel".to_owned(),
            ..empty
        };
        assert!(described.check().is_ok());
        let long = UnitDraft {
            serial_number: "x".repeat(201),
            ..UnitDraft::default()
        };
        assert_eq!(
            long.check(),
            Err(vec![UnitError::TooLong(UnitField::SerialNumber)])
        );
    }

    #[test]
    fn restoring_keeps_the_unit_recognizable() {
        let only_serial = unit();
        let described = StockUnit {
            note: "Delle am Bügel".to_owned(),
            ..unit()
        };
        let set = |field: UnitField, value: Value| {
            let field = field.to_field();
            Ok(vec![Action::Set { field, value }])
        };
        let serial = UnitField::SerialNumber;
        assert_eq!(
            only_serial.restore(serial, &Value::Empty),
            Err(RestoreError::NotRecognizable)
        );
        assert_eq!(
            described.restore(serial, &Value::Empty),
            set(serial, Value::Empty)
        );
        let only_note = StockUnit {
            serial_number: String::new(),
            ..described.clone()
        };
        assert_eq!(
            only_note.restore(UnitField::Note, &Value::Empty),
            Err(RestoreError::NotRecognizable)
        );
        for (field, old) in [
            (serial, Value::Text("BEISPIEL-0".to_owned())),
            (
                UnitField::InspectionDate,
                Value::Text("2026-03-01".to_owned()),
            ),
            (UnitField::InspectionDate, Value::Empty),
            (UnitField::Defective, Value::Bool(true)),
            (UnitField::Note, Value::Empty),
        ] {
            assert_eq!(described.restore(field, &old), set(field, old));
        }
        // Was schon gilt, wird nicht noch einmal geschrieben.
        assert_eq!(
            described.restore(UnitField::Defective, &Value::Bool(false)),
            Ok(vec![])
        );
    }

    #[test]
    fn restoring_rejects_damaged_values() {
        for (field, old) in [
            (UnitField::SerialNumber, Value::Integer(1)),
            (UnitField::SerialNumber, Value::Text("x".repeat(201))),
            (UnitField::InspectionDate, Value::Text("bald".to_owned())),
            (UnitField::InspectionDate, Value::Bool(true)),
            (UnitField::Defective, Value::Empty),
            (UnitField::Note, Value::Bool(false)),
        ] {
            assert_eq!(unit().restore(field, &old), Err(RestoreError::Invalid));
        }
    }

    #[test]
    fn update_never_overwrites_an_unseen_change() {
        let before = unit();
        let now = StockUnit {
            defective: true,
            inspection_date: day("2028-03-01"),
            ..before.clone()
        };
        let mut mine = UnitDraft {
            inspection_date: None,
            ..UnitDraft::from(&before)
        };
        let update = |draft: &UnitDraft, seen| draft.check().unwrap().update(seen, Some(&now));
        assert_eq!(
            update(&mine, &before),
            Err(UpdateError::ChangedMeanwhile(vec![
                UnitField::InspectionDate
            ]))
        );
        mine.rebase(&before, &now);
        assert!(mine.defective);
        assert_eq!(
            update(&mine, &now),
            Ok(vec![Action::Set {
                field: UnitField::InspectionDate.to_field(),
                value: Value::Empty,
            }])
        );
        assert_eq!(
            mine.check().unwrap().update(&before, None),
            Err(UpdateError::Deleted)
        );
    }
}
