use ep_core::{Action, PackingEntry, StockDetails};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    state::{app_state, on},
};

const INPUT: &str = "packing-quantity";

/// Ändert die Menge auf der Packliste oder nimmt den Eintrag herunter.
#[component]
pub fn QuantityDialog(entry: PackingEntry) -> impl IntoView {
    let state = app_state();
    let text = RwSignal::new(entry.quantity.to_string());
    let error = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let is_dirty = move |()| text.read_untracked().trim() != entry.quantity.to_string();
    let title = state.inventory.with_untracked(|inventory| {
        inventory
            .item(entry.material)
            .map(|item| item.title.clone())
    });

    // `None` nimmt den Eintrag herunter.
    let save = move |quantity: Option<u32>| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        error.set(None);
        spawn_local(async move {
            let result = state
                .write(|history| {
                    let now = PackingEntry::find(history, entry.object).ok_or(None)?;
                    if now.quantity != entry.quantity {
                        return Err(Some(now.quantity));
                    }
                    Ok(on(
                        entry.object,
                        match quantity {
                            Some(quantity) => now.set_quantity(quantity),
                            None => vec![Action::Delete],
                        },
                    ))
                })
                .await;
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify(match quantity {
                        Some(_) => "Packliste gespeichert.",
                        None => "Von der Packliste genommen. Es steht jetzt unter „Gelöschtes“.",
                    });
                }
                Ok(Err(None)) => error.set(Some(
                    "Der Eintrag wurde inzwischen von der Packliste genommen.".to_owned(),
                )),
                Ok(Err(Some(now))) => error.set(Some(format!(
                    "Inzwischen wurde {now} eingetragen. Schließ das Fenster und prüfe die Menge."
                ))),
                Err(problem) => error.set(Some(format!("Nicht gespeichert. {problem}"))),
            }
        });
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        match text.read_untracked().trim().parse::<u32>() {
            Ok(quantity) if (1..=StockDetails::MAX_QUANTITY).contains(&quantity) => {
                save(Some(quantity));
            }
            _ => error.set(Some(format!(
                "Bitte gib eine ganze Zahl von 1 bis {} ein.",
                StockDetails::MAX_QUANTITY
            ))),
        }
    };

    view! {
        <DialogFrame title="Menge ändern" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <p>{title.unwrap_or_else(|| "Gelöschtes Material".to_owned())}</p>
                <Field id=INPUT label="Stückzahl" error=error>
                    <input id=INPUT bind:value=text inputmode="numeric" autocomplete="off" {..described(INPUT, error.into())} />
                </Field>
                <div class="actions">
                    <button
                        type="button"
                        class="button danger"
                        disabled=saving
                        on:click=move |_| save(None)
                    >
                        "Von der Liste nehmen"
                    </button>
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}
