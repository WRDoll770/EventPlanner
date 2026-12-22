//! App-Passwörter, mit denen Kalender-Apps die Projekte zeigen.

use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::{
        ApiError,
        app_passwords::{self, AppPassword, NewLogin},
    },
    browser::copy,
    dialog::DialogFrame,
    form::{Field, focus},
    labels::time_text,
    state::app_state,
};

/// Ein gerade angelegtes App-Passwort mit seiner Bezeichnung.
///
/// Der Server zeigt es nie wieder. Deshalb liegt es bei der Seite und bleibt
/// auch stehen, wenn die Verbindung abbricht.
pub type FreshLogin = RwSignal<Option<(String, NewLogin)>>;

#[derive(Clone, Copy)]
struct Access {
    list: RwSignal<Option<Vec<AppPassword>>>,
    problem: RwSignal<Option<String>>,
    asks_to_revoke: RwSignal<Option<AppPassword>>,
    fresh: FreshLogin,
}

impl Access {
    async fn load(self) {
        // Die Seite kann inzwischen zu sein.
        match app_passwords::list().await {
            Ok(list) => {
                self.problem.try_set(None);
                self.list.try_set(Some(list));
            }
            Err(error) => {
                self.problem.try_set(Some(error.text()));
            }
        }
    }
}

const LABEL: &str = "app-password-label";

#[component]
pub fn CalendarSection(fresh: FreshLogin) -> impl IntoView {
    let access = Access {
        list: RwSignal::new(None),
        problem: RwSignal::new(None),
        asks_to_revoke: RwSignal::new(None),
        fresh,
    };
    spawn_local(access.load());
    view! {
        <section class="account-section">
            <h2>"Projekte im Kalender"</h2>
            <p class="soft">
                "Deine Kalender-App zeigt die Projekte als Termine. Ändern lassen sie sich nur "
                "hier. Leg für jedes Gerät ein eigenes App-Passwort an. Es öffnet nur den "
                "Kalender."
            </p>
            {move || {
                access
                    .problem
                    .get()
                    .map(|text| {
                        view! {
                            <div class="alert" role="alert">
                                <p>{text}</p>
                                <button class="button" on:click=move |_| spawn_local(access.load())>
                                    "Noch einmal versuchen"
                                </button>
                            </div>
                        }
                    })
            }}
            {move || match access.list.get() {
                None if access.problem.read().is_some() => None,
                None => Some(view! { <p class="soft">"Wird geladen …"</p> }.into_any()),
                Some(list) if list.is_empty() => {
                    Some(view! { <p class="empty">"Noch gibt es kein App-Passwort."</p> }.into_any())
                }
                Some(list) => {
                    let rows = list
                        .into_iter()
                        .map(|password| view! { <PasswordRow password access /> })
                        .collect_view();
                    Some(view! { <ul class="rows">{rows}</ul> }.into_any())
                }
            }}
            <CreateForm access />
            {move || {
                access
                    .asks_to_revoke
                    .get()
                    .map(|password| view! { <RevokeDialog password access /> })
            }}
        </section>
    }
}

#[component]
fn PasswordRow(password: AppPassword, access: Access) -> impl IntoView {
    let revoke_label = format!("Widerrufen: {}", password.label);
    let details = format!(
        "Angelegt am {}, Benutzername {}",
        time_text(password.created_at),
        password.user
    );
    view! {
        <li class="row">
            <span class="row-text">
                <b>{password.label.clone()}</b>
                <span>{details}</span>
            </span>
            <button
                class="button"
                aria-label=revoke_label
                on:click=move |_| access.asks_to_revoke.set(Some(password.clone()))
            >
                "Widerrufen"
            </button>
        </li>
    }
}

/// Ohne Antwort weiß niemand, ob der Server das App-Passwort noch angelegt hat.
fn failure_text(error: &ApiError) -> String {
    match error {
        ApiError::Unreachable => "Der Server hat nicht geantwortet. Steht das App-Passwort \
                                  trotzdem in der Liste, dann widerruf es und leg ein neues an."
            .to_owned(),
        _ => format!("Nicht angelegt. {}", error.text()),
    }
}

#[component]
fn CreateForm(access: Access) -> impl IntoView {
    let label = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        problem.set(None);
        sending.set(true);
        spawn_local(async move {
            let name = label.get_untracked().trim().to_owned();
            let result = app_passwords::create(&name).await;
            sending.try_set(false);
            match result {
                Ok(login) => {
                    label.try_set(String::new());
                    access.fresh.try_set(Some((name, login)));
                }
                Err(error) => {
                    problem.try_set(Some(failure_text(&error)));
                    focus(LABEL);
                }
            }
            // Auch nach einem Fehler: Ging nur die Antwort verloren, steht hier
            // ein Eintrag, dessen Passwort niemand kennt.
            access.load().await;
        });
    };
    view! {
        <form novalidate on:submit=on_submit>
            <Field id=LABEL label="Für welches Gerät? Zum Beispiel „Handy“" error=no_error>
                <input id=LABEL autocomplete="off" maxlength="64" bind:value=label />
            </Field>
            <p role="alert" class="problem">{problem}</p>
            <div>
                <button type="submit" class="button primary" disabled=sending>
                    "App-Passwort anlegen"
                </button>
            </div>
        </form>
    }
}

