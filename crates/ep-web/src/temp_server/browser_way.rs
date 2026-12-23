//! Am festgelegten PC: Browser ohne Internet über ihn zum Hauptserver bringen.

use ep_web_store::app;
use leptos::{prelude::*, task::spawn_local};

use crate::{copy_row::CopyRow, session::use_session, state::app_state};

#[component]
pub fn BrowserWaySection() -> impl IntoView {
    let session = use_session();
    let way = Memo::new(move |_| session.temp_server.read().browser_way.clone());
    move || {
        let way = way.get()?;
        Some(view! {
            <section class="browser-way">
                <h2>"iPad oder Handy ohne Internet"</h2>
                {if way.is_allowed {
                    view! { <Allowed addresses=way.addresses /> }.into_any()
                } else {
                    view! { <Closed /> }.into_any()
                }}
            </section>
        })
    }
}

#[component]
fn Closed() -> impl IntoView {
    view! {
        <p>
            "Browser finden diesen PC nicht von selbst. Schalte es hier ein und trag danach am "
            "anderen Gerät einmal eine Adresse im WLAN ein. Dann geht dort die normale Website."
        </p>
        <p>
            "Jedes Gerät in diesem Netz kann dann den Hauptserver und seinen Anmeldedienst über "
            "diesen PC erreichen, aber nichts anderes. Anmelden muss man sich dort wie immer. Das "
            "verbraucht Datenvolumen."
        </p>
        <div class="tools">
            <Decide allowed=true label="Einschalten" />
        </div>
    }
}

#[component]
fn Allowed(addresses: Vec<String>) -> impl IntoView {
    let count = addresses.len();
    let rows = addresses.into_iter();
    let rows = rows
        .map(|address| view! { <CopyRow name="Adresse" value=address /> })
        .collect_view();
    view! {
        <p>"So erreicht ein anderes Gerät in diesem Netz die normale Website über diesen PC:"</p>
        <ol>
            <li>
                "Auf iPad und iPhone: Einstellungen, WLAN, das „i“ neben dem Netz, ganz unten "
                "„Proxy konfigurieren“."
            </li>
            <li>"„Automatisch“ wählen, diese Adresse als URL eintragen und sichern."</li>
            <li>"Die Website wie gewohnt öffnen."</li>
        </ol>
        {(count == 0)
            .then(|| {
                view! {
                    <p class="empty">
                        "Gerade gibt es keine Adresse. Ist dieser PC mit einem Netz verbunden?"
                    </p>
                }
            })}
        {(count > 1)
            .then(|| {
                view! {
                    <p class="hint">
                        "Dieser PC ist in mehreren Netzen. Geht eine Adresse nicht, nimm eine andere."
                    </p>
                }
            })}
        <dl class="copy-rows">{rows}</dl>
        <p class="soft">
            "Das gilt nur für dieses WLAN. Bekommt der PC eine neue Adresse, musst du sie dort neu "
            "eintragen. Android und Mac haben dieselbe Einstellung beim WLAN, Windows hat sie "
            "unter „Proxy“ als Setupskript."
        </p>
        <div class="tools">
            <Decide allowed=false label="Ausschalten" />
        </div>
    }
}

#[component]
fn Decide(allowed: bool, label: &'static str) -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let decide = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let result = app::allow_browser_way(allowed).await;
            sending.try_set(false);
            let problem = result.err();
            state
                .alert
                .set(problem.map(|error| format!("Nicht geändert. {error}")));
        });
    };
    view! {
        <button class="button" class:primary=allowed disabled=sending on:click=decide>
            {label}
        </button>
    }
}
