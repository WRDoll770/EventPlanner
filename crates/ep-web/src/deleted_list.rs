use ep_core::{
    ChangeContent, DeletedContent, DeletedObject, GdtfFile, History, Id, Inventory, NodeKind,
    ObjectRef, PackingEntry, Permission, Plugin, Project,
};
use ep_planner::{DeletedPart, Part};
use ep_web_store::Account;
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    browser::{here, local_time},
    format,
    project_list::{display_name, location_text},
    rights::may,
    state::{AppState, app_state},
    stock_list::place_text,
    unit_list::unit_name,
};

pub const FOLDER_IS_DELETED: &str = "Der Ordner darüber ist auch gelöscht. Bis er zurück ist, liegt das hier auf der obersten Ebene.";

/// Etwas Gelöschtes, von dem bekannt ist, was es war.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletedRow {
    object: DeletedObject,
    /// Nur bei Teilen des Strom- und DMX-Plans.
    part: Option<DeletedPart>,
}

impl DeletedRow {
    /// Das zuletzt Gelöschte zuerst.
    pub fn all(history: &History) -> Vec<Self> {
        DeletedObject::all(history)
            .into_iter()
            .filter_map(|object| {
                let part = match object.content {
                    DeletedContent::Other => Some(DeletedPart::find(history, object.object())?),
                    _ => None,
                };
                Some(Self { object, part })
            })
            .collect()
    }
}

/// Stellt wieder her und sagt, ob es geklappt hat.
pub async fn restore_object(state: AppState, object: ObjectRef, name: &str) -> bool {
    let result = state
        .write(|history| Ok::<_, ()>(ep_planner::restore(history, object)))
        .await;
    match result {
        Ok(_) => {
            state.alert.set(None);
            state.notify(format!("„{name}“ ist wiederhergestellt."));
            true
        }
        Err(error) => {
            let text = format!("Nicht wiederhergestellt. {error}");
            state.alert.set(Some(text));
            false
        }
    }
}

/// Alles Gelöschte. Von hier lässt es sich wiederherstellen.
#[component]
pub fn DeletedList() -> impl IntoView {
    let state = app_state();
    document().set_title("Gelöschtes, Event Planner");
    let title = NodeRef::<html::H1>::new();
    let restoring = RwSignal::new(false);

    let restore = Callback::new(move |(object, name): (ObjectRef, String)| {
        if restoring.get_untracked() {
            return;
        }
        restoring.set(true);
        spawn_local(async move {
            let is_restored = restore_object(state, object, &name).await;
            restoring.set(false);
            // Die Zeile mit dem Knopf ist weg. Ohne das stünde der
            // Tastaturfokus wieder ganz am Anfang der Seite.
            if is_restored && let Some(title) = title.get_untracked() {
                let _ = title.focus();
            }
        });
    });

    view! {
        <div class="head">
            <h1 node_ref=title tabindex="-1">"Gelöschtes"</h1>
        </div>
        {move || {
            let deleted = state.deleted.get();
            if deleted.is_empty() {
                return view! {
                    <div class="empty">
                        <h2>"Hier ist nichts"</h2>
                        <p>"Was du löschst, steht danach hier und lässt sich wiederherstellen."</p>
                    </div>
                }
                    .into_any();
            }
            let inventory = state.inventory.read();
            let projects = state.projects.read();
            let device = state.device.get();
            let account = state.account.read();
            let rows = deleted
                .into_iter()
                .map(|deleted| {
                    let texts = Texts::new(&deleted, &inventory, &projects);
                    let when = when_and_who(&deleted.object.deletion, device, &account);
                    row(deleted.object, texts, when, restoring, restore)
                })
                .collect_view();
            view! { <ul class="rows">{rows}</ul> }.into_any()
        }}
    }
}

