use ep_core::WallTime;
use ep_web_store::app::{ReceivedAction, ReceivedState};
use leptos::prelude::*;

use super::use_receiving;
use crate::{browser::local_time, dialog::DialogFrame, format::file_size, state::app_state};

/// Eine empfangene Datei mit ihrem Stand und dem, was man mit ihr tun kann.
#[component]
pub fn ReceivedCard(id: String) -> impl IntoView {
    let state = app_state();
    let receiving = use_receiving();
    let id = StoredValue::new(id);
    let file = Memo::new(move |_| id.with_value(|id| receiving.file(id)));
    let status = Memo::new(move |_| file.read().as_ref().map(|file| file.state.clone()));
    let delete_at = Memo::new(move |_| {
        let time = file.read().as_ref()?.delete_at?;
        Some(WallTime::from_unix_millis(time))
    });
    let name = Memo::new(move |_| file.read().as_ref().map(|file| file.name.clone()));
    let about = Memo::new(move |_| {
        let file = file.read();
        let file = file.as_ref()?;
        let size = file_size(file.size);
        Some(format!(
            "{size} von {}, Ordner: {}",
            file.sender, file.folder
        ))
    });
    let progress = Memo::new(move |_| {
        let file = file.read();
        let file = file.as_ref()?;
        let percent = (u128::from(file.loaded) * 100)
            .checked_div(file.size.into())
            .map_or(100, |percent| percent.min(100) as u64);
        let is_shown = file.state.is_unfinished() && file.state != ReceivedState::Checking;
        let loaded = file_size(file.loaded);
        let text = format!("{percent} %, {loaded} von {}", file_size(file.size));
        is_shown.then_some((percent, text))
    });
    // Eine Aktion, die etwas löscht und deshalb erst nachfragt.
    let asks = RwSignal::new(None::<ReceivedAction>);
    let act = move |action| receiving.act(state, id.get_value(), action);
    let button = move |label: &'static str, action, class: &'static str| {
        let label_with_name = move || format!("{label}: {}", name.get().unwrap_or_default());
        let on_click = move |_| {
            let has_part = progress
                .get_untracked()
                .is_some_and(|(percent, _)| percent > 0);
            let asks_first =
                action == ReceivedAction::Delete || action == ReceivedAction::Cancel && has_part;
            if asks_first {
                asks.set(Some(action));
            } else {
                act(action);
            }
        };
        view! {
            <button type="button" class=class aria-label=label_with_name on:click=on_click>
                {label}
            </button>
        }
    };
    let buttons = move || {
        let keeps = delete_at.get().is_none();
        let cancel = move || button("Abbrechen", ReceivedAction::Cancel, "button");
        let delete = move || button("Datei löschen", ReceivedAction::Delete, "button");
        Some(match status.get()? {
            ReceivedState::Waiting | ReceivedState::Loading | ReceivedState::Checking => {
                cancel().into_any()
            }
            ReceivedState::Interrupted(_) | ReceivedState::Stopped(_) => view! {
                {button("Jetzt weiterladen", ReceivedAction::Retry, "button primary")}
                {cancel()}
            }
            .into_any(),
            // Was die App noch löschen soll, muss in der Liste bleiben.
            ReceivedState::Done if keeps => view! {
                {button("Aus der Liste nehmen", ReceivedAction::Forget, "button")}
                {delete()}
            }
            .into_any(),
            ReceivedState::Done => view! {
                {button("Dauerhaft behalten", ReceivedAction::Keep, "button")}
                {delete()}
            }
            .into_any(),
            ReceivedState::Changed => view! {
                {button("Behalten", ReceivedAction::Keep, "button primary")}
                {button("Trotzdem löschen", ReceivedAction::DeleteChanged, "button danger")}
            }
            .into_any(),
            ReceivedState::NotDeleted(_) => {
                button("Behalten", ReceivedAction::Keep, "button").into_any()
            }
        })
    };
    let text = move || {
        Some(match status.get()? {
            ReceivedState::Waiting => "Wartet, bis andere Dateien fertig sind.".to_owned(),
            ReceivedState::Loading => "Lädt.".to_owned(),
            ReceivedState::Interrupted(reason) => {
                format!("Unterbrochen, die App versucht es weiter. {reason}")
            }
            ReceivedState::Checking => "Fertig geladen, wird noch geprüft …".to_owned(),
            ReceivedState::Stopped(reason) => format!("Angehalten. {reason}"),
            ReceivedState::Done => {
                let deleting = delete_at.get().and_then(local_time);
                let deleting = deleting.map(|time| format!(" Die App löscht sie am {time}."));
                format!(
                    "Fertig. Die Datei entspricht genau dem Original.{}",
                    deleting.unwrap_or_default()
                )
            }
            ReceivedState::Changed => {
                "Soll gelöscht werden, ist aber verändert. Soll sie trotzdem weg?".to_owned()
            }
            ReceivedState::NotDeleted(reason) => {
                format!("Lässt sich gerade nicht löschen, die App versucht es weiter. {reason}")
            }
        })
    };
    let is_problem = move || {
        matches!(
            status.get(),
            Some(ReceivedState::Stopped(_) | ReceivedState::Changed | ReceivedState::NotDeleted(_))
        )
    };
    let progress_label = move || format!("Download von {}", name.get().unwrap_or_default());
    view! {
        <li class="share">
            <div>
                <h2>{name}</h2>
                <p class="soft">{about}</p>
                <p role="status" class:problem=is_problem>{text}</p>
            </div>
            <Show when=move || progress.read().is_some()>
                <div>
                    <progress
                        max="100"
                        prop:value=move || progress.get().map_or(0, |(percent, _)| percent) as f64
                        aria-label=progress_label
                    ></progress>
                    <p class="soft">{move || progress.get().map(|(_, text)| text)}</p>
                </div>
            </Show>
            <div class="share-actions">{buttons}</div>
            {move || {
                asks.get()
                    .map(|action| {
                        let on_yes = move |_| {
                            asks.set(None);
                            act(action);
                        };
                        view! { <Confirm action name on_no=move |()| asks.set(None) on_yes /> }
                    })
            }}
        </li>
    }
}

#[component]
fn Confirm(
    action: ReceivedAction,
    name: Memo<Option<String>>,
    #[prop(into)] on_no: Callback<()>,
    #[prop(into)] on_yes: Callback<leptos::ev::MouseEvent>,
) -> impl IntoView {
    let name = name.get_untracked().unwrap_or_default();
    let (title, text, yes) = if action == ReceivedAction::Cancel {
        (
            "Laden abbrechen?",
            format!("Was von „{name}“ schon da ist, geht dabei verloren."),
            "Laden abbrechen",
        )
    } else {
        (
            "Datei löschen?",
            format!("„{name}“ verschwindet aus dem Ordner."),
            "Datei löschen",
        )
    };
    view! {
        <DialogFrame title on_close=on_no>
            <p>{text}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| on_no.run(())>
                    "Zurück"
                </button>
                <button type="button" class="button danger" on:click=move |event| on_yes.run(event)>
                    {yes}
                </button>
            </div>
        </DialogFrame>
    }
}
