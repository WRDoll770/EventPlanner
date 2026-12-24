use ep_web_store::is_desktop_app;
use leptos::prelude::*;

use super::{card::ReceivedCard, form::ReceiveForm, use_receiving};

#[component]
pub fn ReceivePage() -> impl IntoView {
    document().set_title("Empfangen, Event Planner");
    if !is_desktop_app() {
        return view! {
            <h1>"Empfangen"</h1>
            <p class="empty">
                "Das geht nur in der Desktop-App. Im Browser öffnest du den Link einfach selbst."
            </p>
        }
        .into_any();
    }
    let receiving = use_receiving();
    let ids = Memo::new(move |_| receiving.ids());
    let is_unfinished = Memo::new(move |_| {
        let received = receiving.received.read();
        let mut files = received.iter().flat_map(|received| &received.files);
        files.any(|file| file.state.is_unfinished())
    });
    view! {
        <h1>"Empfangen"</h1>
        <p class="soft receive-intro">
            "Füge einen Link ein, den dir jemand über „Kurz teilen“ geschickt hat. Die App lädt die "
            "Dateien und prüft am Ende, ob sie genau dem Original entsprechen. Ein Konto brauchst du "
            "dafür nicht."
        </p>
        <ReceiveForm />
        <Show when=move || is_unfinished.get()>
            <p class="stay-open">
                "Bricht die Verbindung ab, lädt die App von selbst weiter, auch nach einem Neustart. "
                "Bis eine Datei fertig ist, endet ihr Name im Ordner auf „.teil“."
            </p>
        </Show>
        <ul class="shares">
            <For each=move || ids.get() key=Clone::clone let:id>
                <ReceivedCard id />
            </For>
        </ul>
    }
    .into_any()
}
