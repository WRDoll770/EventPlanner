use ep_core::{Id, StockItem};
use leptos::prelude::*;

use crate::{
    format,
    project_list::display_name,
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
    let text_fact = |label: &'static str, text: &str| {
        (!text.is_empty()).then(|| {
            view! { <div><dt>{label}</dt><dd class="note-text">{text.to_owned()}</dd></div> }
        })
    };
    view! {
        <div class="head">
            <h1>{item.title.clone()}</h1>
            <button class="button" on:click=move |_| {
                state.dialog.set(Some(Dialog::EditStock(for_edit.clone())));
            }>"Bearbeiten"</button>
            <button class="button danger" on:click=move |_| {
                state.dialog.set(Some(Dialog::Delete(Deletion::Stock(for_delete.clone()))));
            }>"Löschen"</button>
        </div>
        {move || {
            overbooked_text(&state.inventory.read(), &state.projects.read(), id)
                .map(|text| view! { <p class="warning">{text}</p> })
        }}
        {move || {
            let unknown = state.inventory.read().without_period(id);
            (!unknown.is_empty())
                .then(|| {
                    let names = project_names(&state.projects.read(), &unknown);
                    view! {
                        <p class="warning">
                            {format!("Nicht mitgerechnet, weil die Dauer fehlt: {names}")}
                        </p>
                    }
                })
        }}
        <dl class="facts">
            <div><dt>"Stückzahl"</dt><dd>
                {item.quantity}
                {move || {
                    defective_text(&state.inventory.read(), id)
                        .map(|text| view! { <span class="soft">{text}</span> })
                }}
            </dd></div>
            <div><dt>"Standort"</dt><dd>{place_text(&item)}</dd></div>
            {text_fact("Beschreibung", &item.description)}
            {text_fact("Besonderheiten", &item.specifics)}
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
                        let period = usage
                            .project
                            .period
                            .map_or("Dauer fehlt".to_owned(), format::period);
                        view! {
                            <li>
                                <a class="row" href=Route::PackingList(usage.project.id).to_string()>
                                    <span class="amount">{usage.quantity}</span>
                                    <span class="row-text">
                                        <b>{display_name(&usage.project)}</b>
                                        <span>{period}</span>
                                    </span>
                                </a>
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
