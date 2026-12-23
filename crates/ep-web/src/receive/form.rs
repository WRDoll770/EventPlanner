use std::time::Duration;

use ep_sync::temp_share::millis;
use ep_web_store::app::{self as desktop_app, ReceiveAnswer, ReceiveRequest};
use leptos::{ev, prelude::*, task::spawn_local};

use super::use_receiving;
use crate::{
    form::{Field, described, focus},
    state::app_state,
};

const LINK: &str = "receive-link";
const PASSWORD: &str = "receive-password";
const KEEP: &str = "receive-keep";

const HOUR: u64 = 60 * 60;
const FOREVER: &str = "Dauerhaft";
const DURATIONS: [(Duration, &str); 4] = [
    (Duration::from_secs(HOUR), "1 Stunde"),
    (Duration::from_secs(24 * HOUR), "1 Tag"),
    (Duration::from_secs(7 * 24 * HOUR), "1 Woche"),
    (Duration::from_secs(30 * 24 * HOUR), "30 Tage"),
];

#[component]
pub fn ReceiveForm() -> impl IntoView {
    let state = app_state();
    let receiving = use_receiving();
    let link = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let keep = RwSignal::new(None::<Duration>);
    let needs_password = RwSignal::new(false);
    // Fragt die Person, ob sie ohne Verschlüsselung laden will.
    let asks_for_consent = RwSignal::new(false);
    let is_waiting = RwSignal::new(false);
    let link_error = RwSignal::new(None::<String>);
    let password_error = RwSignal::new(None::<String>);
    let folder_error = RwSignal::new(None::<String>);
    let no_error = Signal::derive(|| None::<String>);

    // Was die Person zu einem Link gesagt hat, gilt nicht für den nächsten.
    let start_over = move || {
        needs_password.set(false);
        asks_for_consent.set(false);
        password.set(String::new());
        password_error.set(None);
        link_error.set(None);
    };
    let has_consent = StoredValue::new(false);
    let on_link = move |event: ev::Event| {
        link.set(event_target_value(&event));
        has_consent.set_value(false);
        start_over();
    };
    let ask = move || {
        if is_waiting.get_untracked() {
            return;
        }
        link_error.set(None);
        password_error.set(None);
        if link.read_untracked().trim().is_empty() {
            link_error.set(Some("Bitte füg den Link ein.".to_owned()));
            focus(LINK);
            return;
        }
        let entered = password.get_untracked();
        if needs_password.get_untracked() && entered.is_empty() {
            password_error.set(Some("Bitte gib das Passwort ein.".to_owned()));
            focus(PASSWORD);
            return;
        }
        let request = ReceiveRequest {
            link: link.get_untracked(),
            password: (!entered.is_empty()).then_some(entered),
            keep_ms: keep.get_untracked().map(millis),
            may_be_unencrypted: has_consent.get_value(),
        };
        is_waiting.set(true);
        spawn_local(async move {
            let answer = desktop_app::receive(&request).await;
            // Die Person hat inzwischen vielleicht die Seite gewechselt.
            if is_waiting.try_set(false).is_some() {
                return;
            }
            match answer {
                Ok(ReceiveAnswer::Started) => {
                    link.set(String::new());
                    has_consent.set_value(false);
                    start_over();
                    state.notify("Die App lädt.");
                }
                Ok(ReceiveAnswer::NeedsPassword) => {
                    needs_password.set(true);
                    request_animation_frame(|| focus(PASSWORD));
                }
                Ok(ReceiveAnswer::WrongPassword) => {
                    needs_password.set(true);
                    password_error.set(Some("Das Passwort ist falsch.".to_owned()));
                    request_animation_frame(|| focus(PASSWORD));
                }
                Ok(ReceiveAnswer::Unencrypted) => asks_for_consent.set(true),
                Err(error) => {
                    link_error.set(Some(error.to_string()));
                    request_animation_frame(|| focus(LINK));
                }
            }
        });
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if !asks_for_consent.get_untracked() {
            ask();
        }
    };
    let on_consent = move |_| {
        has_consent.set_value(true);
        asks_for_consent.set(false);
        ask();
    };
    let on_folder = move |_| {
        spawn_local(async move {
            let problem = desktop_app::choose_receive_folder().await.err();
            folder_error.try_set(problem.map(|error| error.to_string()));
        });
    };
    let on_keep = move |event: ev::Event| {
        let chosen = event_target_value(&event);
        let found = DURATIONS.iter().find(|(_, label)| *label == chosen);
        keep.set(found.map(|(duration, _)| *duration));
    };
    let options = DURATIONS
        .into_iter()
        .map(|(_, label)| view! { <option>{label}</option> })
        .collect_view();
    view! {
        <form class="share-form" novalidate on:submit=on_submit>
            <Field id=LINK label="Link" error=link_error>
                <input
                    id=LINK
                    type="url"
                    autocomplete="off"
                    autocapitalize="none"
                    spellcheck="false"
                    {..described(LINK, link_error.into())}
                    prop:value=link
                    on:input=on_link
                    disabled=is_waiting
                />
            </Field>
            <Show when=move || needs_password.get()>
                <Field id=PASSWORD label="Passwort vom Absender" error=password_error>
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
            </Show>
            <div class="pair">
                // Kein `Field`: Der Knopf hieße sonst für Screenreader nur „Ordner“.
                <div class="field">
                    <b>"Ordner"</b>
                    <p class="receive-folder">{move || receiving.folder()}</p>
                    <button type="button" class="button" on:click=on_folder disabled=is_waiting>
                        "Anderen Ordner wählen"
                    </button>
                    <p class="problem" role="alert">{folder_error}</p>
                </div>
                <Field id=KEEP label="Wie lange behalten?" error=no_error>
                    <select id=KEEP on:change=on_keep disabled=is_waiting>
                        <option>{FOREVER}</option>
                        {options}
                    </select>
                    <Show when=move || keep.get().is_some()>
                        <p class="soft">
                            "Danach löscht die App ihre Kopie. Was du selbst woandershin kopierst, bleibt."
                        </p>
                    </Show>
                </Field>
            </div>
            {move || {
                if asks_for_consent.get() {
                    view! {
                        <div class="warning" role="alert">
                            <p>
                                <b>"Diese Verbindung ist nicht verschlüsselt."</b>
                                " Wer im selben Netz mitliest, könnte die Dateien sehen. Bisher wurde "
                                "nichts übertragen, auch der Link nicht."
                            </p>
                            <div class="share-actions">
                                <button
                                    type="button"
                                    class="button"
                                    on:click=move |_| asks_for_consent.set(false)
                                >
                                    "Abbrechen"
                                </button>
                                <button type="button" class="button danger" on:click=on_consent>
                                    "Trotzdem laden"
                                </button>
                            </div>
                        </div>
                    }
                        .into_any()
                } else {
                    view! {
                        <div class="share-actions">
                            <button type="submit" class="button primary" disabled=is_waiting>
                                {move || if is_waiting.get() { "Wird gesucht …" } else { "Laden" }}
                            </button>
                        </div>
                    }
                        .into_any()
                }
            }}
        </form>
    }
}
