use ep_core::{DeletedContent, DeletedObject, Id, Inventory, PackingEntry, Project};
use ep_web_store::is_desktop_app;
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    browser::local_time,
    format,
    project_list::{display_name, location_text},
    state::{app_state, on},
    stock_list::place_text,
    unit_list::unit_name,
};

/// Alles Gelöschte. Von hier lässt es sich wiederherstellen.
#[component]
pub fn DeletedList() -> impl IntoView {
    let state = app_state();
    document().set_title("Gelöschtes, Event Planner");
    let title = NodeRef::<html::H1>::new();
    let restoring = RwSignal::new(false);

    let restore = Callback::new(move |(deleted, name): (DeletedObject, String)| {
        if restoring.get_untracked() {
            return;
        }
        restoring.set(true);
        spawn_local(async move {
            let object = deleted.object();
            let result = state
                .write(|history| Ok::<_, ()>(on(object, history.restore(object))))
                .await;
            restoring.set(false);
            match result {
                Ok(_) => {
                    state.alert.set(None);
                    state.notify(format!("„{name}“ ist wiederhergestellt."));
                    // Die Zeile mit dem Knopf ist weg. Ohne das stünde der
                    // Tastaturfokus wieder ganz am Anfang der Seite.
                    if let Some(title) = title.get_untracked() {
                        let _ = title.focus();
                    }
                }
                Err(error) => state
                    .alert
                    .set(Some(format!("Nicht wiederhergestellt. {error}"))),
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
            let rows = deleted
                .into_iter()
                .map(|deleted| {
                    let texts = Texts::new(&deleted.content, &inventory, &projects);
                    let when = when_and_where(&deleted, device);
                    row(deleted, texts, when, restoring, restore)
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
    restore: Callback<(DeletedObject, String)>,
) -> impl IntoView {
    let Texts {
        name,
        details,
        hint,
    } = texts;
    let changed = deleted.changed_since.then(|| {
        view! {
            <span class="problem">
                "Jemand hat es noch geändert, ohne vom Löschen zu wissen. Diese Änderung bleibt beim Wiederherstellen erhalten."
            </span>
        }
    });
    let label = format!("Wiederherstellen: {name}");
    view! {
        <li class="row deleted">
            <span class="row-text">
                <b>{name.clone()}</b>
                <span>{details}</span>
                <span>{when}</span>
                {changed}
                {hint.map(|text| view! { <span class="problem">{text}</span> })}
            </span>
            <button
                class="button"
                aria-label=label
                disabled=restoring
                on:click=move |_| restore.run((deleted.clone(), name.clone()))
            >
                "Wiederherstellen"
            </button>
        </li>
    }
}

/// Namen gibt es erst mit der Anmeldung. Bis dahin steht hier nur, ob es dieses
/// Gerät war.
fn when_and_where(deleted: &DeletedObject, device: Option<Id>) -> String {
    let when = local_time(deleted.deletion.timestamp.time())
        .map_or(String::new(), |time| format!(" am {time}"));
    let place = match Some(deleted.deletion.device()) == device {
        true if is_desktop_app() => "auf diesem Rechner",
        true => "in diesem Browser",
        false => "auf einem anderen Gerät",
    };
    format!("Gelöscht{when} {place}")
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
    fn new(content: &DeletedContent, inventory: &Inventory, projects: &[Project]) -> Self {
        let title = |material| {
            inventory
                .item(material)
                .map_or("Gelöschtes Material".to_owned(), |item| item.title.clone())
        };
        let (name, details, hint) = match content {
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
            DeletedContent::Packing(entry) => {
                let project = projects
                    .iter()
                    .find(|project| project.id == entry.object.project)
                    .map_or(String::new(), display_name);
                let pieces = format!("{} Stück", entry.quantity);
                let details = format!("Packliste von {project}, {pieces}");
                (
                    title(entry.material),
                    details,
                    planned_again(entry, inventory),
                )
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
    use ep_core::{ObjectRef, StockItem, StockUnit, WikiPage};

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
                DeletedContent::WikiPage(WikiPage {
                    id: Id::from_u128(5),
                    title: "Hazer".to_owned(),
                    text: String::new(),
                }),
                "Hazer",
                "Wiki-Seite",
            ),
        ] {
            let texts = Texts::new(&content, &inventory, &[project()]);
            assert_eq!(
                (texts.name.as_str(), texts.details.as_str()),
                (name, details)
            );
            assert_eq!(texts.hint, None);
        }
    }

    #[test]
    fn entry_warns_if_the_material_was_planned_again() {
        let mut inventory = Inventory::default();
        inventory.entries.push(entry(5, 2));
        let content = DeletedContent::Packing(entry(4, 6));
        let texts = Texts::new(&content, &inventory, &[project()]);
        assert_eq!(texts.name, "Gelöschtes Material");
        let hint = "Inzwischen stehen dort schon wieder 2 Stück. Diese hier kämen dazu.";
        assert_eq!(texts.hint.as_deref(), Some(hint));
    }
}
