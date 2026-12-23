//! Den Hauptserver über ein anderes Gerät erreichen, oder anderen das ermöglichen.

use ep_web_store::app::{self, BridgeState};
use leptos::{prelude::*, task::spawn_local};

use crate::{format::count, session::use_session, state::app_state};

/// Steht über der Seite, solange dieses Gerät weiterleiten könnte, es tut oder selbst
/// über ein anderes arbeitet.
#[component]
pub fn BridgeHint() -> impl IntoView {
    let session = use_session();
    let bridge = Memo::new(move |_| session.temp_server.with(|now| now.bridge.clone()));
    move || {
        match bridge.get() {
        BridgeState::Unused | BridgeState::Declined | BridgeState::Closed => None,
        BridgeState::ThroughPc(name) => Some(view! { <ThroughPc name /> }.into_any()),
        BridgeState::Serving(devices) => Some(view! { <Serving devices /> }.into_any()),
        BridgeState::Through(name) => Some(view! { <Through name /> }.into_any()),
        BridgeState::Offered => Some(view! { <Question /> }.into_any()),
        BridgeState::Waiting => Some(
            view! {
                <div class="alert" role="status">
                    <p>
                        "Am temporären Server muss noch jemand dieses Gerät hereinlassen. Danach "
                        "erreichen andere darüber den Hauptserver."
                    </p>
                    <Decide allowed=false label="Doch nicht" />
                </div>
            }
            .into_any(),
        ),
        BridgeState::Active => Some(
            view! {
                <details class="warning">
                    <summary>"Andere Geräte dürfen dein Internet mitbenutzen."</summary>
                    <p>
                        "Sie erreichen darüber nur den Hauptserver. Lass die App offen, bis es wieder "
                        "ohne geht. Mitlesen kann dieses Gerät dabei nicht."
                    </p>
                    <Decide allowed=false label="Weiterleiten beenden" />
                </details>
            }
            .into_any(),
        ),
    }
    }
}

/// Auf der Seite „Temporärer Server“, falls es sich die Person anders überlegt.
#[component]
pub fn DeclinedBridge() -> impl IntoView {
    let session = use_session();
    let is_declined =
        Memo::new(move |_| session.temp_server.read().bridge == BridgeState::Declined);
    view! {
        <Show when=move || is_declined.get()>
            <section>
                <h2>"Dein Internet mitbenutzen lassen"</h2>
                <p>
                    "Der temporäre Server in diesem Netz erreicht den Hauptserver nicht, dieses Gerät "
                    "schon. Gerade leitet es nichts weiter."
                </p>
                <Cost />
                <div class="tools">
                    <Decide allowed=true label="Weiterleiten erlauben" />
                </div>
            </section>
        </Show>
    }
}

/// Auf der Seite „Temporärer Server“ am festgelegten PC, wenn die Person dort niemanden
/// weiterreichen möchte.
#[component]
pub fn ClosedGateway() -> impl IntoView {
    let session = use_session();
    let is_closed = Memo::new(move |_| session.temp_server.read().bridge == BridgeState::Closed);
    view! {
        <Show when=move || is_closed.get()>
            <section>
                <h2>"Geräte ohne Internet verbinden"</h2>
                <p>
                    "Geräte in diesem Netz, die selbst kein Internet haben, könnten den "
                    "Hauptserver über diesen PC erreichen. Das hast du beendet."
                </p>
                <p>
                    "Es verbraucht Datenvolumen, auch für Dateien. Achte darauf, wenn dieser PC "
                    "über ein Handy oder einen mobilen Router verbunden ist."
                </p>
                <div class="tools">
                    <Decide allowed=true label="Wieder erlauben" />
                </div>
            </section>
        </Show>
    }
}

#[component]
fn Serving(devices: u32) -> impl IntoView {
    view! {
        <details class="warning">
            <summary>
                {count(
                    devices.into(),
                    "Gerät erreicht den Hauptserver",
                    "Geräte erreichen den Hauptserver",
                )} " über diesen PC."
            </summary>
            <p>
                "Sie haben selbst kein Internet. Lass die App offen, bis es wieder ohne geht. "
                "Mitlesen kann dieser PC dabei nicht."
            </p>
            <p>
                "Das verbraucht Datenvolumen, auch für Dateien. Achte darauf, wenn dieser PC über "
                "ein Handy oder einen mobilen Router verbunden ist."
            </p>
            <Decide allowed=false label="Beenden" />
        </details>
    }
}

#[component]
fn ThroughPc(name: String) -> impl IntoView {
    view! {
        <details class="warning">
            <summary>
                "Du erreichst den Hauptserver über den PC von " {name} ". Was heißt das?"
            </summary>
            <p>
                "Dieses Gerät hat selbst kein Internet. Alles, was du tust, läuft über den PC, auch "
                "Dateien. Mitlesen kann er dabei nicht. Hat dieses Gerät wieder Internet, geht es "
                "von selbst ohne ihn weiter."
            </p>
        </details>
    }
}

#[component]
fn Question() -> impl IntoView {
    view! {
        <div class="alert" role="alert">
            <p>
                "Der temporäre Server in diesem Netz hat kein Internet, dieses Gerät schon. Dürfen "
                "andere Geräte den Hauptserver darüber erreichen?"
            </p>
            <Cost />
            <div class="tools">
                <Decide allowed=true label="Erlauben" />
                <Decide allowed=false label="Nicht erlauben" />
            </div>
        </div>
    }
}

#[component]
fn Cost() -> impl IntoView {
    view! {
        <p>
            "Das verbraucht Datenvolumen. Achte darauf, wenn du über ein Handy oder einen mobilen "
            "Router verbunden bist. Dateien gehen nicht darüber."
        </p>
    }
}

#[component]
fn Through(name: String) -> impl IntoView {
    view! {
        <details class="warning">
            <summary>
                "Du erreichst den Hauptserver über das Gerät von " {name} ". Was heißt das?"
            </summary>
            <p>
                "Deine Änderungen kommen am Hauptserver an, und er bestätigt sie endgültig. Das "
                "andere Gerät kann sie nicht lesen."
            </p>
            <p>
                "Dateien, Einstellungen und alles andere, was eine direkte Verbindung braucht, warten "
                "auf eigenes Internet."
            </p>
        </details>
    }
}

/// Ein Knopf, der das Weiterleiten erlaubt oder beendet.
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
            let result = app::allow_bridge(allowed).await;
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
