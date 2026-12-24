use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Id, Inventory, PackingEntry, Project, StockDetails, StockItem};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    format,
    route::Route,
    state::{Dialog, app_state},
    stock_list::{matches, project_names},
};

/// Wählt Material für ein Projekt aus, beliebig viele Sorten auf einmal.
#[component]
pub fn PlanDialog(project: Id) -> impl IntoView {
    let state = app_state();
    let query = RwSignal::new(String::new());
    // Eingetippte Mengen. Sie bleiben beim Suchen erhalten.
    let amounts = RwSignal::new(BTreeMap::<Id, String>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let is_dirty = move |()| {
        amounts
            .read_untracked()
            .values()
            .any(|text| !text.trim().is_empty())
    };

    let items = Memo::new(move |_| {
        let inventory = state.inventory.read();
        let found = inventory
            .items
            .iter()
            .filter(|item| matches(item, &query.read()));
        found.cloned().collect::<Vec<_>>()
    });
    let has_stock = Memo::new(move |_| !state.inventory.read().items.is_empty());
    let period = Memo::new(move |_| {
        let projects = state.projects.read();
        projects.iter().find(|one| one.id == project)?.period
    });

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        let wanted = match parse(&amounts.read_untracked()) {
            Ok(wanted) if wanted.is_empty() => {
                problem.set(Some(
                    "Trag bei mindestens einem Material eine Menge ein.".to_owned(),
                ));
                return;
            }
            Ok(wanted) => wanted,
            Err(material) => {
                // Das Feld kann durch die Suche ausgeblendet sein.
                query.set(String::new());
                let inventory = state.inventory.read_untracked();
                let title = inventory.item(material).map(|item| item.title.clone());
                problem.set(Some(format!(
                    "{}: Bitte gib eine ganze Zahl bis {} ein.",
                    title.unwrap_or_default(),
                    StockDetails::MAX_QUANTITY
                )));
                return;
            }
        };
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        spawn_local(async move {
            let ids: Result<Vec<Id>, _> = wanted.iter().map(|_| new_id()).collect();
            let result = match ids {
                Err(error) => Err(error),
                Ok(ids) => {
                    state
                        .write(|history| {
                            if Project::find(history, project).is_none() {
                                return Err("Das Projekt wurde inzwischen gelöscht.".to_owned());
                            }
                            let mut changes = Vec::new();
                            for ((&material, &quantity), id) in wanted.iter().zip(&ids) {
                                if StockItem::find(history, material).is_none() {
                                    return Err(
                                        "Gewähltes Material wurde inzwischen gelöscht.".to_owned()
                                    );
                                }
                                changes.extend(PackingEntry::plan(
                                    history, project, material, quantity, *id,
                                ));
                            }
                            Ok(changes)
                        })
                        .await
                }
            };
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify("Material eingeplant.");
                    crate::browser::go_to(Route::PackingList(project));
                }
                Ok(Err(text)) => problem.set(Some(format!("Nicht eingeplant. {text}"))),
                Err(error) => problem.set(Some(format!("Nicht eingeplant. {error}"))),
            }
        });
    };

    view! {
        <DialogFrame title="Material einplanen" is_dirty on_close=move |()| close()>
            <Show
                when=move || has_stock.get()
                fallback=move || {
                    view! {
                        <p>"Im Lager ist noch nichts eingetragen."</p>
                        <div class="actions">
                            <button class="button primary" on:click=move |_| {
                                state.dialog.set(Some(Dialog::CreateStock));
                            }>"Neues Material"</button>
                        </div>
                    }
                }
            >
                <form novalidate on:submit=on_submit>
                    <p class="soft">
                        {move || match period.get() {
                            Some(period) => format!("Frei vom {}", format::period(period)),
                            None => "Die Dauer des Projekts fehlt. Ohne sie lässt sich nicht \
                                     prüfen, was frei ist.".to_owned(),
                        }}
                    </p>
                    <input
                        type="search"
                        placeholder="Material suchen"
                        aria-label="Material suchen"
                        bind:value=query
                    />
                    <ul class="rows plan">
                        <For each=move || items.get() key=|item| item.clone() let:item>
                            <PlanRow project item amounts />
                        </For>
                    </ul>
                    <p role="alert" class="problem">{problem}</p>
                    <div class="actions">
                        <button type="button" class="button" on:click=move |_| close()>
                            "Abbrechen"
                        </button>
                        <button type="submit" class="button primary" disabled=saving>
                            "Einplanen"
                        </button>
                    </div>
                </form>
            </Show>
        </DialogFrame>
    }
}

