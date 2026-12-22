//! Übersetzt Einträge aus dem Verlauf in Text für die Oberfläche.

use ep_core::{
    Action, Date, Field, History, Id, ObjectRef, PackingField, Project, ProjectField, StockField,
    StockItem, UnitField, Value, WallTime, WikiField, WikiPage,
};
use ep_web_store::Account;

use crate::{browser::local_time, format};

/// Name eines Objekts. Er ist auch bekannt, wenn es gerade als gelöscht gilt.
pub fn object_name(current: &History, object: ObjectRef) -> String {
    let named = |object, field| match value_of(current, object, field)? {
        Value::Text(text) => Some(text),
        _ => None,
    };
    let material = |id| named(StockItem::object(id), StockField::Title.to_field());
    match Kind::of(current, object) {
        Kind::Project => named(object, ProjectField::Name.to_field()),
        Kind::Stock => named(object, StockField::Title.to_field()),
        Kind::Unit => named(object, UnitField::SerialNumber.to_field())
            .or_else(|| named(object, UnitField::Note.to_field())),
        Kind::PackingEntry => match value_of(current, object, PackingField::Material.to_field()) {
            Some(Value::Id(id)) => material(id).or_else(|| Some("Gelöschtes Material".to_owned())),
            _ => None,
        },
        Kind::WikiPage => named(object, WikiField::Title.to_field()),
        Kind::Other => None,
    }
    .unwrap_or_else(|| "Ohne Namen".to_owned())
}