#[component]
fn RevokeDialog(password: AppPassword, access: Access) -> impl IntoView {
    let state = app_state();
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || access.asks_to_revoke.set(None);
    let AppPassword { user, label, .. } = password;
    let question = format!(
        "„{label}“ bekommt keine Änderungen mehr. Schon geladene Termine bleiben auf dem Gerät, \
         bis du den Kalender dort entfernst. Deine anderen Geräte laufen weiter."
    );
    let revoke = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        let (user, label) = (user.clone(), label.clone());
        spawn_local(async move {
            match app_passwords::revoke(&user).await {
                Ok(()) => {
                    access.asks_to_revoke.try_set(None);
                    access.fresh.try_update(|fresh| {
                        fresh.take_if(|(_, login)| login.user == user);
                    });
                    state.notify(format!("Das App-Passwort „{label}“ gilt nicht mehr."));
                    access.load().await;
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(format!("Nicht widerrufen. {}", error.text())));
                }
            }
        });
    };
    view! {
        <DialogFrame title="App-Passwort widerrufen?" on_close=move |()| close()>
            <p>{question}</p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button type="button" class="button danger" disabled=sending on:click=revoke>
                    "Widerrufen"
                </button>
            </div>
        </DialogFrame>
    }
}

const FRESH_TITLE: &str = "fresh-login";

/// Zeigt das neue Passwort, bis die Person „Fertig“ drückt.
#[component]
pub fn FreshLoginCard(fresh: FreshLogin) -> impl IntoView {
    move || {
        fresh.get().map(|(label, login)| {
            // Sonst übersieht man auf dem Handy, dass sich oben etwas getan hat.
            Effect::new(|| focus(FRESH_TITLE));
            let address = window().location().origin().unwrap_or_default();
            view! {
                <section class="fresh-login" aria-labelledby=FRESH_TITLE>
                    <h2 id=FRESH_TITLE tabindex="-1">
                        {format!("Neues App-Passwort für „{label}“")}
                    </h2>
                    <p>
                        <b>"Dieses Passwort siehst du nur jetzt."</b>
                        " Trag es gleich in der Kalender-App ein. Ist es weg, widerrufst du es "
                        "und legst ein neues an."
                    </p>
                    <dl>
                        <CopyRow name="Serveradresse" value=address />
                        <CopyRow name="Benutzername" value=login.user />
                        <CopyRow name="Passwort" value=login.password />
                    </dl>
                    <Steps />
                    <div>
                        <button class="button primary" on:click=move |_| fresh.set(None)>
                            "Fertig"
                        </button>
                    </div>
                </section>
            }
        })
    }
}

#[component]
fn CopyRow(name: &'static str, value: String) -> impl IntoView {
    let state = app_state();
    let text = value.clone();
    let on_click = move |_| {
        let text = text.clone();
        spawn_local(async move {
            state.notify(if copy(&text).await {
                format!("{name} kopiert.")
            } else {
                format!("Kopieren geht hier nicht. Bitte markier und kopier es selbst: {name}.")
            });
        });
    };
    view! {
        <div>
            <dt>{name}</dt>
            <dd>
                <code>{value}</code>
            </dd>
            <button class="button small" aria-label=format!("{name} kopieren") on:click=on_click>
                "Kopieren"
            </button>
        </div>
    }
}

/// Die Wege stehen so in den Anleitungen der Hersteller, Stand Dezember 2026.
const STEPS: [(&str, &[&str]); 4] = [
    (
        "iPhone und iPad",
        &[
            "Öffne „Einstellungen“, dann „Apps“ und „Kalender“.",
            "Tippe auf „Kalender-Accounts“ und „Account hinzufügen“.",
            "Wähle „Andere“ und dann den CalDAV-Account.",
            "Trag Serveradresse, Benutzername und Passwort ein.",
        ],
    ),
    (
        "Mac",
        &[
            "Öffne den Kalender und im Menü „Kalender“ den Punkt „Account hinzufügen“.",
            "Wähle „Anderer CalDAV-Account“ und als Accounttyp „Manuell“.",
            "Trag Benutzername, Passwort und Serveradresse ein.",
        ],
    ),
    (
        "Android",
        &[
            "Android braucht dafür eine Zusatz-App, zum Beispiel DAVx⁵.",
            "Füg dort ein Konto hinzu und wähl die Anmeldung mit URL und Benutzername.",
            "Trag Serveradresse, Benutzername und Passwort ein.",
            "Schalte den Kalender „Event Planner“ ein. Danach steht er in deiner Kalender-App.",
        ],
    ),
    (
        "Thunderbird",
        &[
            "Klick in der Kalenderansicht auf „Neuer Kalender“ und wähl „Im Netzwerk“.",
            "Trag Benutzername und als Ort die Serveradresse ein.",
            "Klick auf „Kalender finden“ und gib das Passwort ein.",
            "Wähl den Kalender aus und klick auf „Abonnieren“.",
        ],
    ),
];

#[component]
fn Steps() -> impl IntoView {
    STEPS
        .map(|(app, steps)| {
            let steps = steps.iter().map(|step| view! { <li>{*step}</li> });
            view! {
                <details>
                    <summary>{format!("So geht es: {app}")}</summary>
                    <ol>{steps.collect_view()}</ol>
                </details>
            }
        })
        .collect_view()
}
