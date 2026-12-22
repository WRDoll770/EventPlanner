//! Hier richtet der lokale Admin die Anmeldung über Keycloak ein.

use ep_web_store::is_desktop_app;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api::{
        ApiError,
        login_service::{
            self, CALLBACK_PATH, Draft, LoginService, NewSecret, NewSettings, Settings, TEST_LOGIN,
            Trial,
        },
    },
    copy_row::CopyRow,
    dialog::DialogFrame,
    form::{Field, described, focus},
    session::use_session,
    state::app_state,
};

#[component]
pub fn LoginServicePage() -> impl IntoView {
    document().set_title("Anmeldung über Keycloak, Event Planner");
    let session = use_session();
    let obstacle = Memo::new(move |_| session.connection.get().obstacle());
    let page = Page {
        service: RwSignal::new(None),
        failure: RwSignal::new(None),
        problem: RwSignal::new(None),
        address_works: RwSignal::new(false),
        sending: RwSignal::new(false),
        dialog: RwSignal::new(None),
    };
    view! {
        <h1>"Anmeldung über Keycloak"</h1>
        {move || match obstacle.get() {
            Some(text) => view! { <Locked text /> }.into_any(),
            // Die Probeanmeldung führt über Keycloak zurück in denselben Browser.
            None if is_desktop_app() => view! {
                <Locked text=format!(
                    "Das geht nur im Browser. Öffne dort {} und melde dich als lokaler Admin an.",
                    session.server.get(),
                ) />
            }
            .into_any(),
            None => view! { <Management page /> }.into_any(),
        }}
        // Das Fenster bleibt offen, wenn die Verbindung kurz abbricht. Sonst wären
        // die Eingaben weg.
        {move || {
            let dialog = page.dialog.get()?;
            let service = page.service.get_untracked()?;
            Some(match dialog {
                ServiceDialog::Edit => view! { <EditDialog service page /> }.into_any(),
                ServiceDialog::TurnOff => view! { <TurnOffDialog page /> }.into_any(),
            })
        }}
    }
}

/// Zustand der Seite, solange sie offen ist.
#[derive(Clone, Copy)]
struct Page {
    service: RwSignal<Option<LoginService>>,
    /// Warum die Einstellungen nicht zu sehen sind.
    failure: RwSignal<Option<ApiError>>,
    /// Warum der letzte Schritt nicht geklappt hat.
    problem: RwSignal<Option<String>>,
    /// Hat Keycloak unter der gespeicherten Adresse geantwortet?
    address_works: RwSignal<bool>,
    sending: RwSignal<bool>,
    dialog: RwSignal<Option<ServiceDialog>>,
}

#[derive(Clone, Copy, PartialEq)]
enum ServiceDialog {
    Edit,
    TurnOff,
}

impl Page {
    async fn load(self) {
        // Die Seite kann inzwischen zu sein.
        match login_service::load().await {
            Ok(service) => {
                self.failure.try_set(None);
                self.show(service);
            }
            Err(error) => {
                self.failure.try_set(Some(error));
            }
        }
    }

    fn show(self, service: LoginService) {
        self.service.try_maybe_update(|current| {
            let service = Some(service);
            let is_new = *current != service;
            *current = service;
            (is_new, ())
        });
    }

    /// Führt einen Schritt aus, aber nie zwei gleichzeitig.
    fn run(self, step: impl Future<Output = Result<(), ApiError>> + 'static) {
        if self.sending.get_untracked() {
            return;
        }
        self.sending.set(true);
        self.problem.set(None);
        spawn_local(async move {
            let result = step.await;
            self.sending.try_set(false);
            if let Err(error) = result {
                self.problem.try_set(Some(error.text()));
            }
        });
    }
}

#[derive(Clone, PartialEq)]
enum Shown {
    Loading,
    /// Der Server lehnt diese Person ab.
    Refused(String),
    Failure(String),
    Steps,
}