/// Sagt, was für ein Objekt es ist, zum Beispiel „Packliste von Gala“.
pub fn object_kind(current: &History, object: ObjectRef) -> String {
    let project = || object_name(current, Project::object(object.project));
    match Kind::of(current, object) {
        Kind::Project => "Projekt".to_owned(),
        Kind::Stock => "Material".to_owned(),
        Kind::Unit => "Einzelnes Gerät".to_owned(),
        Kind::PackingEntry => format!("Packliste von {}", project()),
        Kind::WikiPage => "Wiki-Seite".to_owned(),
        Kind::Other => format!("Eintrag in {}", project()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Project,
    Stock,
    Unit,
    PackingEntry,
    WikiPage,
    Other,
}

impl Kind {
    fn of(current: &History, object: ObjectRef) -> Self {
        if object == Project::object(object.object) {
            return Self::Project;
        }
        if object == WikiPage::object(object.object) {
            return Self::WikiPage;
        }
        let state = current.object_state(object);
        let has = |field| {
            let state = state.as_ref();
            state.is_some_and(|state| state.fields.contains_key(&field))
        };
        if object == StockItem::object(object.object) {
            // Am Verweis auf das Material erkennt auch `ep-core` ein Gerät.
            if has(Field::new("unit.material")) {
                Self::Unit
            } else {
                Self::Stock
            }
        } else if has(PackingField::Material.to_field()) {
            Self::PackingEntry
        } else {
            Self::Other
        }
    }
}

fn value_of(current: &History, object: ObjectRef, field: Field) -> Option<Value> {
    match &current
        .object_state(object)?
        .fields
        .get(&field)?
        .current
        .action
    {
        Action::Set { value, .. } => Some(value.clone()),
        _ => None,
    }
}

/// Beschriftung eines Feldes. Unbekannte, etwa aus einer neueren Version,
/// stehen mit ihrem gespeicherten Namen da.
pub fn field_label(field: &Field) -> String {
    let project = ProjectField::ALL.map(|known| {
        let label = match known {
            ProjectField::Name => "Name",
            ProjectField::Location => "Location",
            ProjectField::Period => "Dauer",
            ProjectField::Note => "Notiz",
        };
        (known.to_field(), label)
    });
    let stock = StockField::ALL.map(|known| {
        let label = match known {
            StockField::Title => "Titel",
            StockField::Quantity => "Stückzahl",
            StockField::Place => "Standort",
            StockField::Description => "Beschreibung",
            StockField::Specifics => "Besonderheiten",
        };
        (known.to_field(), label)
    });
    let unit = UnitField::ALL.map(|known| {
        let label = match known {
            UnitField::SerialNumber => "Seriennummer",
            UnitField::InspectionDate => "Nächste Prüfung",
            UnitField::Defective => "Defekt",
            UnitField::Note => "Bemerkung",
        };
        (known.to_field(), label)
    });
    let packing = PackingField::ALL.map(|known| {
        let label = match known {
            PackingField::Material => "Material",
            PackingField::Quantity => "Menge",
            PackingField::Packed => "Gepackt",
            PackingField::Returned => "Zurück im Lager",
        };
        (known.to_field(), label)
    });
    let wiki = WikiField::ALL.map(|known| {
        let label = match known {
            WikiField::Title => "Titel",
            WikiField::Text => "Text",
        };
        (known.to_field(), label)
    });
    let mut labels = project
        .into_iter()
        .chain(stock)
        .chain(unit)
        .chain(packing)
        .chain(wiki);
    labels
        .find(|(known, _)| known == field)
        .map_or_else(|| field.as_str().to_owned(), |(_, label)| label.to_owned())
}

/// Der Wert eines Feldes zum Lesen.
pub fn value_text(current: &History, field: &Field, value: &Value) -> String {
    match value {
        Value::Empty => "Leer".to_owned(),
        Value::Bool(true) => "Ja".to_owned(),
        Value::Bool(false) => "Nein".to_owned(),
        Value::Integer(number) => number.to_string(),
        Value::Text(text) => {
            let known = if *field == ProjectField::Period.to_field() {
                Project::read_period(value).map(format::period)
            } else if *field == UnitField::InspectionDate.to_field() {
                Date::from_iso(text).and_then(Date::to_day).map(format::day)
            } else {
                None
            };
            known.unwrap_or_else(|| text.clone())
        }
        Value::Id(id) => object_name(current, StockItem::object(*id)),
    }
}

/// „Du“, der Name oder, wenn er hier nicht bekannt ist, ein Teil der Kennung.
/// Damit lassen sich auch Unbekannte unterscheiden.
pub fn person_name(account: &Account, person: Id) -> String {
    if account.id == Some(person) {
        return "Du".to_owned();
    }
    account.names.get(&person).cloned().unwrap_or_else(|| {
        let id = person.to_string();
        format!("Unbekannte Person {}", &id[id.len() - 4..])
    })
}

pub fn time_text(time: WallTime) -> String {
    local_time(time).unwrap_or_else(|| "Zeit unbekannt".to_owned())
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, PackingEntry};

    use super::*;

    const GALA: Id = Id::from_u128(10);
    const LAMP: Id = Id::from_u128(2);

    fn set(field: Field, value: Value) -> Action {
        Action::Set { field, value }
    }

    fn text(field: Field, value: &str) -> Action {
        set(field, Value::Text(value.to_owned()))
    }

    fn history(actions: impl IntoIterator<Item = (ObjectRef, Action)>) -> History {
        let mut history = History::default();
        for (number, (object, action)) in actions.into_iter().enumerate() {
            let id = Id::from_u128(100 + number as u128);
            let now = WallTime::from_unix_millis(1);
            let content = history
                .next_change(id, now, GALA, GALA, object, action)
                .unwrap();
            history.insert(Change {
                content,
                signature: None,
            });
        }
        history
    }

    #[test]
    fn every_kind_of_object_has_a_name() {
        let (project, lamp) = (Project::object(GALA), StockItem::object(LAMP));
        let unit = StockItem::object(Id::from_u128(3));
        let page = WikiPage::object(Id::from_u128(6));
        let base = [
            (project, text(ProjectField::Name.to_field(), "Gala")),
            (lamp, text(StockField::Title.to_field(), "Lampe")),
            (unit, set(Field::new("unit.material"), Value::Id(LAMP))),
            (unit, text(UnitField::Note.to_field(), "Kratzer")),
            (project, Action::Delete),
            (page, text(WikiField::Title.to_field(), "Hazer")),
        ];
        let plan = PackingEntry::plan(&History::default(), GALA, LAMP, 2, Id::from_u128(4));
        let packed = plan[0].0;
        let other = ObjectRef {
            project: GALA,
            object: Id::from_u128(5),
        };
        let current = history(base.into_iter().chain(plan));
        for (object, name, kind) in [
            (project, "Gala", "Projekt"),
            (lamp, "Lampe", "Material"),
            (unit, "Kratzer", "Einzelnes Gerät"),
            (packed, "Lampe", "Packliste von Gala"),
            (page, "Hazer", "Wiki-Seite"),
            (other, "Ohne Namen", "Eintrag in Gala"),
        ] {
            assert_eq!(object_name(&current, object), name);
            assert_eq!(object_kind(&current, object), kind);
        }
    }

    #[test]
    fn values_are_readable() {
        let none = History::default();
        let period = ProjectField::Period.to_field();
        let due = UnitField::InspectionDate.to_field();
        let note = ProjectField::Note.to_field();
        for (field, value, expected) in [
            (&period, "2027-01-14/2027-01-18", "14. bis 18. Jan. 2027"),
            (&period, "irgendwas", "irgendwas"),
            (&due, "2027-01-14", "14. Jan. 2027"),
            (&note, "2027-01-14", "2027-01-14"),
        ] {
            let value = Value::Text(value.to_owned());
            assert_eq!(value_text(&none, field, &value), expected);
        }
        assert_eq!(value_text(&none, &note, &Value::Empty), "Leer");
        assert_eq!(value_text(&none, &note, &Value::Bool(true)), "Ja");
        assert_eq!(field_label(&period), "Dauer");
        assert_eq!(field_label(&WikiField::Text.to_field()), "Text");
        assert_eq!(field_label(&Field::new("neu.feld")), "neu.feld");
    }

    #[test]
    fn unknown_people_stay_distinguishable() {
        let account = Account {
            id: Some(Id::from_u128(1)),
            names: [(Id::from_u128(2), "Kim".to_owned())].into(),
            ..Account::default()
        };
        let name = |id| person_name(&account, Id::from_u128(id));
        assert_eq!(name(1), "Du");
        assert_eq!(name(2), "Kim");
        assert_eq!(name(0xabcd), "Unbekannte Person abcd");
    }
}
