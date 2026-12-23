//! Übersetzt Einträge aus dem Verlauf in Text für die Oberfläche.

use ep_core::{
    Action, ChatMessage, ChecklistField, Date, Field, FileContent, FileField, FileNode, GdtfFile,
    History, Id, ModelField, ModelPlacement, ModelStart, ObjectRef, PackingField, Plugin,
    PluginField, PluginNumber, PluginVersionDetails, Project, ProjectField, ProjectModel,
    StockField, StockItem, UnitField, UnseenDeletion, Value, WallTime, WikiField, WikiPage,
};
use ep_planner::Part;
use ep_web_store::Account;

use crate::{browser::local_time, chat::excerpt, format};

/// Verweis eines einzelnen Geräts auf sein Material.
const UNIT_MATERIAL: &str = "unit.material";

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
        Kind::Gdtf => value_of(current, object, GdtfFile::field())
            .and_then(|value| Some(GdtfFile::read_value(&value)?.1.title())),
        Kind::Plugin => named(object, PluginField::Title.to_field()),
        Kind::Message => value_of(current, object, ChatMessage::field())
            .map(|value| excerpt(message_text(&value))),
        Kind::Task => named(object, ChecklistField::TaskTitle.to_field()),
        Kind::Confirmation => Some("Bestätigter Punkt".to_owned()),
        Kind::File => named(object, FileField::Name.of_file()),
        Kind::Folder => FileField::Name
            .of_folder()
            .and_then(|field| named(object, field)),
        Kind::Plan(part) => part.name(current, object),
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
        Kind::Gdtf => "GDTF-Datei".to_owned(),
        Kind::Plugin => "Plugin".to_owned(),
        Kind::Message => "Nachricht im Chat".to_owned(),
        Kind::Task => format!("Aufgabe in {}", project()),
        Kind::Confirmation => format!("Checkliste von {}", project()),
        Kind::File => format!("Datei in {}", project()),
        Kind::Folder => format!("Ordner in {}", project()),
        Kind::Plan(part) => format!("{} in {}", part.label(), project()),
        Kind::Other => format!("Eintrag in {}", project()),
    }
}