#[component]
fn Management(page: Page) -> impl IntoView {
    let reload = move || spawn_local(page.load());
    reload();
    // Die Probeanmeldung läuft in einem anderen Tab. Bei der Rückkehr soll ihr
    // Ergebnis schon hier stehen.
    let returned = window_event_listener(ev::focus, move |_| reload());
    on_cleanup(move || returned.remove());

    let shown = Memo::new(move |_| match (page.failure.get(), &*page.service.read()) {
        (Some(error @ ApiError::Refused(_)), _) => Shown::Refused(error.text()),
        (_, Some(_)) => Shown::Steps,
        (Some(error), None) => Shown::Failure(error.text()),
        (None, None) => Shown::Loading,
    });
    move || match shown.get() {
        Shown::Loading => view! { <p class="empty">"Wird geladen …"</p> }.into_any(),
        Shown::Refused(reason) => view! {
            <Locked text=format!(
                "{reason} Wer Keycloak einstellt, bestimmt auch, wer Admin wird. Deshalb gilt das \
                 auch für Admins aus Keycloak.",
            ) />
        }
        .into_any(),
        Shown::Failure(text) => view! {
            <div class="alert" role="alert">
                <p>{text}</p>
                <button class="button" on:click=move |_| reload()>"Noch einmal versuchen"</button>
            </div>
        }
        .into_any(),
        Shown::Steps => view! { <Steps page /> }.into_any(),
    }
}

/// Wie weit die Einrichtung ist, als Schlagwort und als Satz.
fn progress(service: &LoginService) -> (&'static str, &'static str) {
    let is_active = service.active.is_some();
    match &service.draft {
        None if is_active => (
            "Aktiv",
            "Wer in Keycloak die Zugangsrolle oder die Adminrolle hat, kann sich anmelden.",
        ),
        None => (
            "Nicht eingerichtet",
            "Zurzeit gibt es nur die Anmeldung mit Name und Passwort.",
        ),
        Some(Draft { trial: None, .. }) if is_active => (
            "Aktiv, Änderung gespeichert",
            "Die neuen Angaben gelten noch nicht. Teste sie zuerst. Bis dahin bleibt alles, wie \
             es ist.",
        ),
        Some(Draft { trial: None, .. }) => (
            "Gespeichert",
            "Die Angaben gelten noch nicht. Teste sie als Nächstes.",
        ),
        Some(_) if is_active => (
            "Aktiv, Änderung getestet",
            "Die neuen Angaben gelten, sobald du sie aktivierst. Bis dahin bleibt alles, wie es \
             ist.",
        ),
        Some(_) => (
            "Getestet",
            "Die Probeanmeldung hat geklappt. Es fehlt nur noch das Aktivieren.",
        ),
    }
}

