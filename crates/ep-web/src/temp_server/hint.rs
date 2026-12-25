use ep_web_store::app::{self, BridgeState, TempServerState};
use leptos::{prelude::*, task::spawn_local};

use super::{open_requests, place_text};
use crate::{format::count, route::Route, session::use_session, state::app_state};

/// Steht unten im Bild, solange der temporäre Server im Spiel ist.
#[component]
pub fn TempServerHint(#[prop(into)] route: Signal<Route>) -> impl IntoView {
    let session = use_session();
    let state = Memo::new(move |_| {
        let temp_server = session.temp_server.get();
        let state = temp_server.state.clone();
        // Mit dem Hauptserver ist nichts davon wichtig.
        let is_failed = matches!(state, TempServerState::Failed(_));
        let connection = session.connection.get();
        let is_used = is_failed || place_text(connection, &temp_server).is_some();
        // Was über ein anderes Gerät geht, erklärt schon der Hinweis dazu.
        let is_explained = state == TempServerState::Connected
            && matches!(temp_server.bridge, BridgeState::Through(_));
        if is_used && !is_explained {
            state
        } else {
            TempServerState::Unused
        }
    });
    move || match state.get() {
        TempServerState::Unused | TempServerState::Searching => None,
        TempServerState::Hosting => Some(view! { <Requests route /> }.into_any()),
        TempServerState::Waiting => Some(
            view! {
                <div class="alert" role="status">
                    <p>
                        "Der temporäre Server ist gefunden. Jemand muss dich dort noch "
                        "hereinlassen. Bis dahin arbeitest du allein weiter."
                    </p>
                </div>
            }
            .into_any(),
        ),
        TempServerState::Connected => Some(view! { <Meaning /> }.into_any()),
        TempServerState::Refused(reason) => Some(view! { <Refused reason /> }.into_any()),
        TempServerState::Failed(reason) => Some(
            view! {
                <div class="alert" role="alert">
                    <p>
                        "Der temporäre Server klappt gerade nicht. " {sentence(&reason)}
                        " Die App versucht es weiter."
                    </p>
                </div>
            }
            .into_any(),
        ),
    }
}

fn sentence(reason: &str) -> String {
    format!("{}.", reason.trim_end_matches('.'))
}

/// Am PC: Wer möchte herein?
#[component]
fn Requests(route: Signal<Route>) -> impl IntoView {
    let session = use_session();
    // Auf der Seite selbst stehen sie schon oben.
    let requests = Memo::new(move |_| match route.get() {
        Route::TempServer => 0,
        _ => session.temp_server.with(open_requests),
    });
    move || {
        let requests = i64::try_from(requests.get()).unwrap_or(i64::MAX);
        (requests > 0).then(|| {
            view! {
                <div class="alert" role="alert">
                    <p>
                        {count(requests, "Gerät möchte", "Geräte möchten")}
                        " auf diesen PC zugreifen."
                    </p>
                    <a class="button" href=Route::TempServer.to_string()>"Ansehen"</a>
                </div>
            }
        })
    }
}

