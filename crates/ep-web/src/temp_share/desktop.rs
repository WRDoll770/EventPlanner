//! Teilen in der Desktop-App. Die App sendet selbst und liest die Dateien direkt
//! von der Festplatte. Diese Seite zeigt nur, was sie meldet.

use std::time::Duration;

use ep_sync::temp_share::ShareOverview;
use ep_web_store::app::{self as desktop_app, CloseAnswer};
use leptos::{prelude::*, task::spawn_local};

use super::{Sharing, use_sharing};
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
            asks_to_close,
        } = overview;
        seen = version;
        sharing.shares.set(shares);
        sharing.is_connected.set(is_connected);
        sharing.is_broken.set(is_broken);
        sharing.problem.set(problem);
        if sharing.local_address.read_untracked() != local_address {
            sharing.local_address.set(local_address);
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

/// Wo die App danach zu finden ist, siehe `crates/ep-app/src/background.rs`.
fn background_hint() -> &'static str {
    let system = window().navigator().user_agent().unwrap_or_default();
    if system.contains("Linux") {
        "Das Fenster wird so lange klein."
    } else if system.contains("Mac") {
        "Oben in der Menüleiste zeigt das ein Symbol. Darüber öffnest du das Fenster wieder."
    } else {
        "Das zeigt ein Symbol neben der Uhr. Darüber öffnest du das Fenster wieder."
    }
}