#[component]
fn Steps(page: Page) -> impl IntoView {
    let state = app_state();
    let service = move || page.service.get();
    let origin = use_session().server.get_untracked();
    let turn_off = move |_| page.dialog.set(Some(ServiceDialog::TurnOff));
    let activate = move |_| {
        page.run(async move {
            page.show(login_service::activate().await?);
            state.notify("Die Anmeldung über Keycloak ist aktiv.");
            Ok(())
        });
    };
    view! {
        <section class="account-section login-service">
            {move || {
                service()
                    .map(|service| {
                        let (state, text) = progress(&service);
                        view! {
                            <p class="badge calm">{state}</p>
                            <p>{text}</p>
                        }
                    })
            }}
            <Show when=move || service().is_some_and(|service| service.active.is_some())>
                <div>
                    <button class="button" on:click=turn_off>"Abschalten"</button>
                </div>
            </Show>
            <p class="soft">
                "Die Anmeldung mit Name und Passwort geht immer weiter, auch wenn hier etwas "
                "nicht stimmt oder Keycloak ausfällt."
            </p>
        </section>

        <section class="account-section login-service">
            <h2>"1. In Keycloak vorbereiten"</h2>
            <p>"Diese Adresse braucht Keycloak, damit es nach der Anmeldung zurückfindet:"</p>
            <dl class="copy-rows">
                <CopyRow name="Rücksprungadresse" value=format!("{origin}{CALLBACK_PATH}") />
            </dl>
            <Guide />
        </section>

        <section class="account-section login-service">
            <h2>"2. Angaben eintragen"</h2>
            {move || {
                let service = service()?;
                let settings = service.draft.map(|draft| draft.settings).or(service.active);
                let label = if settings.is_some() { "Ändern" } else { "Eintragen" };
                let edit = move |_| page.dialog.set(Some(ServiceDialog::Edit));
                Some(view! {
                    {settings.map(|settings| view! { <Facts settings /> })}
                    <div>
                        <button class="button" on:click=edit>{label}</button>
                    </div>
                })
            }}
        </section>

        {move || {
            let draft = service()?.draft?;
            Some(view! { <TestStep trial=draft.trial page /> })
        }}

        <Show when=move || {
            service().is_some_and(|service| service.draft.is_some_and(|draft| draft.trial.is_some()))
        }>
            <section class="account-section login-service">
                <h2>"4. Aktivieren"</h2>
                <p>
                    "Danach steht auf der Anmeldeseite „Mit dem Konto deines Teams anmelden“. Wer "
                    "schon über Keycloak angemeldet war, muss sich eventuell neu anmelden."
                </p>
                <div>
                    <button class="button primary" disabled=page.sending on:click=activate>
                        "Aktivieren"
                    </button>
                </div>
            </section>
        </Show>
        <p role="alert" class="problem">{page.problem}</p>
    }
}

#[component]
fn Guide() -> impl IntoView {
    view! {
        <details>
            <summary>"So geht es in Keycloak"</summary>
            <ol>
                <li>"Öffne die Verwaltung von Keycloak und wähl den Realm deines Teams."</li>
                <li>
                    "Leg unter „Clients“ einen Client vom Typ „OpenID Connect“ an, zum Beispiel "
                    <code>"event-planner"</code>
                    ". Schalte „Client authentication“ ein und lass nur „Standard flow“ an."
                </li>
                <li>"Trag die Adresse von oben unter „Valid redirect URIs“ ein."</li>
                <li>
                    "Leg unter „Realm roles“ die Zugangsrolle an, zum Beispiel "
                    <code>"planner"</code>
                    ", und gib sie allen, die den Event Planner nutzen dürfen. Alle anderen kommen "
                    "nicht hinein."
                </li>
                <li>
                    "Leg dort auch eine Rolle für Admins an, zum Beispiel "
                    <code>"planner-admin"</code>
                    ", und gib sie allen, die Admin sein sollen. Sie brauchen die Zugangsrolle nicht "
                    "zusätzlich."
                </li>
                <li>
                    "Öffne im Client unter „Client scopes“ den Eintrag, der auf „-dedicated“ endet. "
                    "Leg dort einen Mapper „User Realm Role“ an: „Token Claim Name“ ist "
                    <code>"realm_access.roles"</code>
                    ", „Multivalued“ und „Add to ID token“ sind an."
                </li>
                <li>"Das Client-Secret steht im Client unter „Credentials“."</li>
            </ol>
        </details>
    }
}

#[component]
fn Facts(settings: Settings) -> impl IntoView {
    let secret = if settings.has_client_secret {
        "Gespeichert, wird nicht mehr angezeigt"
    } else {
        "Keines"
    };
    let access_role = if settings.access_role.is_empty() {
        "Fehlt, nur Admins kommen hinein".to_owned()
    } else {
        settings.access_role
    };
    let admin_role = if settings.admin_role.is_empty() {
        "Keine, niemand wird über Keycloak Admin".to_owned()
    } else {
        settings.admin_role
    };
    let facts = [
        ("Adresse des Realms", settings.issuer),
        ("Client", settings.client_id),
        ("Client-Secret", secret.to_owned()),
        ("Zugangsrolle", access_role),
        ("Adminrolle", admin_role),
        ("Rücksprung zu", settings.redirect_urls.join(", ")),
    ];
    let facts = facts.map(|(name, value)| view! { <dt>{name}</dt><dd>{value}</dd> });
    view! { <dl class="settings-list">{facts.collect_view()}</dl> }
}

