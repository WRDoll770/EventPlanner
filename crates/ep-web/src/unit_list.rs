use ep_core::{Day, Id, Inventory, Permission, StockUnit, UnitField};
use leptos::prelude::*;

use crate::{
    browser::today,
    field_history::OpenHint,
    format::{self, count},
    rights::may,
    state::{Dialog, app_state},
};

/// Die einzeln erfassten Geräte eines Materials.
#[component]
pub fn UnitList(material: Id) -> impl IntoView {
    let state = app_state();
    let may_write = may(Permission::EditMaterial);
    view! {
        <section>
            <div class="head">
                <h2>"Einzelne Geräte"</h2>
                <Show when=move || may_write.get()>
                    <button class="button" on:click=move |_| {
                        state.dialog.set(Some(Dialog::CreateUnit(material)));
                    }>"Gerät erfassen"</button>
                </Show>
            </div>
            {move || {
                let inventory = state.inventory.read();
                let today = today();
                let units: Vec<&StockUnit> = inventory.units_of(material).collect();
                if units.is_empty() {
                    return view! {
                        <p class="soft">
                            "Nur nötig, wenn du Seriennummern, Prüfungen oder Defekte festhalten willst."
                        </p>
                    }
                        .into_any();
                }
                let warnings = [
                    inspection_text(&units, today),
                    surplus_text(&inventory, material, units.len()),
                ];
                view! {
                    {warnings
                        .into_iter()
                        .flatten()
                        .map(|text| view! { <p class="warning">{text}</p> })
                        .collect_view()}
                    <ul class="rows">
                        {units.into_iter().map(|unit| row(unit, today, may_write)).collect_view()}
                    </ul>
                }
                    .into_any()
            }}
        </section>
    }
}

fn row(unit: &StockUnit, today: Day, may_write: Memo<bool>) -> impl IntoView + use<> {
    let state = app_state();
    let name = unit_name(unit);
    let is_urgent = unit.needs_inspection(today);
    let inspection = unit.inspection_date.map(|due| {
        let when = if is_urgent && due == today {
            ", also heute"
        } else if is_urgent {
            ", überfällig"
        } else {
            ""
        };
        let text = format!("Nächste fällige Prüfung: {}{when}", format::day(due));
        view! { <span class:problem=is_urgent>{text}</span> }
    });
    // Ohne Seriennummer steht die Bemerkung schon als Name da.
    let note = (!unit.serial_number.is_empty()).then(|| unit.note.clone());
    let label = format!("Gerät bearbeiten: {name}");
    let history_label = format!("Verlauf: {name}");
    let object = StockUnit::object(unit.id);
    let unit = unit.clone();
    view! {
        <li class="row">
            <span class="row-text">
                <b>{name}</b>
                {unit.defective.then(|| view! { <span class="problem">"Defekt"</span> })}
                {inspection}
                <span class="note-text">{note}</span>
                <OpenHint object />
            </span>
            <span class="row-actions">
                <button class="button" aria-label=history_label on:click=move |_| {
                    let fields = UnitField::ALL.map(UnitField::to_field).into();
                    state.dialog.set(Some(Dialog::History(object, fields)));
                }>"Verlauf"</button>
                <Show when=move || may_write.get()>
                    <button class="button" aria-label=label.clone() on:click={
                        let unit = unit.clone();
                        move |_| state.dialog.set(Some(Dialog::EditUnit(unit.clone())))
                    }>"Bearbeiten"</button>
                </Show>
            </span>
        </li>
    }
}

/// Seriennummer oder, wenn es keine gibt, die Bemerkung.
pub fn unit_name(unit: &StockUnit) -> String {
    if unit.serial_number.is_empty() {
        unit.note.clone()
    } else {
        unit.serial_number.clone()
    }
}

/// Zum Beispiel „2 defekt, 8 nutzbar“. `None`, wenn nichts defekt ist.
pub fn defective_text(inventory: &Inventory, material: Id) -> Option<String> {
    let defective = inventory
        .units_of(material)
        .filter(|unit| unit.defective)
        .count();
    let usable = inventory.material(material)?.usable_quantity();
    (defective > 0).then(|| format!("{defective} defekt, {usable} nutzbar"))
}

fn inspection_text(units: &[&StockUnit], today: Day) -> Option<String> {
    let due = units
        .iter()
        .filter(|unit| unit.needs_inspection(today))
        .count();
    let devices = count(i64::try_from(due).unwrap_or(i64::MAX), "Gerät", "Geräten");
    (due > 0).then(|| format!("Prüfung fällig bei {devices}"))
}

/// Mehr Geräte als Stücke: Eine der beiden Angaben stimmt nicht.
fn surplus_text(inventory: &Inventory, material: Id, units: usize) -> Option<String> {
    let quantity = inventory.item(material)?.quantity;
    (u32::try_from(units).unwrap_or(u32::MAX) > quantity).then(|| {
        format!(
            "Hier sind {units} Geräte erfasst, die Stückzahl ist aber nur {quantity}. \
             Bitte prüfe beides."
        )
    })
}