/// Name für Stellen, an denen nicht dabeisteht, was für ein Objekt es ist, zum
/// Beispiel „Zuleitung Bühne links“.
pub fn object_title(current: &History, object: ObjectRef) -> String {
    let name = object_name(current, object);
    match Kind::of(current, object) {
        Kind::WikiPage => format!("Wiki-Seite {name}"),
        Kind::Gdtf => format!("GDTF-Datei {name}"),
        Kind::Plugin => format!("Plugin {name}"),
        Kind::Message => format!("Nachricht {name}"),
        Kind::Task => format!("Aufgabe {name}"),
        Kind::File => format!("Datei {name}"),
        Kind::Folder => format!("Ordner {name}"),
        Kind::Plan(part) => format!("{} {name}", part.label()),
        Kind::Project
        | Kind::Stock
        | Kind::Unit
        | Kind::PackingEntry
        | Kind::Confirmation
        | Kind::Other => name,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Project,
    Stock,
    Unit,
    PackingEntry,
    WikiPage,
    Gdtf,
    Plugin,
    Message,
    Task,
    Confirmation,
    File,
    Folder,
    Plan(Part),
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
        if GdtfFile::is_in_library(object) {
            return Self::Gdtf;
        }
        if object == Plugin::object(object.object) {
            return Self::Plugin;
        }
        if object == ChatMessage::object(object.object) {
            return Self::Message;
        }
        let state = current.object_state(object);
        let has = |field| {
            let state = state.as_ref();
            state.is_some_and(|state| state.fields.contains_key(&field))
        };
        if object == StockItem::object(object.object) {
            // Am Verweis auf das Material erkennt auch `ep-core` ein Gerät.
            if has(Field::new(UNIT_MATERIAL)) {
                Self::Unit
            } else {
                Self::Stock
            }
        } else if has(PackingField::Material.to_field()) {
            Self::PackingEntry
        } else if has(ChecklistField::TaskTitle.to_field()) {
            Self::Task
        } else if has(ChecklistField::Confirmed.to_field()) {
            Self::Confirmation
        } else if FileField::ALL.iter().any(|field| has(field.of_file())) {
            Self::File
        } else if FileField::ALL
            .iter()
            .any(|field| field.of_folder().is_some_and(&has))
        {
            Self::Folder
        } else {
            Part::of(current, object).map_or(Self::Other, Self::Plan)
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
    let model = ModelField::ALL.map(|known| {
        let label = match known {
            ModelField::Model => "3D-Modell",
            ModelField::Start => "Startpunkt im 3D-Modell",
            ModelField::Placement => "Ausrichtung des 3D-Modells",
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
    let plugin = PluginField::ALL.map(|known| {
        let label = match known {
            PluginField::Title => "Titel",
            PluginField::Description => "Beschreibung",
            PluginField::Desk => "Pult",
            PluginField::Author => "Autor",
            PluginField::Images => "Bilder",
        };
        (known.to_field(), label)
    });
    let checklist = ChecklistField::ALL.map(|known| {
        let label = match known {
            ChecklistField::TaskTitle => "Aufgabe",
            ChecklistField::TaskDone => "Erledigt",
            ChecklistField::Confirmed => "Passt so",
        };
        (known.to_field(), label)
    });
    let files = FileField::ALL.map(|known| {
        let label = match known {
            FileField::Name => "Name",
            FileField::Folder => "Liegt in",
            FileField::Content => "Inhalt",
        };
        (known, label)
    });
    let folders = files
        .into_iter()
        .filter_map(|(known, label)| Some((known.of_folder()?, label)));
    let files = files.map(|(known, label)| (known.of_file(), label));
    let mut labels = project
        .into_iter()
        .chain(model)
        .chain(stock)
        .chain(unit)
        .chain([(Field::new(UNIT_MATERIAL), "Material")])
        .chain(packing)
        .chain(wiki)
        .chain([(ChatMessage::field(), "Nachricht")])
        .chain([(GdtfFile::field(), "Fassung")])
        .chain(plugin)
        .chain(checklist)
        .chain(files)
        .chain(folders);
    labels
        .find(|(known, _)| known == field)
        .map(|(_, label)| label.to_owned())
        .or_else(|| {
            Some(format!(
                "Version {}",
                PluginNumber::of_field(field)?.as_str()
            ))
        })
        .or_else(|| ep_planner::field_label(field.as_str()))
        .or_else(|| {
            UnseenDeletion::is_acknowledgement(field)
                .then(|| "Löschung zur Kenntnis genommen".to_owned())
        })
        .unwrap_or_else(|| field.as_str().to_owned())
}

/// Der Wert eines Feldes von `object` zum Lesen.
pub fn value_text(current: &History, object: ObjectRef, field: &Field, value: &Value) -> String {
    let planned = ep_planner::value_text(current, object.project, field.as_str(), value);
    if let Some(text) = planned {
        return text;
    }
    let is_folder = *field == FileField::Folder.of_file()
        || Some(field) == FileField::Folder.of_folder().as_ref();
    match value {
        Value::Empty if is_folder => "Oberste Ebene".to_owned(),
        Value::Id(id) if is_folder => object_name(current, FileNode::object(object.project, *id)),
        Value::Empty if PluginNumber::of_field(field).is_some() => "Gelöscht".to_owned(),
        Value::Empty => "Leer".to_owned(),
        Value::Bool(true) => "Ja".to_owned(),
        Value::Bool(false) => "Nein".to_owned(),
        Value::Integer(number) => number.to_string(),
        Value::Text(text) => {
            let known = if *field == ChatMessage::field() {
                // Ungekürzt, sonst käme niemand mehr an eine abgelehnte Nachricht.
                Some(message_text(value).to_owned())
            } else if *field == FileField::Content.of_file() {
                FileContent::read(value)
                    .map(|content| format!("Fassung mit {}", format::file_size(content.size)))
            } else if *field == GdtfFile::field() {
                GdtfFile::read_value(value).map(|(content, details)| {
                    let size = format::file_size(content.size);
                    format!("{} mit {size}", details.revision)
                        .trim_start()
                        .to_owned()
                })
            } else if *field == ModelField::Model.to_field() {
                ProjectModel::read(value).map(|model| {
                    let size = format::file_size(model.content.size);
                    format!("{} ({size})", model.name.as_str())
                })
            } else if *field == ModelField::Start.to_field() {
                ModelStart::read(value).map(|at| place_text(at.x, at.z, at.y))
            } else if *field == ModelField::Placement.to_field() {
                ModelPlacement::read(value).map(|at| {
                    let turn = format::decimal(at.turn);
                    format!("{}, {turn}° gedreht", place_text(at.x, at.y, at.z))
                })
            } else if *field == PluginField::Images.to_field() {
                let images = text.lines().count();
                Some(format::count(images as i64, "Bild", "Bilder"))
            } else if PluginNumber::of_field(field).is_some() {
                PluginVersionDetails::read_value(value).map(|details| {
                    let files = format::count(details.files().len() as i64, "Datei", "Dateien");
                    format!("{files} mit {}", format::file_size(details.size()))
                })
            } else if *field == ProjectField::Period.to_field() {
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

/// Eine Stelle in Metern.
fn place_text(across: f64, depth: f64, height: f64) -> String {
    let [across, depth, height] = [across, depth, height].map(format::decimal);
    format!("quer {across} m, Tiefe {depth} m, Höhe {height} m")
}

/// Vor dem Text steht in einer eigenen Zeile, wohin die Nachricht geht.
fn message_text(value: &Value) -> &str {
    match value {
        Value::Text(content) => content.split_once('\n').map_or(content, |(_, text)| text),
        _ => "",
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

/// Alle, denen man etwas schicken oder freigeben kann, nach Namen geordnet. Wer
/// gesperrt oder gelöscht ist, fehlt.
pub fn present_people(account: &Account) -> Vec<(Id, String)> {
    let present = (account.names.iter()).filter(|(id, _)| !account.absent.contains_key(id));
    let mut people: Vec<_> = present.map(|(id, name)| (*id, name.clone())).collect();
    people.sort_by_cached_key(|(id, name)| (name.to_lowercase(), *id));
    people
}

#[cfg(test)]
mod tests {
    use ep_core::{
        Change, ChatTarget, FileName, GdtfDetails, PackingEntry, PluginFile, PluginVersionDraft,
    };
    use ep_planner::field::{CIRCUIT_CABLE_PREFIX, FEED_FUSE, FEED_MILLIAMPS, FEED_NAME};
    use ep_web_store::Absence;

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
        let [task, confirmed, feed] = [7, 8, 9].map(|id| ObjectRef {
            project: GALA,
            object: Id::from_u128(id),
        });
        let spot = FileContent {
            hash: [2; 32],
            size: 1_300_000,
        };
        let details = GdtfDetails::new("", "Beispiel", "Spot 1", "Neu", []).unwrap();
        let spot_file = GdtfFile::add(&History::default(), spot, &details).remove(0);
        let Action::Set { value, .. } = &spot_file else {
            panic!("{spot_file:?}")
        };
        let shown = value_text(
            &History::default(),
            GdtfFile::object(spot),
            &GdtfFile::field(),
            value,
        );
        assert_eq!(shown, "Neu mit 1,3 MB");
        let [title, passed] = [ChecklistField::TaskTitle, ChecklistField::Confirmed];
        let base = [
            (project, text(ProjectField::Name.to_field(), "Gala")),
            (lamp, text(StockField::Title.to_field(), "Lampe")),
            (unit, set(Field::new("unit.material"), Value::Id(LAMP))),
            (unit, text(UnitField::Note.to_field(), "Kratzer")),
            (project, Action::Delete),
            (page, text(WikiField::Title.to_field(), "Hazer")),
            (task, text(title.to_field(), "Rider lesen")),
            (confirmed, set(passed.to_field(), Value::Bool(true))),
            (
                feed,
                set(Field::new(FEED_MILLIAMPS), Value::Integer(63_000)),
            ),
            (feed, text(Field::new(FEED_NAME), "Bühne")),
            (feed, Action::Delete),
            (GdtfFile::object(spot), spot_file),
        ];
        let plan = PackingEntry::plan(&History::default(), GALA, LAMP, 2, Id::from_u128(4));
        let packed = plan[0].0;
        let other = ObjectRef {
            project: GALA,
            object: Id::from_u128(5),
        };
        let [folder, file] = [30, 31].map(|id| FileNode::object(GALA, Id::from_u128(id)));
        let named = |name| FileName::new(name).unwrap();
        let content = FileContent {
            hash: [1; 32],
            size: 1_300_000,
        };
        let files = [
            (folder, FileNode::create_folder(&named("Licht"), None)),
            (
                file,
                FileNode::create_file(&named("Plan.pdf"), None, content),
            ),
        ];
        let files = files
            .into_iter()
            .flat_map(|(object, actions)| actions.into_iter().map(move |action| (object, action)));
        let current = history(base.into_iter().chain(plan).chain(files));
        let of_file = FileField::Content.of_file();
        let shown = match &current.object_state(file).unwrap().fields[&of_file]
            .current
            .action
        {
            Action::Set { value, .. } => value_text(&current, file, &of_file, value),
            other => panic!("{other:?}"),
        };
        assert_eq!(shown, "Fassung mit 1,3 MB");
        let point = "Bestätigter Punkt";
        for (object, name, kind, title) in [
            (project, "Gala", "Projekt", "Gala"),
            (lamp, "Lampe", "Material", "Lampe"),
            (unit, "Kratzer", "Einzelnes Gerät", "Kratzer"),
            (packed, "Lampe", "Packliste von Gala", "Lampe"),
            (page, "Hazer", "Wiki-Seite", "Wiki-Seite Hazer"),
            (
                task,
                "Rider lesen",
                "Aufgabe in Gala",
                "Aufgabe Rider lesen",
            ),
            (confirmed, point, "Checkliste von Gala", point),
            (feed, "Bühne", "Zuleitung in Gala", "Zuleitung Bühne"),
            (folder, "Licht", "Ordner in Gala", "Ordner Licht"),
            (file, "Plan.pdf", "Datei in Gala", "Datei Plan.pdf"),
            (
                GdtfFile::object(spot),
                "Beispiel Spot 1",
                "GDTF-Datei",
                "GDTF-Datei Beispiel Spot 1",
            ),
            (other, "Ohne Namen", "Eintrag in Gala", "Ohne Namen"),
        ] {
            assert_eq!(object_name(&current, object), name);
            assert_eq!(object_kind(&current, object), kind);
            assert_eq!(object_title(&current, object), title);
        }
    }

    #[test]
    fn plugins_and_their_versions_are_readable() {
        let plugin = Plugin::object(Id::from_u128(40));
        let image = format!("{} 5 png", "01".repeat(32));
        let page = [
            (plugin, text(PluginField::Title.to_field(), "Farbkreis")),
            (plugin, text(PluginField::Desk.to_field(), "grandMA3")),
            (plugin, text(PluginField::Images.to_field(), &image)),
        ];
        let current = history(page);
        assert_eq!(object_name(&current, plugin), "Farbkreis");
        assert_eq!(object_kind(&current, plugin), "Plugin");
        assert_eq!(object_title(&current, plugin), "Plugin Farbkreis");
        let shown = |field: &Field, value| value_text(&current, plugin, field, &value);
        let images = PluginField::Images.to_field();
        assert_eq!(shown(&images, Value::Text(image)), "1 Bild");

        let version = PluginVersionDraft {
            number: "1.2-Beta".to_owned(),
            software: "2.1".to_owned(),
            notes: String::new(),
            files: vec![PluginFile {
                name: FileName::new("Farbkreis.lua").unwrap(),
                content: FileContent {
                    hash: [1; 32],
                    size: 1_300_000,
                },
            }],
        };
        let details = version.check().unwrap();
        let Ok(Action::Set { field, value }) = details.add(&current, plugin.object) else {
            panic!("keine Version");
        };
        assert_eq!(field_label(&field), "Version 1.2-beta");
        assert_eq!(shown(&field, value), "1 Datei mit 1,3 MB");
        assert_eq!(shown(&field, Value::Empty), "Gelöscht");
    }

    #[test]
    fn every_known_field_has_a_label() {
        let own = (ProjectField::ALL.map(ProjectField::to_field).into_iter())
            .chain(ModelField::ALL.map(ModelField::to_field))
            .chain(StockField::ALL.map(StockField::to_field))
            .chain(UnitField::ALL.map(UnitField::to_field))
            .chain(PackingField::ALL.map(PackingField::to_field))
            .chain(WikiField::ALL.map(WikiField::to_field))
            .chain(ChecklistField::ALL.map(ChecklistField::to_field))
            .chain(FileField::ALL.map(FileField::of_file))
            .chain(FileField::ALL.into_iter().filter_map(FileField::of_folder))
            .chain(PluginField::ALL.map(PluginField::to_field))
            .chain([Field::new(UNIT_MATERIAL)]);
        let planned = ep_planner::field::ALL.iter().copied().map(Field::new);
        let cable = Field::new(format!("{CIRCUIT_CABLE_PREFIX}L1/2"));
        let Action::Set { field: seen, .. } = UnseenDeletion::acknowledge(Id::from_u128(7)) else {
            panic!("kein Feld");
        };
        for field in own.chain(planned).chain([cable, seen]) {
            assert_ne!(field_label(&field), field.as_str());
        }
    }

    #[test]
    fn values_are_readable() {
        let none = History::default();
        let object = Project::object(GALA);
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
            assert_eq!(value_text(&none, object, field, &value), expected);
        }
        assert_eq!(value_text(&none, object, &note, &Value::Empty), "Leer");
        assert_eq!(value_text(&none, object, &note, &Value::Bool(true)), "Ja");
        let hash = "07".repeat(32);
        for (known, value, expected) in [
            (ModelField::Model, "Halle.glb", "Halle.glb (1,5 KB)"),
            (
                ModelField::Start,
                "1.26 0 -3 0 0 walk",
                "quer 1,3 m, Tiefe -3 m, Höhe 0 m",
            ),
            (
                ModelField::Placement,
                "1 2.5 0 90",
                "quer 1 m, Tiefe 2,5 m, Höhe 0 m, 90° gedreht",
            ),
        ] {
            let value = Value::Text(format!("{hash} 1500 {value}"));
            assert_eq!(
                value_text(&none, object, &known.to_field(), &value),
                expected
            );
        }
        let fuse = Field::new(FEED_FUSE);
        let amps = Value::Integer(32_000);
        assert_eq!(value_text(&none, object, &fuse, &amps), "32 A");
        let folder = FileNode::object(GALA, Id::from_u128(20));
        let create = FileNode::create_folder(&FileName::new("Licht").unwrap(), None);
        let files = history(create.into_iter().map(|action| (folder, action)));
        for field in [
            FileField::Folder.of_file(),
            FileField::Folder.of_folder().unwrap(),
        ] {
            let shown = |value| value_text(&files, folder, &field, &value);
            assert_eq!(shown(Value::Empty), "Oberste Ebene");
            assert_eq!(shown(Value::Id(folder.object)), "Licht");
        }
        assert_eq!(field_label(&period), "Dauer");
        assert_eq!(field_label(&WikiField::Text.to_field()), "Text");
        assert_eq!(field_label(&Field::new("neu.feld")), "neu.feld");
    }

    #[test]
    fn messages_are_short_as_a_name_and_complete_as_a_value() {
        let text = "Aufbau um 8 Uhr\n".repeat(20);
        let text = text.trim();
        let object = ChatMessage::object(Id::from_u128(3));
        let action = ChatMessage::create(ChatTarget::Project(GALA), text, &[]).unwrap();
        let Action::Set { field, value } = action.clone() else {
            panic!("keine neue Nachricht");
        };
        let current = history([(object, action)]);
        assert_eq!(value_text(&current, object, &field, &value), text);
        assert_eq!(object_name(&current, object), excerpt(text));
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

    #[test]
    fn blocked_and_deleted_people_are_not_offered() {
        let [zoe, alex, kim, jo] = [1, 2, 3, 4].map(Id::from_u128);
        let account = Account {
            names: [(zoe, "Zoe"), (alex, "alex"), (kim, "Kim"), (jo, "Jo")]
                .map(|(id, name)| (id, name.to_owned()))
                .into(),
            absent: [(kim, Absence::Blocked), (jo, Absence::Deleted)].into(),
            ..Account::default()
        };
        let offered = present_people(&account);
        assert_eq!(
            offered,
            [(alex, "alex".to_owned()), (zoe, "Zoe".to_owned())]
        );
    }
}