#[component]
fn TestStep(trial: Option<Trial>, page: Page) -> impl IntoView {
    let test = move |_| {
        page.address_works.set(false);
        page.run(async move {
            login_service::test_address().await?;
            page.address_works.try_set(true);
            Ok(())
        });
    };
    let result = trial.map(|trial| {
        let role = if trial.has_admin_role {
            "Die Adminrolle ist vorhanden."
        } else {
            "Dieses Konto darf sich anmelden, ist aber kein Admin. Sollte es einer sein, prüf \
             die Adminrolle in Keycloak."
        };
        view! {
            <p>
                "Die Probeanmeldung hat geklappt. Erkannter Name: " <b>{trial.name}</b> ". " {role}
            </p>
        }
    });
    view! {
        <section class="account-section login-service">
            <h2>"3. Testen"</h2>
            {result}
            <p>
                "Prüft zuerst die Adresse. Danach meldest du dich zur Probe an, mit einem Konto, das "
                "die Zugangsrolle oder die Adminrolle hat. Dabei entsteht kein Konto im Event "
                "Planner, und du bleibst hier angemeldet."
            </p>
            <div>
                <button class="button" disabled=page.sending on:click=test>"Testen"</button>
            </div>
            <Show when=move || page.address_works.get()>
                <p role="status">
                    "Keycloak antwortet. Melde dich jetzt zur Probe an und komm dann hierher zurück."
                </p>
                <div>
                    <a class="button primary" href=TEST_LOGIN target="_blank">
                        "Zur Probeanmeldung"
                    </a>
                </div>
                <TroubleGuide />
            </Show>
        </section>
    }
}

/// Diese Fehler zeigt Keycloak selbst. Der Event Planner erfährt nichts davon.
#[component]
fn TroubleGuide() -> impl IntoView {
    view! {
        <details>
            <summary>"Keycloak zeigt einen Fehler?"</summary>
            <dl class="settings-list">
                <dt>"Client not found"</dt>
                <dd>"Der Client ist unbekannt. Vergleich seinen Namen in Keycloak und hier."</dd>
                <dt>"Invalid parameter: redirect_uri"</dt>
                <dd>
                    "Die Rücksprungadresse ist nicht erlaubt. Trag sie im Client unter „Valid "
                    "redirect URIs“ ein."
                </dd>
                <dt>"Invalid username or password"</dt>
                <dd>"Name oder Passwort stimmen nicht. Nimm ein Konto aus Keycloak."</dd>
            </dl>
        </details>
    }
}

const ISSUER: &str = "login-issuer";
const CLIENT: &str = "login-client";
const SECRET: &str = "login-secret";
const ACCESS_ROLE: &str = "login-access-role";
const ADMIN_ROLE: &str = "login-admin-role";
const REDIRECT_URLS: &str = "login-redirect-urls";
const ROLES_CLAIM: &str = "login-roles-claim";

/// Was die Person zum Secret angegeben hat. `None`, wenn eine Angabe fehlt.
fn new_secret(typed: &str, has_none: bool, is_stored: bool) -> Option<NewSecret> {
    match typed {
        _ if has_none => Some(NewSecret::Remove),
        "" if is_stored => Some(NewSecret::Keep),
        "" => None,
        secret => Some(NewSecret::Set(secret.to_owned())),
    }
}

