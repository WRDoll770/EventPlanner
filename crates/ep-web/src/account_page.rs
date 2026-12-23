//! Das eigene Konto: Passwort ändern und Zugänge für Kalender-Apps verwalten.

use ep_sync::is_same_address;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api,
    calendar_access::{CalendarSection, FreshLogin, FreshLoginCard},
    calendar_link::{CalendarLinkSection, FreshLink, FreshLinkCard},
    form::{Field, NewPassword, NewPasswordFields, focus},
    session::{Connection, use_session},
    state::app_state,
};

#[component]
pub fn AccountPage() -> impl IntoView {
    document().set_title("Mein Konto, Event Planner");
    let session = use_session();
    let obstacle = Memo::new(move |_| session.connection.get().obstacle());
    let fresh = FreshLogin::new(None);
    let fresh_link = FreshLink::new(None);
    let name = session.account().map(|account| account.name);
    view! {
        <h1>"Mein Konto"</h1>
        {name.map(|name| view! { <p>"Angemeldet als "<b>{name}</b></p> })}
        <FreshLoginCard fresh />
        <FreshLinkCard fresh=fresh_link />
        {move || match obstacle.get() {
            Some(text) => view! { <Locked text /> }.into_any(),
            None => {
                view! {
                    <PasswordSection />
                    <CalendarSection fresh />
                    <CalendarLinkSection fresh=fresh_link />
                }
                    .into_any()
            }
        }}
        <ServerSection />
    }
}

/// Zeigt, welche Hauptserver es gibt und mit welchem die Seite gerade arbeitet.
#[component]
fn ServerSection() -> impl IntoView {
    let session = use_session();
    let servers = move || {
        let all = session.servers.get();
        if all.is_empty() {
            return view! { <p class="address">{session.server.get()}</p> }.into_any();
        }
        let rows = all
            .into_iter()
            .zip(1..)
            .map(|(address, number)| {
                let is_used = is_same_address(&address, &session.server.get());
                let is_online = session.connection.get() == Connection::Online;
                view! {
                    <li>
                        <b>{format!("Server {number}")}</b>
                        ": "
                        <span class="address">{address}</span>
                        {(is_used && is_online).then_some(" (gerade verbunden)")}
                    </li>
                }
            })
            .collect_view();
        view! {
            <ul>{rows}</ul>
            <p class="soft">
                "Antwortet Server 1 etwa 10 Sekunden lang nicht, geht es von selbst mit Server 2 "
                "weiter und später wieder zurück. Endgültig gespeichert ist alles erst auf Server 1."
            </p>
            {(!session.can_switch.get())
                .then(|| {
                    view! {
                        <p class="soft">
                            "In diesem Browser klappt der Wechsel gerade noch nicht. Dafür müssen "
                            "beide Server einmal gleichzeitig erreichbar sein, und ihre Adressen "
                            "müssen zur selben Domain gehören."
                        </p>
                    }
                })}
        }
        .into_any()
    };
    view! {
        <section class="account-section">
            <h2>"Server"</h2>
            {servers}
        </section>
    }
}

/// Nur lokale Konten haben hier ein Passwort.
#[component]
fn PasswordSection() -> impl IntoView {
    let is_local = RwSignal::new(None::<bool>);
    let problem = RwSignal::new(None::<String>);
    let load = move || {
        problem.set(None);
        spawn_local(async move {
            // Die Seite kann inzwischen zu sein.
            match api::session().await {
                Ok(info) => {
                    is_local.try_set(Some(info.is_local));
                }
                Err(error) => {
                    problem.try_set(Some(error.text()));
                }
            }
        });
    };
    load();
    view! {
        <section class="account-section">
            <h2>"Passwort"</h2>
            {move || match (is_local.get(), problem.get()) {
                (Some(true), _) => view! { <PasswordForm /> }.into_any(),
                (Some(false), _) => {
                    view! {
                        <p>
                            "Du meldest dich über Keycloak an. Dein Passwort lässt sich nur dort ändern."
                        </p>
                    }
                        .into_any()
                }
                (None, Some(text)) => {
                    view! {
                        <div class="alert" role="alert">
                            <p>{text}</p>
                            <button class="button" on:click=move |_| load()>
                                "Noch einmal versuchen"
                            </button>
                        </div>
                    }
                        .into_any()
                }
                (None, None) => view! { <p class="soft">"Wird geladen …"</p> }.into_any(),
            }}
        </section>
    }
}

const CURRENT: &str = "current-password";

#[component]
fn PasswordForm() -> impl IntoView {
    let state = app_state();
    let current = RwSignal::new(String::new());
    let new_password = NewPassword::default();
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let Some(password) = new_password.check() else {
            return;
        };
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let result = api::change_password(&current.get_untracked(), &password).await;
            sending.try_set(false);
            match result {
                Ok(()) => {
                    current.try_set(String::new());
                    new_password.clear();
                    state.notify("Passwort geändert. Alle anderen Geräte sind abgemeldet.");
                }
                Err(error) => {
                    problem.try_set(Some(format!("Nicht geändert. {}", error.text())));
                    focus(CURRENT);
                }
            }
        });
    };
    view! {
        <form novalidate on:submit=on_submit>
            <p class="soft">
                "Danach bist du auf allen anderen Geräten abgemeldet und brauchst dort das neue "
                "Passwort."
            </p>
            <Field id=CURRENT label="Bisheriges Passwort" error=no_error>
                <input id=CURRENT type="password" autocomplete="current-password" bind:value=current />
            </Field>
            <NewPasswordFields input=new_password />
            <p role="alert" class="problem">{problem}</p>
            <div>
                <button type="submit" class="button primary" disabled=sending>"Passwort ändern"</button>
            </div>
        </form>
    }
}
