use ep_core::{Area, Id, Permission, StockField, StockItem};
use leptos::prelude::*;

use crate::{
    field_history::{FieldTools, has_history},
    format,
    rights::{RightsHint, may},
    route::Route,
    state::{Deletion, Dialog, app_state},
    stock_list::{overbooked_text, place_text, project_names, usages},
    unit_list::{UnitList, defective_text},
};

#[component]
pub fn StockPage(id: Id) -> impl IntoView {
    let state = app_state();
    let item = Memo::new(move |_| state.inventory.read().item(id).cloned());
    view! {
        <a class="back" href=Route::Stock.to_string()>"Alles Material"</a>
        {move || match item.get() {
            Some(item) => view! { <Details item /> }.into_any(),
            None => {
                document().set_title("Material nicht gefunden, Event Planner");
                view! {
                    <h1>"Dieses Material gibt es hier nicht"</h1>
                    <p>"Es wurde gelöscht oder in einem anderen Browser angelegt."</p>
                    <RightsHint area=Area::Material />
                }
                    .into_any()
            }
        }}
    }
}

#[component]
fn Details(item: StockItem) -> impl IntoView {
    let state = app_state();
    let id = item.id;
    document().set_title(&format!("{}, Event Planner", item.title));
    let (for_edit, for_delete) = (item.clone(), item.clone());
    let may_write = may(Permission::EditMaterial);
    let object = StockItem::object(id);
    let tools = move |field: StockField| {
        view! { <dd class="field-tools"><FieldTools object field=field.to_field() /></dd> }
    };
    // Auch geleerte Angaben bleiben stehen, sonst käme niemand an ihren Verlauf.
    let text_fact = |label: &'static str, text: &str, field: StockField| {
        let is_empty = text.is_empty();
        (!is_empty || has_history(state, object, &field.to_field())).then(|| {
            let text = if is_empty { "Leer" } else { text }.to_owned();
            view! { <div><dt>{label}</dt><dd class="note-text">{text}</dd>{tools(field)}</div> }
        })
    };
    view! {
        <div class="head">
            <h1>{item.title.clone()}</h1>
            <Show when=move || may_write.get()>
                <button class="button" on:click={
                    let item = for_edit.clone();
                    move |_| state.dialog.set(Some(Dialog::EditStock(item.clone())))
                }>"Bearbeiten"</button>
                <button class="button danger" on:click={
                    let deletion = Deletion::Stock(for_delete.clone());
                    move |_| state.dialog.set(Some(Dialog::Delete(deletion.clone())))
                }>"Löschen"</button>
            </Show>
        </div>
        <RightsHint area=Area::Material />
        {move || {
            overbooked_text(&state.inventory.read(), &state.projects.read(), id)
                .map(|text| view! { <p class="warning">{text}</p> })
        }}
        {move || {
            let inventory = state.inventory.read();
            let unknown = inventory.without_period(id);
            (!unknown.is_empty())
                .then(|| {
                    let names = project_names(&state.projects.read(), &inventory, &unknown);
                    view! {
                        <p class="warning">
                            {format!("Nicht mitgerechnet, weil die Dauer fehlt: {names}")}
                        </p>
                    }
                })
        }}
        <dl class="facts">
            {has_history(state, object, &StockField::Title.to_field())
                .then(|| {
                    view! {
                        <div>
                            <dt>"Titel"</dt>
                            <dd>{item.title.clone()}</dd>
                            {tools(StockField::Title)}
                        </div>
                    }
                })}
            <div><dt>"Stückzahl"</dt><dd>
                {item.quantity}
                {move || {
                    defective_text(&state.inventory.read(), id)
                        .map(|text| view! { <span class="soft">{text}</span> })
                }}
            </dd>{tools(StockField::Quantity)}</div>
            <div><dt>"Standort"</dt><dd>{place_text(&item)}</dd>{tools(StockField::Place)}</div>
            {text_fact("Beschreibung", &item.description, StockField::Description)}
            {text_fact("Besonderheiten", &item.specifics, StockField::Specifics)}
        </dl>
        <section>
            <h2>"Eingeplant für"</h2>
            {move || {
                let usages = usages(&state.inventory.read(), &state.projects.read(), id);
                if usages.is_empty() {
                    return view! { <p class="soft">"Noch für kein Projekt."</p> }.into_any();
                }
                let rows = usages
                    .into_iter()
                    .map(|usage| {
                        let period = usage.period.map_or("Dauer fehlt".to_owned(), format::period);
                        let link = usage.project.map(|id| Route::PackingList(id).to_string());
                        let content = view! {
                            <span class="amount">{usage.quantity}</span>
                            <span class="row-text"><b>{usage.name}</b><span>{period}</span></span>
                        };
                        view! {
                            <li>
                                {match link {
                                    Some(link) => {
                                        view! { <a class="row" href=link>{content}</a> }.into_any()
                                    }
                                    None => view! { <div class="row">{content}</div> }.into_any(),
                                }}
                            </li>
                        }
                    })
                    .collect_view();
                view! { <ul class="rows">{rows}</ul> }.into_any()
            }}
        </section>
        <UnitList material=id />
    }
}