#[component]
fn EditDialog(service: LoginService, page: Page) -> impl IntoView {
    let state = app_state();
    let current = service.draft.map(|draft| draft.settings).or(service.active);
    let is_stored = current
        .as_ref()
        .is_some_and(|settings| settings.has_client_secret);
    let has_public_client = current.is_some() && !is_stored;
    let initial = current.unwrap_or_else(|| Settings {
        issuer: String::new(),
        client_id: String::new(),
        has_client_secret: false,
        redirect_urls: vec![format!(
            "{}{CALLBACK_PATH}",
            use_session().server.get_untracked()
        )],
        access_role: String::new(),
        admin_role: String::new(),
        roles_claim: "realm_access.roles".to_owned(),
    });
    let issuer = RwSignal::new(initial.issuer);
    let client = RwSignal::new(initial.client_id);
    let access_role = RwSignal::new(initial.access_role);
    let admin_role = RwSignal::new(initial.admin_role);
    let redirect_urls = RwSignal::new(initial.redirect_urls.join("\n"));
    let roles_claim = RwSignal::new(initial.roles_claim);
    let secret = RwSignal::new(String::new());
    let has_none = RwSignal::new(has_public_client);
    let entries = move || {
        [
            issuer,
            client,
            access_role,
            admin_role,
            redirect_urls,
            roles_claim,
            secret,
        ]
        .map(|entry| entry.get_untracked())
    };
    let before = StoredValue::new(entries());
    let is_dirty =
        move |()| before.get_value() != entries() || has_none.get_untracked() != has_public_client;

    let secret_error = RwSignal::new(None::<String>);
    let access_error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);
    let close = move || page.dialog.set(None);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        problem.set(None);
        let client_secret = new_secret(
            &secret.read_untracked(),
            has_none.get_untracked(),
            is_stored,
        );
        secret_error.set(
            client_secret
                .is_none()
                .then(|| "Bitte trag das Client-Secret ein.".to_owned()),
        );
        let has_access_role = !access_role.read_untracked().trim().is_empty();
        access_error.set((!has_access_role).then(|| "Bitte trag die Zugangsrolle ein.".to_owned()));
        let Some(client_secret) = client_secret else {
            focus(SECRET);
            return;
        };
        if !has_access_role {
            focus(ACCESS_ROLE);
            return;
        }
        let settings = NewSettings {
            issuer: issuer.get_untracked(),
            client_id: client.get_untracked(),
            client_secret,
            redirect_urls: redirect_urls
                .read_untracked()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            access_role: access_role.get_untracked(),
            admin_role: admin_role.get_untracked(),
            roles_claim: roles_claim.get_untracked(),
        };
        sending.set(true);
        spawn_local(async move {
            match login_service::save(&settings).await {
                Ok(service) => {
                    page.problem.try_set(None);
                    page.address_works.try_set(false);
                    page.show(service);
                    page.dialog.try_set(None);
                    state.notify("Gespeichert. Teste die Angaben als Nächstes.");
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(format!("Nicht gespeichert. {}", error.text())));
                }
            }
        });
    };
    let secret_label = if is_stored {
        "Client-Secret, leer lassen heißt: das gespeicherte bleibt"
    } else {
        "Client-Secret, steht im Client unter „Credentials“"
    };
    view! {
        <DialogFrame title="Angaben zu Keycloak" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field
                    id=ISSUER
                    label="Adresse des Realms, zum Beispiel https://login.example.com/realms/team"
                    error=no_error
                >
                    <input id=ISSUER type="url" autocomplete="off" bind:value=issuer />
                </Field>
                <Field id=CLIENT label="Name des Clients („Client ID“)" error=no_error>
                    <input id=CLIENT autocomplete="off" autocapitalize="none" bind:value=client />
                </Field>
                <Field id=SECRET label=secret_label error=secret_error>
                    <input
                        id=SECRET
                        type="password"
                        autocomplete="off"
                        bind:value=secret
                        disabled=move || has_none.get()
                        {..described(SECRET, secret_error.into())}
                    />
                </Field>
                <label class="check">
                    <input type="checkbox" bind:checked=has_none />
                    <span>"Der Client hat kein Secret"</span>
                </label>
                <Field
                    id=ACCESS_ROLE
                    label="Zugangsrolle. Nur wer sie in Keycloak hat, darf sich hier anmelden"
                    error=access_error
                >
                    <input
                        id=ACCESS_ROLE
                        bind:value=access_role
                        autocomplete="off"
                        autocapitalize="none"
                        {..described(ACCESS_ROLE, access_error.into())}
                    />
                </Field>
                <Field
                    id=ADMIN_ROLE
                    label="Adminrolle. Wer sie hat, darf sich anmelden und ist hier Admin. Leer heißt: niemand"
                    error=no_error
                >
                    <input
                        id=ADMIN_ROLE
                        autocomplete="off"
                        autocapitalize="none"
                        bind:value=admin_role
                    />
                </Field>
                <details>
                    <summary>"Weitere Angaben, meistens schon richtig"</summary>
                    <Field
                        id=REDIRECT_URLS
                        label="Rücksprungadressen, eine pro Zeile"
                        error=no_error
                    >
                        <textarea id=REDIRECT_URLS rows="3" bind:value=redirect_urls></textarea>
                    </Field>
                    <Field
                        id=ROLES_CLAIM
                        label="Feld im Token, in dem die Rollen stehen"
                        error=no_error
                    >
                        <input
                            id=ROLES_CLAIM
                            autocomplete="off"
                            autocapitalize="none"
                            bind:value=roles_claim
                        />
                    </Field>
                </details>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=sending>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

#[component]
fn TurnOffDialog(page: Page) -> impl IntoView {
    let state = app_state();
    let close = move || page.dialog.set(None);
    let turn_off = move |_| {
        page.run(async move {
            page.show(login_service::turn_off().await?);
            page.dialog.try_set(None);
            state.notify("Die Anmeldung über Keycloak ist abgeschaltet.");
            Ok(())
        });
    };
    view! {
        <DialogFrame title="Keycloak abschalten?" on_close=move |()| close()>
            <p>
                "Alle, die über Keycloak angemeldet sind, werden abgemeldet und kommen erst wieder "
                "hinein, wenn du es erneut aktivierst. Ihre Rechte und Einträge bleiben, die "
                "Angaben hier auch."
            </p>
            <p role="alert" class="problem">{page.problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button
                    type="button"
                    class="button danger"
                    disabled=page.sending
                    on:click=turn_off
                >
                    "Abschalten"
                </button>
            </div>
        </DialogFrame>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_is_never_dropped_by_accident() {
        assert!(matches!(new_secret("", false, true), Some(NewSecret::Keep)));
        assert!(new_secret("", false, false).is_none());
        for is_stored in [true, false] {
            assert!(matches!(
                new_secret("", true, is_stored),
                Some(NewSecret::Remove)
            ));
            assert!(matches!(
                new_secret("neu", false, is_stored),
                Some(NewSecret::Set(secret)) if secret == "neu"
            ));
        }
    }

    #[test]
    fn progress_tells_what_applies_and_what_comes_next() {
        let settings = Settings {
            issuer: "https://login.example.com/realms/team".to_owned(),
            client_id: "event-planner".to_owned(),
            has_client_secret: true,
            redirect_urls: Vec::new(),
            access_role: "planner".to_owned(),
            admin_role: String::new(),
            roles_claim: "realm_access.roles".to_owned(),
        };
        let trial = Trial {
            name: "robin".to_owned(),
            has_admin_role: false,
        };
        let draft = |trial| {
            Some(Draft {
                settings: settings.clone(),
                trial,
            })
        };
        for (is_active, draft, expected) in [
            (false, None, "Nicht eingerichtet"),
            (false, draft(None), "Gespeichert"),
            (false, draft(Some(trial.clone())), "Getestet"),
            (true, None, "Aktiv"),
            (true, draft(None), "Aktiv, Änderung gespeichert"),
            (true, draft(Some(trial)), "Aktiv, Änderung getestet"),
        ] {
            let active = is_active.then(|| settings.clone());
            assert_eq!(progress(&LoginService { active, draft }).0, expected);
        }
    }
}
