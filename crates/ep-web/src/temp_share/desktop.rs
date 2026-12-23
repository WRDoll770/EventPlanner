//! Teilen in der Desktop-App. Die App sendet selbst und liest die Dateien direkt
//! von der Festplatte. Diese Seite zeigt nur, was sie meldet.

use std::time::Duration;

use ep_sync::temp_share::{DirectAddress, Link, ShareOverview};
use ep_web_store::app::{self as desktop_app, CloseAnswer};
use leptos::{prelude::*, task::spawn_local};

use super::{
    Sharing,
    card::{Code, heading_id},
    use_sharing,
};
use crate::{browser::sleep, dialog::DialogFrame, state::app_state};

/// Bei schnellen Downloads käme sonst zu viel auf einmal.
const PAUSE: Duration = Duration::from_millis(200);

/// Übernimmt jeden neuen Stand der App, bis sich die Person abmeldet.
pub async fn watch(sharing: Sharing) {
    let mut seen = 0;
    while let Ok(overview) = desktop_app::shares(seen).await {
        let ShareOverview {
            version,
            shares,
            is_connected,
            is_broken,
            problem,
            local_address,
            direct,
            temp_server,
            online_through,
            is_detour,
            asks_to_close,
        } = overview;
        seen = version;
        sharing.shares.set(shares);
        sharing.is_connected.set(is_connected);
        if sharing.is_detour.get_untracked() != is_detour {
            sharing.is_detour.set(is_detour);
        }
        if sharing.online_through.read_untracked() != online_through {
            sharing.online_through.set(online_through);
        }
        sharing.is_broken.set(is_broken);
        sharing.problem.set(problem);
        if sharing.local_address.read_untracked() != local_address {
            sharing.local_address.set(local_address);
        }
        if sharing.direct.read_untracked() != direct {
            sharing.direct.set(direct);
        }
        if sharing.temp_server.read_untracked() != temp_server {
            sharing.temp_server.set(temp_server);
        }
        if sharing.asks_to_close.get_untracked() != asks_to_close {
            sharing.asks_to_close.set(asks_to_close);
        }
        sleep(PAUSE).await;
    }
}

/// Fragt nach, wenn die Person die App schließt, obwohl sie noch teilt.
#[component]
pub fn CloseQuestion() -> impl IntoView {
    let sharing = use_sharing();
    view! {
        <Show when=move || sharing.asks_to_close.get()>
            <CloseDialog />
        </Show>
    }
}

#[component]
fn CloseDialog() -> impl IntoView {
    let sharing = use_sharing();
    let state = app_state();
    let answer = move |answer| {
        // Das Fenster verschwindet sofort. Dabei meldet es sich noch einmal.
        if !sharing.asks_to_close.get_untracked() {
            return;
        }
        sharing.asks_to_close.set(false);
        spawn_local(async move {
            if let Err(error) = desktop_app::answer_closing(answer).await {
                state.alert.set(Some(error.to_string()));
            }
        });
    };
    let is_loading = Memo::new(move |_| sharing.shares.read().is_loading());
    view! {
        <DialogFrame title="Weiter teilen?" on_close=move |()| answer(CloseAnswer::KeepOpen)>
            <Show when=move || is_loading.get()>
                <p class="warning">
                    "Gerade lädt noch jemand. Beendest du die App, bricht der Download ab."
                </p>
            </Show>
            <p>
                "Du teilst noch Dateien. Das geht im Hintergrund weiter, bis die Zeit um ist. Danach "
                "beendet sich die App von selbst. "
                {background_hint()}
            </p>
            <div class="actions">
                // Zuerst, damit die Eingabetaste nichts beendet.
                <button
                    type="button"
                    class="button primary"
                    on:click=move |_| answer(CloseAnswer::ShareInBackground)
                >
                    "Im Hintergrund teilen"
                </button>
                <button type="button" class="button danger" on:click=move |_| answer(CloseAnswer::Quit)>
                    "App beenden"
                </button>
            </div>
        </DialogFrame>
    }
}

/// Auf welchem System die App läuft.
#[derive(Clone, Copy)]
enum System {
    Linux,
    Mac,
    Windows,
}

impl System {
    fn this() -> Self {
        let name = window().navigator().user_agent().unwrap_or_default();
        if name.contains("Linux") {
            Self::Linux
        } else if name.contains("Mac") {
            Self::Mac
        } else {
            Self::Windows
        }
    }
}

