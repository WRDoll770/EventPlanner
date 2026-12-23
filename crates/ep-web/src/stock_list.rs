use std::collections::BTreeSet;

use ep_core::{Area, Id, Inventory, Permission, Project, StockItem};
use leptos::prelude::*;

use crate::{
    field_history::OpenHint,
    format,
    project_list::display_name,
    rights::{RightsHint, may},
    route::Route,
    state::{Dialog, app_state},
};

#[component]
pub fn StockList() -> impl IntoView {
    let state = app_state();
    document().set_title("Material, Event Planner");
    let query = RwSignal::new(String::new());
    let place = RwSignal::new(String::new());
    let (may_read, may_write) = (may(Permission::ReadMaterial), may(Permission::EditMaterial));
    let is_empty = Memo::new(move |_| state.inventory.read().items.is_empty());
    let places = Memo::new(move |_| places(&state.inventory.read().items));
    // Wird der gewählte Standort umbenannt, gilt der Filter nicht weiter.
    let chosen = Memo::new(move |_| {
        let place = place.get();
        places.read().contains(&place).then_some(place)
    });

    view! {
        <div class="head">
            <h1>"Material"</h1>
            <Show when=move || may_write.get()>
                <button class="button primary" on:click=move |_| {
                    state.dialog.set(Some(Dialog::CreateStock));
                }>"Neues Material"</button>
            </Show>
        </div>
        <RightsHint area=Area::Material />
        <Show
            when=move || !is_empty.get()
            fallback=move || {
                may_read
                    .get()
                    .then(|| {
                        view! {
                            <div class="empty">
                                <h2>"Noch kein Material"</h2>
                                <Show when=move || may_write.get()>
                                    <p>"Leg an, was im Lager liegt. Titel und Stückzahl genügen."</p>
                                </Show>
                            </div>
                        }
                    })
            }
        >
            <div class="filters">
                <input
                    type="search"
                    placeholder="Titel, Standort oder Beschreibung suchen"
                    aria-label="Material suchen"
                    bind:value=query
                />
                <select
                    aria-label="Nach Standort filtern"
                    on:change=move |event| place.set(event_target_value(&event))
                >
                    <option value="">"Alle Standorte"</option>
                    {move || {
                        let chosen = chosen.get();
                        places
                            .get()
                            .into_iter()
                            .map(|place| {
                                let selected = chosen.as_ref() == Some(&place);
                                view! {
                                    <option value=place.clone() selected=selected>{place.clone()}</option>
                                }
                            })
                            .collect_view()
                    }}
                </select>
            </div>
            {move || {
                let inventory = state.inventory.read();
                let projects = state.projects.read();
                let chosen = chosen.get();
                let rows: Vec<_> = inventory
                    .items
                    .iter()
                    .filter(|item| matches(item, &query.read()))
                    .filter(|item| chosen.as_ref().is_none_or(|place| item.place == *place))
                    .map(|item| row(item, &inventory, &projects))
                    .collect();
                if rows.is_empty() {
                    view! { <p class="empty">"Kein Material passt dazu."</p> }.into_any()
                } else {
                    view! { <ul class="rows">{rows}</ul> }.into_any()
                }
            }}
        </Show>
    }
}

fn row(item: &StockItem, inventory: &Inventory, projects: &[Project]) -> impl IntoView + use<> {
    let planned: Vec<String> = usages(inventory, projects, item.id)
        .into_iter()
        .map(|usage| usage.text())
        .collect();
    let warning = overbooked_text(inventory, projects, item.id);
    view! {
        <li>
            <a class="row" href=Route::StockItem(item.id).to_string()>
                <span class="amount">{item.quantity}</span>
                <span class="row-text">
                    <b>{item.title.clone()}</b>
                    <span>{place_text(item)}</span>
                    {(!planned.is_empty())
                        .then(|| view! { <span>"Eingeplant: " {planned.join(", ")}</span> })}
                    {warning.map(|text| view! { <span class="problem">{text}</span> })}
                    <OpenHint object=StockItem::object(item.id) />
                </span>
            </a>
        </li>
    }
}

pub fn place_text(item: &StockItem) -> String {
    if item.place.is_empty() {
        "Ohne Standort".to_owned()
    } else {
        item.place.clone()
    }
}

/// Ein Projekt, das ein Material braucht.
pub struct Usage {
    pub project: Project,
    pub quantity: u64,
}

impl Usage {
    fn text(&self) -> String {
        let name = display_name(&self.project);
        match self.project.period {
            Some(period) => format!("{} × {name} ({})", self.quantity, format::period(period)),
            None => format!("{} × {name} (Dauer fehlt)", self.quantity),
        }
    }
}

/// Alle Projekte mit diesem Material, das früheste zuerst.
pub fn usages(inventory: &Inventory, projects: &[Project], material: Id) -> Vec<Usage> {
    projects
        .iter()
        .filter_map(|project| {
            let mut entries = inventory
                .of_material(material)
                .filter(|entry| entry.object.project == project.id)
                .peekable();
            entries.peek()?;
            Some(Usage {
                project: project.clone(),
                quantity: entries.map(|entry| u64::from(entry.quantity)).sum(),
            })
        })
        .collect()
}

/// Nennt die größte Überbuchung mit allen beteiligten Projekten.
pub fn overbooked_text(
    inventory: &Inventory,
    projects: &[Project],
    material: Id,
) -> Option<String> {
    let overbookings = inventory.overbookings(material);
    let missing = overbookings.iter().map(|one| one.missing()).max()?;
    let involved = overbookings
        .iter()
        .flat_map(|one| one.demand.keys().copied())
        .collect();
    let names = project_names(projects, &involved);
    Some(format!("Überbucht: {missing} zu wenig für {names}"))
}

pub fn project_names(projects: &[Project], ids: &BTreeSet<Id>) -> String {
    let names: Vec<String> = projects
        .iter()
        .filter(|project| ids.contains(&project.id))
        .map(display_name)
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} und {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

pub fn matches(item: &StockItem, query: &str) -> bool {
    let text = [&item.title, &item.place, &item.description, &item.specifics]
        .map(|text| text.to_lowercase())
        .join(" ");
    query
        .split_whitespace()
        .all(|word| text.contains(&word.to_lowercase()))
}

/// Alle Standorte, jeder einmal, nach dem Alphabet.
pub fn places(items: &[StockItem]) -> BTreeSet<String> {
    items
        .iter()
        .map(|item| item.place.clone())
        .filter(|place| !place.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_covers_all_texts() {
        let item = StockItem {
            id: Id::from_u128(1),
            title: "Hazer".to_owned(),
            quantity: 2,
            place: "Regal 4".to_owned(),
            description: String::new(),
            specifics: "Fluid getrennt".to_owned(),
        };
        assert!(matches(&item, ""));
        assert!(matches(&item, "FLUID haz regal"));
        assert!(!matches(&item, "hazer lampe"));
    }

    #[test]
    fn names_read_like_a_sentence() {
        let project = |id, name: &str| Project {
            id: Id::from_u128(id),
            name: name.to_owned(),
            location: String::new(),
            period: None,
            note: String::new(),
        };
        let projects = [project(1, "A"), project(2, "B"), project(3, "C")];
        let names = |ids: &[u128]| {
            project_names(&projects, &ids.iter().copied().map(Id::from_u128).collect())
        };
        assert_eq!(names(&[]), "");
        assert_eq!(names(&[2]), "B");
        assert_eq!(names(&[3, 1, 2]), "A, B und C");
    }
}
