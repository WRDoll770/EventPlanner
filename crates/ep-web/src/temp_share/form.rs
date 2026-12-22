use std::time::Duration;

use ep_core::TempShare;
use ep_sync::temp_share::{Link, limits};
use leptos::{ev, prelude::*};

use super::{shares::Status, use_sharing};
use crate::{
    form::{Field, described, focus},
    format::{count, file_size},
};

const FILES: &str = "share-files";
const DURATION: &str = "share-duration";
const PASSWORD: &str = "share-password";

const MINUTE: u64 = 60;
const DURATIONS: [(Duration, &str); 4] = [
    (Duration::from_secs(15 * MINUTE), "15 Minuten"),
    (Duration::from_secs(60 * MINUTE), "1 Stunde"),
    (Duration::from_secs(4 * 60 * MINUTE), "4 Stunden"),
    (Duration::from_secs(24 * 60 * MINUTE), "1 Tag"),
];

/// Wählt Dateien aus und teilt sie. `on_shared` folgt, sobald der Server
/// zugestimmt hat.
#[component]
pub fn ShareForm(
    /// Warum das Absenden gerade nicht geht.
    waits_for: Memo<Option<&'static str>>,
    #[prop(into)] on_shared: Callback<Link>,
    /// Fehlt, wenn es sonst nichts zu sehen gibt.
    on_cancel: Option<Callback<()>>,
) -> impl IntoView {
    let sharing = use_sharing();
    let files = RwSignal::new_local(Vec::<web_sys::File>::new());
    let duration = RwSignal::new(TempShare::DEFAULT_DURATION);
    let password = RwSignal::new(String::new());
    let file_error = RwSignal::new(None::<String>);
    let password_error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let no_error = Signal::derive(|| None::<String>);
    // Das Formular bleibt stehen, bis der Server geantwortet hat. Lehnt er ab,
    // muss niemand die Dateien neu auswählen.
    let pending = RwSignal::new(None::<Link>);
    let answer = Memo::new(move |_| {
        let link = pending.get()?;
        let status = sharing.shares.read().get(link)?.status;
        Some((link, status))
    });
    Effect::new(move || match answer.get() {
        Some((link, Status::Shared { .. })) => {
            pending.set(None);
            on_shared.run(link);
        }
        Some((link, Status::Over(reason))) => {
            pending.set(None);
            sharing.remove(link);
            problem.set(Some(format!("Nicht geteilt. {reason}")));
        }
        _ => {}
    });
    // Wer die Seite wechselt, bevor der Server antwortet, findet den Tempshare
    // danach trotzdem in der Liste.

    let on_files = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        let chosen = input.files().map_or_else(Vec::new, |list| {
            (0..list.length())
                .filter_map(|index| list.item(index))
                .collect()
        });
        file_error.set(None);
        files.set(chosen);
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if pending.get_untracked().is_some() || waits_for.get_untracked().is_some() {
            return;
        }
        problem.set(None);
        let chosen = files.get_untracked();
        let text = password.get_untracked();
        file_error.set(match chosen.len() {
            0 => Some("Bitte wähl mindestens eine Datei aus.".to_owned()),
            1..=limits::FILES => None,
            _ => Some(format!(
                "Das sind zu viele. Es gehen höchstens {} auf einmal.",
                limits::FILES
            )),
        });
        password_error.set((text.chars().count() > limits::PASSWORD).then(|| {
            format!(
                "Das Passwort darf höchstens {} Zeichen haben.",
                limits::PASSWORD
            )
        }));
        if file_error.read_untracked().is_some() {
            focus(FILES);
            return;
        }
        if password_error.read_untracked().is_some() {
            focus(PASSWORD);
            return;
        }
        let text = (!text.is_empty()).then_some(text);
        match sharing.add(chosen, text, duration.get_untracked()) {
            Ok(link) => pending.set(Some(link)),
            Err(error) => problem.set(Some(format!("Nicht geteilt. {error}"))),
        }
    };
    let on_duration = move |event: ev::Event| {
        let chosen = event_target_value(&event);
        let found = DURATIONS.iter().find(|(_, label)| *label == chosen);
        if let Some((chosen, _)) = found {
            duration.set(*chosen);
        }
    };
    let summary = move || {
        files.with(|files| {
            let size = files.iter().map(|file| file.size() as u64).sum();
            let number = i64::try_from(files.len()).unwrap_or(i64::MAX);
            (number > 0)
                .then(|| format!("{}, {}", count(number, "Datei", "Dateien"), file_size(size)))
        })
    };
    let options = DURATIONS
        .into_iter()
        .map(|(length, label)| {
            view! { <option selected=length == TempShare::DEFAULT_DURATION>{label}</option> }
        })
        .collect_view();
    let cancel = move |on_cancel: Callback<()>| {
        if let Some(link) = pending.get_untracked() {
            pending.set(None);
            sharing.remove(link);
        }
        on_cancel.run(());
    };
    let is_waiting = move || pending.read().is_some();
    view! {
        <form class="share-form" novalidate on:submit=on_submit>
            <Field id=FILES label="Dateien" error=file_error>
                <input id=FILES type="file" multiple {..described(FILES, file_error.into())} on:change=on_files disabled=is_waiting />
            </Field>
            <p role="status" class="soft">{summary}</p>
            <div class="pair">
                <Field id=DURATION label="Wie lange?" error=no_error>
                    <select id=DURATION on:change=on_duration disabled=is_waiting>{options}</select>
                </Field>
                <Field id=PASSWORD label="Passwort, wenn du magst" error=password_error>
                    <input
                        id=PASSWORD
                        type="text"
                        autocomplete="off"
                        autocapitalize="none"
                        spellcheck="false"
                        {..described(PASSWORD, password_error.into())}
                        bind:value=password
                        disabled=is_waiting
                    />
                </Field>
            </div>
            <p role="status" class="soft">{waits_for}</p>
            <p role="alert" class="problem">{problem}</p>
            <div class="share-actions">
                <button type="submit" class="button primary" disabled=move || is_waiting() || waits_for.get().is_some()>
                    {move || if is_waiting() { "Wird vorbereitet …" } else { "Teilen" }}
                </button>
                {on_cancel
                    .map(|on_cancel| {
                        view! {
                            <button type="button" class="button" on:click=move |_| cancel(on_cancel)>
                                "Abbrechen"
                            </button>
                        }
                    })}
            </div>
        </form>
    }
}