fn row(
    deleted: DeletedObject,
    texts: Texts,
    when: String,
    restoring: RwSignal<bool>,
    restore: Callback<(ObjectRef, String)>,
) -> impl IntoView {
    let Texts {
        name,
        details,
        hint,
    } = texts;
    let object = deleted.object();
    let changed = deleted.changed_since.then(|| {
        view! {
            <span class="problem">
                "Jemand hat es noch geändert, ohne vom Löschen zu wissen. Diese Änderung bleibt beim Wiederherstellen erhalten."
            </span>
        }
    });
    let label = format!("Wiederherstellen: {name}");
    // In den Ablagen steht hier auch, was andere gelöscht haben.
    let right = if GdtfFile::is_in_library(object) {
        Some(Permission::WriteGdtf)
    } else if object == Plugin::object(object.object) {
        Some(Permission::WritePlugins)
    } else {
        None
    };
    let may_write = right.map(may);
    let may_restore = Memo::new(move |_| may_write.is_none_or(|may_write| may_write.get()));
    view! {
        <li class="row deleted">
            <span class="row-text">
                <b>{name.clone()}</b>
                <span>{details}</span>
                <span>{when}</span>
                {changed}
                {hint.map(|text| view! { <span class="problem">{text}</span> })}
            </span>
            <Show when=move || may_restore.get()>
                <button
                    class="button"
                    aria-label=label.clone()
                    disabled=restoring
                    on:click={
                        let name = name.clone();
                        move |_| restore.run((object, name.clone()))
                    }
                >
                    "Wiederherstellen"
                </button>
            </Show>
        </li>
    }
}

pub fn when_and_who(deletion: &ChangeContent, device: Option<Id>, account: &Account) -> String {
    let when =
        local_time(deletion.timestamp.time()).map_or(String::new(), |time| format!(" am {time}"));
    format!(
        "Gelöscht{when} {}",
        by_whom(deletion, device, account, here())
    )
}

/// Ohne Server gibt es keine Namen. Dann steht hier nur, ob es dieses Gerät war.
fn by_whom(deletion: &ChangeContent, device: Option<Id>, account: &Account, here: &str) -> String {
    match account.names.get(&deletion.author) {
        Some(_) if account.id == Some(deletion.author) => "von dir".to_owned(),
        Some(name) => format!("von {name}"),
        None if Some(deletion.device()) == device => here.to_owned(),
        None => "auf einem anderen Gerät".to_owned(),
    }
}

/// Was in einer Zeile über das Objekt selbst steht.
#[derive(Debug, PartialEq, Eq)]
struct Texts {
    name: String,
    details: String,
    /// Was nach dem Wiederherstellen zu beachten ist.
    hint: Option<String>,
}