/// Wo die App danach zu finden ist, siehe `crates/ep-app/src/background.rs`.
fn background_hint() -> &'static str {
    match System::this() {
        System::Linux => "Das Fenster wird so lange klein.",
        System::Mac => {
            "Oben in der Menüleiste zeigt das ein Symbol. Darüber öffnest du das Fenster wieder."
        }
        System::Windows => {
            "Das zeigt ein Symbol neben der Uhr. Darüber öffnest du das Fenster wieder."
        }
    }
}

/// Der Code zu diesem Rechner, wenn es im lokalen Netz keinen Server gibt oder er selbst
/// der temporäre ist.
#[component]
pub fn DirectCode(link: Link) -> impl IntoView {
    let sharing = use_sharing();
    let id = format!("{}-network", heading_id(link));
    let addresses = Memo::new(move |_| {
        let direct = sharing.direct.read();
        direct.as_ref().map(|direct| direct.addresses.clone())
    });
    let was_reached = Memo::new(move |_| {
        let direct = sharing.direct.read();
        direct.as_ref().is_some_and(|direct| direct.was_reached)
    });
    // `None`, solange der Zugang noch nicht offen ist, `Some(None)` ohne Netz. Die Wahl
    // gilt, solange der Rechner in diesem Netz ist.
    let server = Memo::new(move |_| {
        let addresses = addresses.get()?;
        let chosen = sharing.direct_server.get();
        let is_chosen = |one: &&DirectAddress| Some(&one.server) == chosen.as_ref();
        let found = addresses.iter().find(is_chosen).or(addresses.first());
        Some(found.map(|one| one.server.clone()))
    });
    let code = move || {
        match server.get() {
        Some(Some(server)) => view! {
            <Code server link />
            <p class="soft">
                "Dieser Rechner schickt die Dateien direkt, ohne Umweg über das Internet. Das andere "
                "Gerät muss im selben Netz sein."
            </p>
        }
        .into_any(),
        Some(None) => view! {
            <p class="soft">
                "Dieser Rechner ist gerade in keinem Netz. Verbinde ihn mit dem WLAN oder einem "
                "Kabel, dann steht der Code hier."
            </p>
        }
        .into_any(),
        None => {
            view! { <p class="soft">"Der Code wird gerade vorbereitet …"</p> }.into_any()
        }
    }
    };
    let choice = move || {
        let addresses = addresses.get().filter(|all| all.len() > 1)?;
        let options = addresses
            .into_iter()
            .map(
                |DirectAddress {
                     server: own,
                     network,
                 }| {
                    let shown = own.trim_start_matches("http://");
                    let shown = shown.rsplit_once(':').map_or(shown, |(address, _)| address);
                    let label = format!("{network} ({shown})");
                    let is_selected = server.get().flatten().as_ref() == Some(&own);
                    view! { <option value=own selected=is_selected>{label}</option> }
                },
            )
            .collect_view();
        let on_change = move |event| sharing.direct_server.set(Some(event_target_value(&event)));
        Some(view! {
            <div class="field">
                <label for=id.clone()>"In welchem Netz sind die anderen?"</label>
                <select id=id.clone() on:change=on_change>{options}</select>
            </div>
        })
    };
    view! {
        {code}
        {choice}
        <Show when=move || server.get().flatten().is_some() && !was_reached.get()>
            <FirewallHint />
        </Show>
    }
}

/// Ob die Firewall etwas abweist, erfährt die App nicht. Der Hinweis steht deshalb
/// da, bis ein anderes Gerät durchgekommen ist.
#[component]
fn FirewallHint() -> impl IntoView {
    let firewall = match System::this() {
        System::Linux => {
            "Läuft auf diesem Rechner eine Firewall, erlaube darin eingehende Verbindungen über TCP \
             zum Anschluss, der im Link hinter dem Doppelpunkt steht."
        }
        System::Mac => {
            "Erlaube dem Event Planner eingehende Verbindungen, wenn macOS danach fragt. Später \
             geht das in den Systemeinstellungen unter „Netzwerk“, „Firewall“, „Optionen“."
        }
        System::Windows => {
            "Erlaube dem Event Planner den Zugriff, wenn die Windows-Firewall danach fragt. Später \
             geht das in der Windows-Sicherheit unter „Firewall- und Netzwerkschutz“, „Zugriff \
             von App durch Firewall zulassen“."
        }
    };
    view! {
        <details class="firewall-hint">
            <summary>"Die Seite öffnet sich auf dem anderen Gerät nicht?"</summary>
            <p>"Bisher kam hier noch kein anderes Gerät an. Vielleicht blockiert es die Firewall."</p>
            <ul>
                <li>{firewall}</li>
                <li>
                    "Prüfe, ob beide Geräte im selben WLAN sind. Gastnetze trennen Geräte oft "
                    "voneinander."
                </li>
            </ul>
        </details>
    }
}
