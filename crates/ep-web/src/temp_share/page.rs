use std::time::Duration;

use ep_sync::temp_share::Link;
use ep_web_store::{is_desktop_app, local_time};
use leptos::prelude::*;

use super::{
    card::{ShareCard, heading_id},
    form::ShareForm,
    local_address::LocalAddressSection,
    use_sharing,
};
use crate::{
    access::Locked,
    form::focus,
    session::{Connection, use_session},
};

/// So oft prüft die Seite, ob etwas abgelaufen ist.
const TICK: Duration = Duration::from_secs(2);

#[component]
pub fn SharePage() -> impl IntoView {
    document().set_title("Kurz teilen, Event Planner");
    let session = use_session();
    let sharing = use_sharing();
    let now = RwSignal::new(local_time());
    if let Ok(timer) = set_interval_with_handle(move || now.set(local_time()), TICK) {
        on_cleanup(move || timer.clear());
    }
    // Was noch auf die Antwort des Servers wartet, zeigt das Formular.
    let links = Memo::new(move |_| sharing.shares.read().answered());
    let shows_form = RwSignal::new(false);
    Effect::new(move || {
        // Setzen baut das Formular neu auf, dann wären seine Eingaben weg.
        if links.read().is_empty() && !shows_form.get_untracked() {
            shows_form.set(true);
        }
    });
    let obstacle = Memo::new(move |_| obstacle(session.connection.get(), session.may_share.get()));
    let waits_for = Memo::new(move |_| {
        // Ohne Hauptserver reicht auch ein temporärer.
        let is_needed = obstacle.get().is_none() && sharing.temp_server.read().is_none();
        waits_for(session.connection.get()).filter(|_| is_needed)
    });
    // Bricht die Verbindung kurz ab, bleiben angefangene Eingaben stehen.
    let shows_settings = Memo::new(move |was_shown: Option<&bool>| {
        session.is_admin.get()
            && (session.connection.get() == Connection::Online || was_shown == Some(&true))
    });
    let is_interrupted =
        Memo::new(move |_| sharing.is_broken.get() && sharing.shares.read().needs_server());
    let on_shared = move |link: Link| {
        shows_form.set(false);
        // Erst nach dem Umbau der Seite, denn das Formular verschwindet gerade.
        request_animation_frame(move || focus(&heading_id(link)));
    };
    view! {
        <div class="head">
            <h1>"Kurz teilen"</h1>
            <Show when=move || !shows_form.get() && obstacle.get().is_none()>
                <button class="button primary" on:click=move |_| shows_form.set(true)>
                    "Weitere Dateien teilen"
                </button>
            </Show>
        </div>
        <p class="soft">
            "Andere scannen den Code und laden die Dateien direkt von diesem Gerät, auch ohne Konto. "
            "Auf dem Server bleibt nichts liegen."
        </p>
        <Show when=move || is_interrupted.get()>
            <div class="alert" role="alert">
                <p>
                    {move || if sharing.temp_server.read().is_some() {
                        "Der Hauptserver ist gerade nicht erreichbar. Teilen geht solange über den \
                         temporären Server, aber nur hier im Netz. "
                    } else {
                        "Die Verbindung zum Server fehlt gerade. Sie wird von selbst wieder aufgebaut, \
                         danach gelten dieselben Links weiter. "
                    }}
                    {move || {
                        (sharing.direct.read().is_some() && sharing.temp_server.read().is_none())
                            .then_some("Der Code „Hier im Netz“ geht solange weiter. ")
                    }}
                    {sharing.problem}
                </p>
            </div>
        </Show>
        {move || {
            shows_form
                .get()
                .then(|| match obstacle.get() {
                    Some(text) => view! { <Locked text /> }.into_any(),
                    None => {
                        let on_cancel = (!links.read_untracked().is_empty())
                            .then(|| Callback::new(move |()| shows_form.set(false)));
                        view! { <ShareForm waits_for on_shared on_cancel /> }.into_any()
                    }
                })
        }}
        <Show when=move || !links.read().is_empty()>
            {if is_desktop_app() {
                view! {
                    <p class="stay-open">
                        <b>"Du kannst das Fenster schließen, das Teilen geht im Hintergrund weiter."</b>
                        " Solange jemand lädt, schläft der Rechner nicht von selbst ein."
                    </p>
                }
                    .into_any()
            } else {
                view! {
                    <p class="stay-open">
                        <b>"Lass diese Seite offen, solange andere laden."</b>
                        " Schließt du sie oder schläft das Gerät ein, bricht die Übertragung ab. Auf dem "
                        "Handy muss auch der Bildschirm an bleiben."
                    </p>
                }
                    .into_any()
            }}
        </Show>
        <ul class="shares">
            <For each=move || links.get() key=|link| *link let:link>
                <ShareCard link now />
            </For>
        </ul>
        <Show when=move || shows_settings.get()>
            <LocalAddressSection />
        </Show>
    }
}

/// Warum sich gerade nichts Neues teilen lässt.
fn obstacle(connection: Connection, may_share: bool) -> Option<&'static str> {
    match connection {
        Connection::NoServer => Some(
            "Zum Teilen braucht es einen Server, der die Dateien weiterreicht. Hier gibt es keinen.",
        ),
        Connection::Expired => Some("Bitte melde dich neu an."),
        _ if !may_share => Some("Dir fehlt das Recht „Kurz teilen“. Ein Admin kann es dir geben."),
        _ => None,
    }
}

/// Was nur vorübergehend fehlt. Das Formular bleibt so lange stehen.
fn waits_for(connection: Connection) -> Option<&'static str> {
    match connection {
        Connection::Connecting => Some("Die Verbindung zum Server wird gerade aufgebaut."),
        Connection::Offline => Some(
            "Du bist offline. Der Server reicht die Dateien weiter, darum geht Teilen nur mit \
             Verbindung.",
        ),
        // Das Teilen läuft unabhängig vom Abgleich.
        _ => None,
    }
}