impl Texts {
    fn new(deleted: &DeletedRow, inventory: &Inventory, projects: &[Project]) -> Self {
        let title = |material| {
            inventory
                .item(material)
                .map_or("Gelöschtes Material".to_owned(), |item| item.title.clone())
        };
        let project_name = |id| {
            projects
                .iter()
                .find(|project| project.id == id)
                .map_or(String::new(), display_name)
        };
        let (name, details, hint) = match &deleted.object.content {
            DeletedContent::Project(project) => {
                let period = project
                    .period
                    .map_or("Dauer fehlt".to_owned(), format::period);
                let location = location_text(project);
                let details = format!("Projekt, {location}, {period}");
                (display_name(project), details, None)
            }
            DeletedContent::Stock(item) => {
                let pieces = format!("{} Stück", item.quantity);
                let details = format!("Material, {pieces}, {}", place_text(item));
                (item.title.clone(), details, None)
            }
            DeletedContent::Unit(unit) => {
                let details = format!("Einzelnes Gerät von {}", title(unit.material));
                (unit_name(unit), details, None)
            }
            DeletedContent::WikiPage(page) => (page.title.clone(), "Wiki-Seite".to_owned(), None),
            DeletedContent::Gdtf(file) => {
                let size = format::file_size(file.content.size);
                let details = match file.details.revision.as_str() {
                    "" => format!("GDTF-Datei, {size}"),
                    revision => format!("GDTF-Datei „{revision}“, {size}"),
                };
                (file.details.title(), details, None)
            }
            DeletedContent::Plugin(plugin) => (
                plugin.title.clone(),
                format!("Plugin für {}", plugin.desk),
                None,
            ),
            DeletedContent::Packing(entry) => {
                let project = project_name(entry.object.project);
                let pieces = format!("{} Stück", entry.quantity);
                let details = format!("Packliste von {project}, {pieces}");
                (
                    title(entry.material),
                    details,
                    planned_again(entry, inventory),
                )
            }
            DeletedContent::Task { project, task } => {
                let done = if task.done { ", erledigt" } else { "" };
                let details = format!("Aufgabe in {}{done}", project_name(*project));
                (task.title.clone(), details, None)
            }
            DeletedContent::File {
                node,
                inside,
                in_deleted_folder,
            } => {
                let project = project_name(node.object.project);
                let details = match (node.kind, inside) {
                    (NodeKind::File(Some(content)), _) => {
                        format!("Datei in {project}, {}", format::file_size(content.size))
                    }
                    (NodeKind::File(None), _) => format!("Datei in {project}"),
                    (NodeKind::Folder, 0) => format!("Ordner in {project}"),
                    (NodeKind::Folder, inside) => format!(
                        "Ordner in {project}, kommt mit {} darin zurück",
                        format::count(*inside as i64, "Eintrag", "Einträgen")
                    ),
                };
                let hint = in_deleted_folder.then(|| FOLDER_IS_DELETED.to_owned());
                (node.name.clone(), details, hint)
            }
            DeletedContent::Other => {
                let project = project_name(deleted.object.object().project);
                let (label, name) = deleted.part.as_ref().map_or(("Eintrag", None), |part| {
                    (part.part.label(), part.name.clone())
                });
                let is_type =
                    deleted.part.as_ref().map(|part| part.part) == Some(Part::FixtureType);
                let fixtures = if is_type {
                    ", kommt mit seinen Geräten zurück"
                } else {
                    ""
                };
                let details = format!("{label} in {project}{fixtures}");
                (name.unwrap_or_default(), details, None)
            }
        };
        let name = if name.is_empty() {
            "Ohne Namen".to_owned()
        } else {
            name
        };
        Self {
            name,
            details,
            hint,
        }
    }
}

/// Nach dem Wiederherstellen stünde das Material zweimal auf der Liste.
fn planned_again(entry: &PackingEntry, inventory: &Inventory) -> Option<String> {
    let quantity: u64 = inventory
        .of_project(entry.object.project)
        .filter(|other| other.material == entry.material)
        .map(|other| u64::from(other.quantity))
        .sum();
    (quantity > 0).then(|| {
        format!("Inzwischen stehen dort schon wieder {quantity} Stück. Diese hier kämen dazu.")
    })
}

#[cfg(test)]
mod tests {
    use ep_core::{
        Action, FileContent, FileNode, GdtfDetails, StockItem, StockUnit, Task, WallTime, WikiPage,
    };

    use super::*;

    const GALA: Id = Id::from_u128(1);
    const LAMP: Id = Id::from_u128(2);

    fn project() -> Project {
        Project {
            id: GALA,
            name: "Gala".to_owned(),
            location: String::new(),
            period: None,
            note: String::new(),
        }
    }

    fn lamp() -> StockItem {
        StockItem {
            id: LAMP,
            title: "Lampe".to_owned(),
            quantity: 10,
            place: "Regal 1".to_owned(),
            description: String::new(),
            specifics: String::new(),
        }
    }

    fn entry(id: u128, quantity: u32) -> PackingEntry {
        PackingEntry {
            object: ObjectRef {
                project: GALA,
                object: Id::from_u128(id),
            },
            material: LAMP,
            quantity,
            packed: false,
            returned: false,
        }
    }

