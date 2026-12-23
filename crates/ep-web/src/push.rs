//! Benachrichtigungen, auch wenn die Website geschlossen ist. Ein Dienst des Browsers
//! weckt dafür das Gerät, `sw.js` zeigt dann „Neue Nachricht“.

use ep_web_store::is_desktop_app;
use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{PushManager, PushSubscription, PushSubscriptionOptionsInit};

use crate::{
    api::{
        ApiError,
        push::{self, Saved},
    },
    notification::{Permission, has, service_worker},
    push_test::PushTest,
    session::{Connection, Session, use_session},
    state::app_state,
};

const NO_SERVICE: &str = "Der Browser hat keinen Dienst dafür erreicht. Manche Browser schalten ihn \
                          ab, und ohne Internet geht es nicht.";

const NOT_ALLOWED: &str = "Ohne deine Erlaubnis geht es nicht. Tippe noch einmal auf den Knopf und \
                           dann auf „Erlauben“.";

/// Wie es in diesem Browser steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    On,
    Off,
    /// Ein Admin hat es für alle abgeschaltet.
    Forbidden,
}

/// Bringt Browser und Server beim Öffnen der Seite wieder zusammen. Der Browser kann
/// seine Adresse beim Dienst inzwischen gewechselt haben.
pub fn start(session: Session) {
    if is_desktop_app() {
        return;
    }
    let is_online = Memo::new(move |_| session.connection.get() == Connection::Online);
    Effect::new(move |is_done: Option<bool>| {
        let is_done = is_done == Some(true);
        if is_online.get() && !is_done {
            spawn_local(async {
                // Scheitert es, klappt es beim nächsten Öffnen.
                let _ = current().await;
            });
        }
        is_done || is_online.get()
    });
}

/// Fragt den Server und gleicht den Browser damit ab.
async fn current() -> Result<Status, String> {
    let saved = push::load().await.map_err(|error| error.text())?;
    let Some(manager) = manager().await else {
        return Ok(Status::Off);
    };
    let here = subscription(&manager).await;
    let is_granted = Permission::current() == Permission::Granted;
    match (&saved.endpoint, &here) {
        (Some(there), Some(here)) if *there == here.endpoint() => Ok(Status::On),
        (Some(_), _) if is_granted => {
            subscribe(&manager, &saved).await?;
            Ok(Status::On)
        }
        (Some(_), _) => {
            push::unsubscribe().await.map_err(|error| error.text())?;
            Ok(Status::Off)
        }
        (None, here) => {
            // Zum Beispiel nach dem Abmelden oder wenn ein Admin es abgeschaltet hat.
            if let Some(here) = here {
                forget(here).await;
            }
            Ok(if saved.allowed {
                Status::Off
            } else {
                Status::Forbidden
            })
        }
    }
}

async fn manager() -> Option<PushManager> {
    if !has(&window(), "PushManager") {
        return None;
    }
    service_worker().await?.push_manager().ok()
}

async fn subscription(manager: &PushManager) -> Option<PushSubscription> {
    let found = JsFuture::from(manager.get_subscription().ok()?)
        .await
        .ok()?;
    (!found.is_null()).then(|| found.unchecked_into())
}

async fn forget(subscription: &PushSubscription) {
    if let Ok(done) = subscription.unsubscribe() {
        let _ = JsFuture::from(done).await;
    }
}

/// Meldet den Browser beim Dienst an und nennt dem Server die Adresse.
async fn subscribe(manager: &PushManager, saved: &Saved) -> Result<(), String> {
    let key = saved.key.as_deref();
    let key = key.ok_or_else(|| ApiError::Unreachable.text())?;
    // Die alte Anmeldung kann zu einem anderen Schlüssel gehören.
    if let Some(old) = subscription(manager).await {
        forget(&old).await;
    }
    let options = PushSubscriptionOptionsInit::new();
    // Ohne das Versprechen, jedes Mal etwas zu zeigen, lehnen Browser ab.
    options.set_user_visible_only(true);
    options.set_application_server_key(&key.into());
    let no_service = |_: JsValue| NO_SERVICE.to_owned();
    let answer = manager
        .subscribe_with_options(&options)
        .map_err(no_service)?;
    let subscription: PushSubscription = JsFuture::from(answer)
        .await
        .map_err(no_service)?
        .unchecked_into();
    if let Err(error) = push::subscribe(&subscription.endpoint()).await {
        forget(&subscription).await;
        return Err(error.text());
    }
    Ok(())
}