#[component]
fn PlanRow(project: Id, item: StockItem, amounts: RwSignal<BTreeMap<Id, String>>) -> impl IntoView {
    let state = app_state();
    let id = item.id;
    let availability = Memo::new(move |_| state.inventory.read().availability(project, id));
    let amount = move || amounts.read().get(&id).cloned().unwrap_or_default();
    let planned = move || {
        let inventory = state.inventory.read();
        let entries = inventory.of_project(project);
        let mine = entries.filter(|entry| entry.material == id);
        mine.map(|entry| u64::from(entry.quantity)).sum::<u64>()
    };
    let status = move || {
        let free = match availability.get() {
            Some(availability) if availability.missing() > 0 => {
                format!("{} zu wenig", availability.missing())
            }
            Some(availability) => format!("{} frei", availability.free()),
            None => format!("{} im Lager", item.quantity),
        };
        match planned() {
            0 => free,
            planned => format!("{free}, {planned} schon eingeplant"),
        }
    };
    let hidden = move || {
        let inventory = state.inventory.read();
        hidden_text(&inventory, &inventory.others_during(project, id))
    };
    let warning = move || {
        let wanted: u64 = amount().trim().parse().ok()?;
        let availability = availability.get()?;
        let demand = availability.peak_demand.saturating_add(wanted);
        let missing = demand.saturating_sub(availability.usable.into());
        if wanted == 0 || missing == 0 {
            return None;
        }
        let inventory = state.inventory.read();
        let others = inventory.others_during(project, id);
        let names = project_names(&state.projects.read(), &inventory, &others);
        Some(if names.is_empty() {
            format!("Damit {missing} zu wenig")
        } else {
            format!("Damit {missing} zu wenig, auch gebraucht für {names}")
        })
    };
    let input_id = format!("plan-{id}");
    view! {
        <li class="row">
            <label class="row-text" for=input_id.clone()>
                <b>{item.title.clone()}</b>
                <span>{status}</span>
                <span>{hidden}</span>
                <span class="problem" role="status">{warning}</span>
            </label>
            <input
                id=input_id
                class="number"
                inputmode="numeric"
                autocomplete="off"
                placeholder="0"
                prop:value=amount
                on:input=move |event| {
                    amounts.write().insert(id, event_target_value(&event));
                }
            />
        </li>
    }
}

/// Erklärt, warum weniger frei ist, als die sichtbaren Projekte brauchen.
fn hidden_text(inventory: &Inventory, others: &BTreeSet<Id>) -> Option<String> {
    let hidden: Vec<u64> = others
        .iter()
        .filter_map(|id| Some(inventory.hidden(*id)?.quantity.into()))
        .collect();
    let quantity: u64 = hidden.iter().sum();
    match hidden.len() {
        0 => None,
        1 => Some(format!(
            "{quantity} für ein anderes Projekt eingeplant, das du nicht sehen darfst"
        )),
        count => Some(format!(
            "{quantity} für {count} andere Projekte eingeplant, die du nicht sehen darfst"
        )),
    }
}

/// Liest die Mengen. Leere Felder und Nullen fallen weg. Der Fehler nennt das
/// erste Material mit einer unlesbaren oder zu großen Zahl.
fn parse(amounts: &BTreeMap<Id, String>) -> Result<BTreeMap<Id, u32>, Id> {
    let mut wanted = BTreeMap::new();
    for (&material, text) in amounts {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        match text.parse::<u32>() {
            Ok(0) => {}
            Ok(quantity) if quantity <= StockDetails::MAX_QUANTITY => {
                wanted.insert(material, quantity);
            }
            _ => return Err(material),
        }
    }
    Ok(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_read_strictly() {
        let (a, b) = (Id::from_u128(1), Id::from_u128(2));
        let read = |first: &str, second: &str| {
            parse(&BTreeMap::from([
                (a, first.to_owned()),
                (b, second.to_owned()),
            ]))
        };
        assert_eq!(read(" 3 ", ""), Ok(BTreeMap::from([(a, 3)])));
        assert_eq!(read("0", "1000000"), Ok(BTreeMap::from([(b, 1_000_000)])));
        for wrong in ["1000001", "-1", "2,5", "drei", "99999999999"] {
            assert_eq!(read("1", wrong), Err(b), "{wrong}");
        }
    }
}