    fn unit(serial_number: &str) -> StockUnit {
        StockUnit {
            id: Id::from_u128(3),
            material: LAMP,
            serial_number: serial_number.to_owned(),
            inspection_date: None,
            defective: false,
            note: String::new(),
        }
    }

    fn deletion(author: Id, device: Id) -> ChangeContent {
        let id = Id::from_u128(11);
        let now = WallTime::from_unix_millis(0);
        let object = Project::object(GALA);
        History::default()
            .next_change(id, now, device, author, object, Action::Delete)
            .unwrap()
    }

    fn row(content: DeletedContent) -> DeletedRow {
        DeletedRow {
            object: DeletedObject {
                content,
                deletion: deletion(GALA, GALA),
                changed_since: false,
            },
            part: None,
        }
    }

    #[test]
    fn deletion_names_the_person_or_else_the_device() {
        let (me, alex) = (Id::from_u128(7), Id::from_u128(8));
        let (here, elsewhere) = (Id::from_u128(9), Id::from_u128(10));
        let mut account = Account {
            id: Some(me),
            ..Account::default()
        };
        let text = |account: &Account, author, device| {
            by_whom(&deletion(author, device), Some(here), account, "hier")
        };
        // Ohne Server kennt der Browser nicht einmal den eigenen Namen.
        assert_eq!(text(&account, me, here), "hier");
        assert_eq!(text(&account, alex, elsewhere), "auf einem anderen Gerät");

        account.names = [(me, "Kim".to_owned()), (alex, "Alex".to_owned())].into();
        assert_eq!(text(&account, me, here), "von dir");
        assert_eq!(text(&account, me, elsewhere), "von dir");
        assert_eq!(text(&account, alex, elsewhere), "von Alex");
        // Zwei Personen an einem Browser: Der Name zählt, nicht das Gerät.
        assert_eq!(text(&account, alex, here), "von Alex");
        let stranger = Id::from_u128(12);
        assert_eq!(
            text(&account, stranger, elsewhere),
            "auf einem anderen Gerät"
        );
    }

    #[test]
    fn every_kind_says_what_it_was() {
        let mut inventory = Inventory::default();
        inventory.items.push(lamp());
        for (content, name, details) in [
            (
                DeletedContent::Project(project()),
                "Gala",
                "Projekt, Location noch offen, Dauer fehlt",
            ),
            (
                DeletedContent::Stock(lamp()),
                "Lampe",
                "Material, 10 Stück, Regal 1",
            ),
            (
                DeletedContent::Unit(unit("BEISPIEL-1")),
                "BEISPIEL-1",
                "Einzelnes Gerät von Lampe",
            ),
            (
                DeletedContent::Unit(unit("")),
                "Ohne Namen",
                "Einzelnes Gerät von Lampe",
            ),
            (
                DeletedContent::Packing(entry(4, 6)),
                "Lampe",
                "Packliste von Gala, 6 Stück",
            ),
            (
                DeletedContent::Task {
                    project: GALA,
                    task: Task {
                        id: Id::from_u128(5),
                        title: "Hotel".to_owned(),
                        done: true,
                    },
                },
                "Hotel",
                "Aufgabe in Gala, erledigt",
            ),
            (
                DeletedContent::WikiPage(WikiPage {
                    id: Id::from_u128(5),
                    title: "Hazer".to_owned(),
                    text: String::new(),
                }),
                "Hazer",
                "Wiki-Seite",
            ),
        ] {
            let texts = Texts::new(&row(content), &inventory, &[project()]);
            assert_eq!(
                (texts.name.as_str(), texts.details.as_str()),
                (name, details)
            );
            assert_eq!(texts.hint, None);
        }
    }