/// Fragt zuerst die Person, falls das noch aussteht. Safari erlaubt die Frage nur
/// direkt nach dem Tippen, davor darf also keine Anfrage an den Server stehen.
async fn turn_on(permission: RwSignal<Permission>) -> Result<Status, String> {
    if Permission::current() == Permission::NotAsked {
        let answer = Permission::request().await;
        permission.try_set(answer);
        if answer != Permission::Granted {
            return Err(NOT_ALLOWED.to_owned());
        }
    }
    let saved = push::load().await.map_err(|error| error.text())?;
    if !saved.allowed {
        return Ok(Status::Forbidden);
    }
    let manager = manager().await.ok_or(NO_SERVICE)?;
    subscribe(&manager, &saved).await?;
    Ok(Status::On)
}

async fn turn_off() -> Result<Status, String> {
    push::unsubscribe().await.map_err(|error| error.text())?;
    if let Some(manager) = manager().await
        && let Some(here) = subscription(&manager).await
    {
        forget(&here).await;
    }
    Ok(Status::Off)
}

async fn allow(allowed: bool) -> Result<Status, String> {
    push::allow(allowed).await.map_err(|error| error.text())?;
    current().await
}

/// Schalter für diesen Browser und für Admins der für den ganzen Server.
///
/// Auf iPhone und iPad ist es der einzige Schalter für Benachrichtigungen. Dort hält
/// das Gerät die Seite an, sobald sie nicht mehr zu sehen ist.
#[component]
pub fn PushSwitch(
    /// Was die Person dem Browser schon erlaubt hat.
    permission: RwSignal<Permission>,
) -> impl IntoView {
    let is_only_switch = is_iphone_or_ipad();
    let (state, session) = (app_state(), use_session());
    // `None`, solange der Server noch nicht geantwortet hat.
    let status = RwSignal::new(None::<Status>);
    let problem = RwSignal::new(None::<String>);
    let is_busy = RwSignal::new(false);
    let run = move |work: LocalFuture, done: &'static str| {
        if is_busy.get_untracked() {
            return;
        }
        is_busy.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = work.await;
            // Die Seite kann inzwischen zu sein.
            is_busy.try_set(false);
            match result {
                Ok(new) => {
                    status.try_set(Some(new));
                    if !done.is_empty() {
                        state.notify(done);
                    }
                }
                Err(text) => {
                    problem.try_set(Some(text));
                }
            }
        });
    };
    let is_online = Memo::new(move |_| session.connection.get() == Connection::Online);
    Effect::new(move || {
        if is_online.get() {
            run(Box::pin(current()), "");
        }
    });
    let is_off = move || is_busy.get() || !is_online.get();
    let turn_on = move |_| {
        run(
            Box::pin(turn_on(permission)),
            "Eingeschaltet. Neues kommt hier jetzt auch bei geschlossener Website an.",
        );
    };
    let turn_off = move |_| run(Box::pin(turn_off()), "Ausgeschaltet.");
    let content = move || {
        match status.get()? {
        Status::Off if is_only_switch => Some(
            view! {
                <p>
                    "Lass dich über neue Nachrichten benachrichtigen, auch wenn der Event Planner zu ist. "
                    "Dafür weckt ein Dienst von Apple dieses Gerät. Er sieht, wann hier etwas ankommt, "
                    "aber nicht, von wem oder was darin steht. Es erscheint nur „Neue Nachricht“. Ohne "
                    "Internet geht es nicht."
                </p>
                <button class="button" disabled=is_off on:click=turn_on>
                    "Benachrichtigungen einschalten"
                </button>
            }
            .into_any(),
        ),
        Status::Off => Some(
            view! {
                <p>
                    "Dann weckt ein Dienst dieses Gerät. Je nach Browser kommt er von Google, Apple, "
                    "Mozilla oder Microsoft. Er sieht, wann hier etwas ankommt, aber nicht, von wem "
                    "oder was darin steht. Es erscheint nur „Neue Nachricht“. Ohne Internet geht es "
                    "nicht, dann meldet sich nur die geöffnete Website."
                </p>
                <button class="button" disabled=is_off on:click=turn_on>
                    "Auch bei geschlossener Website benachrichtigen"
                </button>
            }
            .into_any(),
        ),
        Status::On => Some(
            view! {
                <p>
                    "Ist auf diesem Gerät an, solange es Internet hat und du angemeldet bist. Öffnest du "
                    "den Event Planner 14 Tage lang nicht, musst du dich neu anmelden und es wieder "
                    "einschalten."
                </p>
                <button class="button" disabled=is_off on:click=turn_off>"Ausschalten"</button>
            }
            .into_any(),
        ),
        Status::Forbidden => Some(
            view! { <p>"Das hat ein Admin für diesen Server abgeschaltet."</p> }.into_any(),
        ),
    }
    };
    let for_admins = move || {
        let is_allowed = status.get()? != Status::Forbidden;
        session.is_admin.get().then(|| {
            let (text, label, done) = if is_allowed {
                (
                    "Schaltest du es für alle ab, schickt der Server sofort niemandem mehr etwas über \
                     diese Dienste. Danach muss es jede Person selbst wieder einschalten.",
                    "Für alle abschalten",
                    "Für alle abgeschaltet.",
                )
            } else {
                (
                    "Erlaubst du es, kann es jede Person für sich einschalten.",
                    "Für diesen Server erlauben",
                    "Erlaubt. Jetzt kann es jede Person für sich einschalten.",
                )
            };
            let switch = move |_| run(Box::pin(allow(!is_allowed)), done);
            view! {
                <details>
                    <summary>"Für den ganzen Server"</summary>
                    <p>{text}</p>
                    <button class="button" disabled=is_off on:click=switch>{label}</button>
                </details>
            }
        })
    };
    let is_visible = move || status.read().is_some() || problem.read().is_some();
    let (label, title) = if is_only_switch {
        ("Benachrichtigungen", "Benachrichtigungen")
    } else {
        (
            "Benachrichtigungen bei geschlossener Website",
            "Bei geschlossener Website",
        )
    };
    let is_on = Memo::new(move |_| status.get() == Some(Status::On));
    let forget = move |()| status.set(Some(Status::Off));
    view! {
        <Show when=move || is_only_switch && !is_visible() && !is_online.get()>
            <p class="soft">"Benachrichtigungen einschalten geht nur mit Verbindung zum Server."</p>
        </Show>
        <Show when=is_visible>
            <section class="push" aria-label=label>
                <h2>{title}</h2>
                {content}
                <PushTest is_on is_off=Signal::derive(is_off) on_forgotten=forget />
                {move || problem.get().map(|text| view! { <p role="alert">{text}</p> })}
                {for_admins}
            </section>
        </Show>
    }
}

type LocalFuture = std::pin::Pin<Box<dyn Future<Output = Result<Status, String>>>>;

/// Läuft die Seite in einem eigenen Fenster, zum Beispiel vom Home-Bildschirm aus?
pub fn is_installed() -> bool {
    let query = window().match_media("(display-mode: standalone)");
    query.is_ok_and(|query| query.is_some_and(|query| query.matches()))
}

/// Auf iPhone und iPad gibt es Benachrichtigungen nur für Seiten auf dem
/// Home-Bildschirm.
pub fn is_iphone_or_ipad() -> bool {
    let navigator = window().navigator();
    let system = navigator.user_agent().unwrap_or_default();
    // Ein iPad gibt sich als Mac aus. Macs haben keinen Bildschirm zum Berühren.
    ["iPhone", "iPad"].iter().any(|name| system.contains(name))
        || system.contains("Macintosh") && navigator.max_touch_points() > 1
}