/// Sagt, was gerade geht und was auf den Hauptserver wartet.
#[component]
fn Meaning() -> impl IntoView {
    let session = use_session();
    // Ein PC mit einer älteren App gibt den Chat oder Material und Wiki nicht weiter.
    let has_chat = Memo::new(move |_| !session.temp_server.read().chats.is_empty());
    let has_material_and_wiki =
        Memo::new(move |_| session.temp_server.read().has_material_and_wiki);
    let has_direct_messages =
        Memo::new(move |_| !session.temp_server.read().direct_messages.is_empty());
    let has_files = Memo::new(move |_| !session.temp_server.read().files.is_empty());
    let has_new_files = Memo::new(move |_| !session.temp_server.read().new_files.is_empty());
    let has_chat_files = Memo::new(move |_| !session.temp_server.read().chat_files.is_empty());
    let has_direct_files = Memo::new(move |_| !session.temp_server.read().direct_files.is_empty());
    let has_libraries = Memo::new(move |_| session.has_libraries_at_pc());
    let shared = move || {
        if has_libraries.get() {
            "Was du in den Projekten, im Material, im Wiki, in der GDTF-Ablage und bei den \
             Plugins änderst und im Chat der Projekte schreibst, sehen die anderen Geräte in \
             diesem Netz sofort. Bei den Projekten gilt das nur für die, die ein Admin dafür \
             ausgewählt hat. "
        } else if has_material_and_wiki.get() {
            "Was du in den Projekten, im Material und im Wiki änderst und im Chat der Projekte \
             schreibst, sehen die anderen Geräte in diesem Netz sofort. Bei den Projekten gilt \
             das nur für die, die ein Admin dafür ausgewählt hat. "
        } else if has_chat.get() {
            "Was du in den Projekten änderst und in ihrem Chat schreibst, sehen die anderen \
             Geräte in diesem Netz sofort. Das gilt für die Projekte, die ein Admin dafür \
             ausgewählt hat. "
        } else {
            "Was du in den Projekten änderst, die ein Admin dafür ausgewählt hat, sehen die \
             anderen Geräte in diesem Netz sofort. "
        }
    };
    let direct = move || {
        if has_direct_files.get() {
            "Direktnachrichten kommen auch an, auch mit Dateien und Sprachnachrichten. Sie sind so \
             verschlüsselt, dass der PC sie nicht lesen kann. Die Dateien darin öffnet hier nur, \
             wer Dateien herunterladen darf. Unter jeder Nachricht steht, wenn sie erst über den \
             Hauptserver ankommt. "
        } else if has_direct_messages.get() {
            "Direktnachrichten kommen auch an und sind so verschlüsselt, dass der PC sie nicht \
             lesen kann. Unter jeder Nachricht steht, wenn sie erst über den Hauptserver \
             ankommt. "
        } else {
            ""
        }
    };
    let files = move || {
        if has_chat_files.get() {
            "Auch Dateien aus diesen Projekten gehen über den PC, alte und neue, ebenso neue \
             Dateien und Sprachnachrichten in ihrem Chat. Die anderen sehen sie, sobald er sie \
             ganz hat. "
        } else if has_new_files.get() {
            "Auch Dateien aus diesen Projekten gehen über den PC, alte und neue. Eine neue Datei \
             sehen die anderen, sobald er sie ganz hat. "
        } else if has_files.get() {
            "Dateien aus diesen Projekten kannst du ansehen und herunterladen, sie kommen von \
             dem PC. "
        } else {
            ""
        }
    };
    let kept = move || {
        if has_libraries.get() && has_direct_files.get() {
            "Andere Projekte und Entscheidungen zu Konflikten bleiben bis dahin auf diesem \
             Rechner. Ältere Dateien im Chat, in der GDTF-Ablage und bei den Plugins gibt es erst \
             wieder vom Hauptserver."
        } else if has_libraries.get() {
            "Andere Projekte und Entscheidungen zu Konflikten bleiben bis dahin auf diesem \
             Rechner, auch Direktnachrichten mit Dateien. Ältere Dateien im Chat, in der \
             GDTF-Ablage und bei den Plugins gibt es erst wieder vom Hauptserver."
        } else if has_chat_files.get() && has_direct_files.get() {
            "Andere Projekte, GDTF-Ablage, Plugins und Entscheidungen zu Konflikten bleiben bis \
             dahin auf diesem Rechner. Ältere Dateien im Chat gibt es erst wieder vom \
             Hauptserver."
        } else if has_chat_files.get() {
            "Andere Projekte, GDTF-Ablage, Plugins und Entscheidungen zu Konflikten bleiben bis \
             dahin auf diesem Rechner, auch Direktnachrichten mit Dateien. Ältere Dateien im \
             Chat gibt es erst wieder vom Hauptserver."
        } else if has_new_files.get() {
            "Andere Projekte, GDTF-Ablage, Plugins und Entscheidungen zu Konflikten bleiben bis \
             dahin auf diesem Rechner, auch Dateien und Sprachnachrichten im Chat und \
             Direktnachrichten mit Dateien."
        } else if has_files.get() {
            "Neue Dateien, andere Projekte, GDTF-Ablage, Plugins und Entscheidungen zu Konflikten \
             bleiben bis dahin auf diesem Rechner, auch Dateien und Sprachnachrichten im Chat \
             und Direktnachrichten mit Dateien."
        } else if has_direct_messages.get() {
            "Andere Projekte, Dateien, GDTF-Ablage, Plugins und Entscheidungen zu Konflikten \
             bleiben bis dahin auf diesem Rechner, auch Dateien und Sprachnachrichten im Chat \
             und Direktnachrichten mit Dateien."
        } else if has_material_and_wiki.get() {
            "Andere Projekte, Direktnachrichten, Dateien, GDTF-Ablage, Plugins und Entscheidungen \
             zu Konflikten bleiben bis dahin auf diesem Rechner, auch Dateien und \
             Sprachnachrichten im Chat."
        } else if has_chat.get() {
            "Andere Projekte, Direktnachrichten, Dateien, Wiki, Material und Entscheidungen zu \
             Konflikten bleiben bis dahin auf diesem Rechner, auch Dateien und Sprachnachrichten \
             im Chat."
        } else {
            "Andere Projekte, Dateien, Chat, Wiki, Material und Entscheidungen zu Konflikten \
             bleiben bis dahin auf diesem Rechner."
        }
    };
    let is_pc_full = Memo::new(move |_| session.temp_server.read().is_pc_full);
    view! {
        <Show when=move || is_pc_full.get()>
            <p class="warning" role="status">
                "Auf dem PC, der gerade einspringt, ist kein Platz mehr. Neue Dateien und \
                 Nachrichten mit Dateien warten auf diesem Rechner, bis dort wieder Platz ist \
                 oder der Hauptserver zurück ist."
            </p>
        </Show>
        <details class="warning">
            <summary>"Du arbeitest über den temporären Server. Was heißt das?"</summary>
            <p>
                "Der Hauptserver ist gerade nicht erreichbar. " {shared} {files} {direct}
                "Endgültig bestätigt es erst der Hauptserver, sobald er zurück ist."
            </p>
            <p>{kept}</p>
        </details>
    }
}

#[component]
fn Refused(reason: String) -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let ask = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let result = app::ask_temp_server().await;
            sending.try_set(false);
            if let Err(error) = result {
                state.alert.set(Some(format!("Nicht angefragt. {error}")));
            }
        });
    };
    view! {
        <div class="alert" role="alert">
            <p>
                "Du kommst gerade nicht auf den temporären Server. " {sentence(&reason)}
                " Du kannst allein weiterarbeiten, es geht nichts verloren."
            </p>
            <button class="button" disabled=sending on:click=ask>"Noch einmal anfragen"</button>
        </div>
    }
}