    #[test]
    fn gdtf_files_name_their_version() {
        let content = FileContent {
            hash: [1; 32],
            size: 1_300_000,
        };
        for (revision, details) in [
            ("Neue Räder", "GDTF-Datei „Neue Räder“, 1,3 MB"),
            ("", "GDTF-Datei, 1,3 MB"),
        ] {
            let known = GdtfDetails::new("", "Beispiel", "Spot 1", revision, []).unwrap();
            let file = GdtfFile {
                id: GdtfFile::object(content).object,
                content,
                details: known,
                author: GALA,
                added: deletion(GALA, GALA).timestamp,
            };
            let row = row(DeletedContent::Gdtf(file));
            let texts = Texts::new(&row, &Inventory::default(), &[]);
            assert_eq!(
                (texts.name.as_str(), texts.details.as_str()),
                ("Beispiel Spot 1", details)
            );
        }
    }

    #[test]
    fn plugins_name_their_desk() {
        let plugin = Plugin {
            id: LAMP,
            title: "Farbkreis".to_owned(),
            description: String::new(),
            desk: "grandMA3".to_owned(),
            author: String::new(),
            images: Vec::new(),
        };
        let row = row(DeletedContent::Plugin(plugin));
        let texts = Texts::new(&row, &Inventory::default(), &[]);
        assert_eq!(texts.name, "Farbkreis");
        assert_eq!(texts.details, "Plugin für grandMA3");
    }

    #[test]
    fn files_say_what_comes_back_and_where() {
        let content = FileContent {
            hash: [1; 32],
            size: 1_300_000,
        };
        for (kind, inside, details) in [
            (NodeKind::File(Some(content)), 0, "Datei in Gala, 1,3 MB"),
            (NodeKind::File(None), 0, "Datei in Gala"),
            (NodeKind::Folder, 0, "Ordner in Gala"),
            (
                NodeKind::Folder,
                1,
                "Ordner in Gala, kommt mit 1 Eintrag darin zurück",
            ),
            (
                NodeKind::Folder,
                3,
                "Ordner in Gala, kommt mit 3 Einträgen darin zurück",
            ),
        ] {
            for in_deleted_folder in [false, true] {
                let content = DeletedContent::File {
                    node: FileNode {
                        object: FileNode::object(GALA, Id::from_u128(4)),
                        name: "Licht".to_owned(),
                        folder: None,
                        kind,
                    },
                    inside,
                    in_deleted_folder,
                };
                let texts = Texts::new(&row(content), &Inventory::default(), &[project()]);
                assert_eq!(
                    (texts.name.as_str(), texts.details.as_str()),
                    ("Licht", details)
                );
                assert_eq!(texts.hint.is_some(), in_deleted_folder);
            }
        }
    }

    #[test]
    fn parts_of_the_plan_say_what_they_were() {
        for (part, name, expected) in [
            (Part::Feed, Some("Bühne"), ("Bühne", "Zuleitung in Gala")),
            (Part::Fixture, None, ("Ohne Namen", "Gerät in Gala")),
            (
                Part::FixtureType,
                Some("Spot"),
                ("Spot", "Gerätetyp in Gala, kommt mit seinen Geräten zurück"),
            ),
        ] {
            let mut row = row(DeletedContent::Other);
            let name = name.map(str::to_owned);
            row.part = Some(DeletedPart { part, name });
            let texts = Texts::new(&row, &Inventory::default(), &[project()]);
            assert_eq!((texts.name.as_str(), texts.details.as_str()), expected);
        }
    }

    #[test]
    fn entry_warns_if_the_material_was_planned_again() {
        let mut inventory = Inventory::default();
        inventory.entries.push(entry(5, 2));
        let content = DeletedContent::Packing(entry(4, 6));
        let texts = Texts::new(&row(content), &inventory, &[project()]);
        assert_eq!(texts.name, "Gelöschtes Material");
        let hint = "Inzwischen stehen dort schon wieder 2 Stück. Diese hier kämen dazu.";
        assert_eq!(texts.hint.as_deref(), Some(hint));
    }
}
