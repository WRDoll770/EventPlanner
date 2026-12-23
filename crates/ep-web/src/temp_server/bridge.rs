//! Den Hauptserver über ein anderes Gerät erreichen, oder anderen das ermöglichen.

use ep_core::LARGEST_BRIDGED_FILE;
use ep_web_store::app::{self, BridgeState, CarriedShare};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    format::{count, file_size},
    session::{megabytes_limit, use_session},
    state::app_state,
};

/// Steht über der Seite, solange dieses Gerät weiterleiten könnte, es tut oder selbst
/// über ein anderes arbeitet.
#[component]
pub fn BridgeHint() -> impl IntoView {
    let session = use_session();
    let bridge = Memo::new(move |_| session.temp_server.with(|now| now.bridge.clone()));
    let hint = move || {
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
                    <CarriedList />
                    <Decide allowed=false label="Weiterleiten beenden" />
                </details>
            }
            .into_any(),
        ),
    }
    };
    view! {
        <ShareQuestions />
        {hint}
    }
}

/// Fragt für jeden Tempshare einzeln, ob er über dieses Gerät online gehen darf.
#[component]
fn ShareQuestions() -> impl IntoView {
    let session = use_session();
    let open = Memo::new(move |_| {
        let temp_server = session.temp_server.read();
        let shares = temp_server.carried.shares.iter();
        shares
            .filter(|share| share.allowed.is_none())
            .cloned()
            .collect::<Vec<_>>()
    });
    view! {
        <For each=move || open.get() key=|share| (share.id.clone(), share.files, share.size) let:share>
            <div class="alert" role="alert">
                <p>
                    <b>{share.name.clone()}</b>
                    {format!(
                        " möchte {} mit zusammen {} über dein Internet teilen.",
                        files(&share),
                        file_size(share.size),
                    )}
                </p>
                <p>
                    "So viel Datenvolumen verbraucht jeder, der alles lädt. Änderungen an Projekten "
                    "gehen vor. Lesen kann dieses Gerät die Dateien nicht."
                </p>
                <div class="tools">
                    <DecideShare share=share.clone() allowed=true label="Teilen erlauben" />
                    <DecideShare share=share.clone() allowed=false label="Ablehnen" />
                </div>
            </div>
        </For>
    }
}

/// Was gerade über dieses Gerät geteilt wird und wie viel das schon war.
#[component]
fn CarriedList() -> impl IntoView {
    let session = use_session();
    let allowed = Memo::new(move |_| {
        let temp_server = session.temp_server.read();
        let shares = temp_server.carried.shares.iter();
        shares
            .filter(|share| share.allowed == Some(true))
            .cloned()
            .collect::<Vec<_>>()
    });
    let bytes = Memo::new(move |_| session.temp_server.read().carried.bytes);
    view! {
        <Show when=move || !allowed.read().is_empty()>
            <p>"Darüber werden gerade geteilt:"</p>
            <ul class="rows">
                <For each=move || allowed.get() key=|share| (share.id.clone(), share.files, share.size) let:share>
                    <li class="row">
                        <div class="row-text">
                            <b>{share.name.clone()}</b>
                            <span>{format!("{}, {}", files(&share), file_size(share.size))}</span>
                        </div>
                        <DecideShare share=share.clone() allowed=false label="Teilen beenden" />
                    </li>
                </For>
            </ul>
        </Show>
        <Show when=move || { bytes.get() > 0 }>
            <p>"Für Dateien bisher übertragen: " {move || file_size(bytes.get())}</p>
        </Show>
    }
}

fn files(share: &CarriedShare) -> String {
    count(i64::from(share.files), "Datei", "Dateien")
}

#[component]
fn DecideShare(share: CarriedShare, allowed: bool, label: &'static str) -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let decide = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        let share = share.clone();
        spawn_local(async move {
            let result = app::allow_share(&share, allowed).await;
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
            "Router verbunden bist. Auch Dateien aus Projekten, Chat und GDTF-Ablage bis "
            {megabytes_limit(LARGEST_BRIDGED_FILE)}
            " gehen darüber. Kurz geteilte Dateien nur, wenn du jedes Mal zustimmst."
        </p>
    }
}

#[component]
fn Through(name: String) -> impl IntoView {
    let session = use_session();
    let files = move || match session.file_limit.get() {
        Some(limit) => format!(
            "Dateien aus Projekten, Chat und GDTF-Ablage gehen bis {} darüber, größere warten.",
            megabytes_limit(limit)
        ),
        None => "Dateien aus Projekten, Chat und GDTF-Ablage warten.".to_owned(),
    };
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
                {files}
                " Unter „Kurz teilen“ kannst du Dateien darüber online anbieten, wenn die andere "
                "Person zustimmt. Alles andere, zum Beispiel Einstellungen, wartet auf eigenes "
                "Internet."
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
