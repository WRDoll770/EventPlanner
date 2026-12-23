//! Hier sehen Admins die Backups und richten Google Drive dafür ein.

use std::{collections::BTreeSet, time::Duration};

use ep_web_store::is_desktop_app;
use leptos::{ev, leptos_dom::helpers::set_interval_with_handle, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api::{
        ApiError,
        drive::{self, CALLBACK_PATH, CONNECT, Drive, Plan, StoredBackup},
    },
    backup_hint::INSTRUCTIONS,
    browser::{local_clock, local_time},
    copy_row::CopyRow,
    dialog::DialogFrame,
    form::{Field, described, focus},
    format::megabytes,
    session::use_session,
    state::app_state,
};

/// So oft fragt die offene Seite nach, wie weit das Hochladen ist.
const REFRESH: Duration = Duration::from_secs(3);

const WEEKDAYS: [&str; 7] = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];

#[component]
pub fn BackupsPage() -> impl IntoView {
    document().set_title("Backups, Event Planner");
    let session = use_session();
    let obstacle = Memo::new(move |_| session.connection.get().obstacle());
    let page = Page {
        drive: RwSignal::new(None),
        failure: RwSignal::new(None),
        problem: RwSignal::new(None),
        sending: RwSignal::new(false),
        dialog: RwSignal::new(None),
    };
    view! {
        <h1>"Backups"</h1>
        {move || match obstacle.get() {
            Some(text) => view! { <Locked text /> }.into_any(),
            None => view! { <Overview page /> }.into_any(),
        }}
        // Das Fenster bleibt offen, wenn die Verbindung kurz abbricht.
        {move || {
            let dialog = page.dialog.get()?;
            let drive = page.drive.get_untracked()??;
            Some(match dialog {
                BackupDialog::Client => view! { <ClientDialog drive page /> }.into_any(),
                BackupDialog::Plan => view! { <PlanDialog drive page /> }.into_any(),
                BackupDialog::Disconnect => {
                    let Drive { is_only_copy, is_restored, .. } = drive;
                    view! { <DisconnectDialog is_only_copy is_restored page /> }.into_any()
                }
            })
        }}
    }
}

/// Zustand der Seite, solange sie offen ist.
#[derive(Clone, Copy)]
struct Page {
    /// Außen: Hat der Server geantwortet? Innen: Gibt es dort Backups?
    drive: RwSignal<Option<Option<Drive>>>,
    /// Warum nichts zu sehen ist.
    failure: RwSignal<Option<ApiError>>,
    /// Warum der letzte Schritt nicht geklappt hat.
    problem: RwSignal<Option<String>>,
    sending: RwSignal<bool>,
    dialog: RwSignal<Option<BackupDialog>>,
}

#[derive(Clone, Copy, PartialEq)]
enum BackupDialog {
    Client,
    Plan,
    Disconnect,
}

impl Page {
    async fn load(self) {
        // Die Seite kann inzwischen zu sein.
        match drive::load().await {
            // Sonst überschriebe eine alte Antwort das Ergebnis eines Schritts.
            Ok(_) if self.sending.try_get_untracked() != Some(false) => {}
            Ok(drive) => {
                self.failure.try_set(None);
                self.show(drive);
            }
            Err(error) => {
                self.failure.try_set(Some(error));
            }
        }
    }

    fn show(self, drive: Option<Drive>) {
        self.drive.try_maybe_update(|current| {
            let drive = Some(drive);
            let is_new = *current != drive;
            *current = drive;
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
    NotConfigured,
    Backups,
}

#[component]
fn Overview(page: Page) -> impl IntoView {
    let reload = move || spawn_local(page.load());
    reload();
    if let Ok(timer) = set_interval_with_handle(reload, REFRESH) {
        on_cleanup(move || timer.clear());
    }
    let shown = Memo::new(move |_| match (page.failure.get(), &*page.drive.read()) {
        (Some(error @ ApiError::Refused(_)), _) => Shown::Refused(error.text()),
        (_, Some(Some(_))) => Shown::Backups,
        (_, Some(None)) => Shown::NotConfigured,
        (Some(error), None) => Shown::Failure(error.text()),
        (None, None) => Shown::Loading,
    });
    move || match shown.get() {
        Shown::Loading => view! { <p class="empty">"Wird geladen …"</p> }.into_any(),
        Shown::Refused(text) => view! { <Locked text /> }.into_any(),
        Shown::Failure(text) => view! {
            <div class="alert" role="alert">
                <p>{text}</p>
                <button class="button" on:click=move |_| reload()>"Noch einmal versuchen"</button>
            </div>
        }
        .into_any(),
        Shown::NotConfigured => view! {
            <section class="account-section login-service">
                <p>
                    "Auf dem Server sind noch keine Backups eingerichtet. Dafür braucht er einen "
                    "Schlüssel. Danach geht es hier mit Google Drive weiter."
                </p>
                <div>
                    <a class="button" href=INSTRUCTIONS target="_blank" rel="noopener">
                        "Anleitung zu Backups öffnen"
                    </a>
                </div>
            </section>
        }
        .into_any(),
        Shown::Backups => view! { <Backups page /> }.into_any(),
    }
}

#[component]
fn Backups(page: Page) -> impl IntoView {
    // Je Abschnitt ein eigener Zwischenwert. Sonst verlöre beim Hochladen alle paar
    // Sekunden ein Knopf den Tastaturfokus.
    let part = move |read: fn(&Drive) -> bool| {
        Memo::new(move |_| page.drive.with(|drive| drive.iter().flatten().any(read)))
    };
    let is_connected = part(|drive| drive.account.is_some());
    let has_client = part(|drive| drive.client.is_some());
    let is_only_copy = part(|drive| drive.is_only_copy);
    view! {
        <Show when=move || !is_only_copy.get()>
            <ServerSection page />
        </Show>
        {move || {
            if is_connected.get() {
                view! { <Connected page /> }.into_any()
            } else {
                view! { <Setup page has_client /> }.into_any()
            }
        }}
        <p role="alert" class="problem">{page.problem}</p>
    }
}

/// Ein Wert aus dem Stand auf dem Server.
fn read<T: PartialEq + Send + Sync + 'static>(
    page: Page,
    read: fn(&Drive) -> T,
) -> Memo<Option<T>> {
    Memo::new(move |_| page.drive.with(|drive| drive.as_ref()?.as_ref().map(read)))
}

fn describe(backup: Option<&StoredBackup>) -> String {
    match backup {
        None => "Noch keines".to_owned(),
        Some(backup) => {
            let time = local_time(backup.at).unwrap_or_default();
            format!("{time}, {}", megabytes(backup.size))
        }
    }
}

#[component]
fn ServerSection(page: Page) -> impl IntoView {
    let newest = read(page, |drive| describe(drive.newest_backup.as_ref()));
    let time = read(page, |drive| drive.next_backup_at.map(local_clock));
    view! {
        <section class="account-section login-service">
            <h2>"Auf dem Server"</h2>
            <dl class="settings-list">
                <dt>"Neuestes Backup"</dt>
                <dd>{newest}</dd>
                <dt>"Neues Backup"</dt>
                <dd>{move || time.get().flatten().map(|time| format!("Jeden Tag um {time} Uhr"))}</dd>
            </dl>
        </section>
    }
}

#[component]
fn Setup(page: Page, has_client: Memo<bool>) -> impl IntoView {
    let client = read(page, |drive| drive.client.clone());
    let is_only_copy = read(page, |drive| drive.is_only_copy);
    let edit = move |_| page.dialog.set(Some(BackupDialog::Client));
    let origin = use_session().server.get_untracked();
    view! {
        <section class="account-section login-service">
            <h2>"Google Drive"</h2>
            <p class="badge calm">"Nicht verbunden"</p>
            <p>
                {move || {
                    if is_only_copy.get() == Some(true) {
                        "Der Server legt seine Backups nur in Google Drive ab. Bis es verbunden \
                         ist, gibt es keine. "
                    } else {
                        "Der Server kann jedes Backup zusätzlich in Google Drive ablegen. "
                    }
                }}
                "Geht der Server "
                "kaputt, sind die Daten dann trotzdem noch da. Google kann sie nicht lesen, denn "
                "sie sind schon verschlüsselt. Den Schlüssel dafür legst du deshalb besser nicht "
                "ins selbe Drive."
            </p>
        </section>
        <section class="account-section login-service">
            <h2>"1. In der Google Cloud vorbereiten"</h2>
            <p>"Diese Adresse braucht Google, damit es danach zurückfindet:"</p>
            <dl class="copy-rows">
                <CopyRow name="Weiterleitungs-URI" value=format!("{origin}{CALLBACK_PATH}") />
            </dl>
            <div>
                <a
                    class="button"
                    href="https://console.cloud.google.com"
                    target="_blank"
                    rel="noopener noreferrer"
                >
                    "Google Cloud öffnen"
                </a>
            </div>
            <Guide />
        </section>
        <section class="account-section login-service">
            <h2>"2. Zugang eintragen"</h2>
            {move || {
                client
                    .get()
                    .flatten()
                    .map(|client| {
                        view! {
                            <dl class="settings-list">
                                <dt>"Client-ID"</dt>
                                <dd>{client}</dd>
                                <dt>"Client-Secret"</dt>
                                <dd>"Gespeichert, wird nicht mehr angezeigt"</dd>
                            </dl>
                        }
                    })
            }}
            <div>
                <button class="button" on:click=edit>
                    {move || if has_client.get() { "Ändern" } else { "Eintragen" }}
                </button>
            </div>
        </section>
        <Show when=move || has_client.get()>
            <section class="account-section login-service">
                <h2>"3. Verbinden"</h2>
                <Connect />
            </section>
        </Show>
    }
}

#[component]
fn Connect() -> impl IntoView {
    let origin = use_session().server.get_untracked();
    if is_desktop_app() {
        view! {
            <p>
                {format!(
                    "Das geht nur im Browser. Öffne dort {origin} und melde dich als Admin an.",
                )}
            </p>
        }
        .into_any()
    } else {
        view! {
            <p>
                "Google fragt, ob der Event Planner Dateien in deinem Drive anlegen darf. Er sieht "
                "dort nur, was er selbst hochgeladen hat. Danach geht das neueste Backup gleich "
                "hoch."
            </p>
            <div>
                <a class="button primary" href=CONNECT rel="external">"Mit Google verbinden"</a>
            </div>
            <TroubleGuide />
        }
        .into_any()
    }
}

#[component]
fn Guide() -> impl IntoView {
    view! {
        <details>
            <summary>"So geht es in der Google Cloud"</summary>
            <ol>
                <li>
                    "Leg dort ein Projekt an. Der Name ist egal, Kosten entstehen keine."
                </li>
                <li>
                    "Such oben nach „Google Drive API“ und klick auf „Aktivieren“."
                </li>
                <li>
                    "Öffne „Google Auth Platform“ und richte es ein: Name der App, deine "
                    "E-Mail-Adresse und als Zielgruppe „Extern“."
                </li>
                <li>
                    "Trag unter „Branding“ die Startseite, einen Link zu deiner "
                    "Datenschutzerklärung und deine Domain als autorisierte Domain ein. Ohne das "
                    "lässt Google den nächsten Schritt nicht zu."
                </li>
                <li>
                    "Klick unter „Zielgruppe“ auf „App veröffentlichen“. Dort muss „In Produktion“ "
                    "stehen. Sonst endet die Verbindung nach sieben Tagen."
                </li>
                <li>
                    "Leg unter „Clients“ einen Client vom Typ „Webanwendung“ an. Trag die Adresse "
                    "von oben unter „Autorisierte Weiterleitungs-URIs“ ein."
                </li>
                <li>
                    "Kopier Client-ID und Clientschlüssel gleich hierher. Google zeigt den "
                    "Schlüssel später nicht mehr an."
                </li>
            </ol>
        </details>
    }
}

/// Diese Fehler zeigt Google selbst. Der Event Planner erfährt nichts davon.
#[component]
fn TroubleGuide() -> impl IntoView {
    view! {
        <details>
            <summary>"Google zeigt einen Fehler?"</summary>
            <dl class="settings-list">
                <dt>"redirect_uri_mismatch"</dt>
                <dd>
                    "Die Weiterleitungs-URI fehlt im Client oder ist anders geschrieben. Kopier sie "
                    "von oben. Eine Änderung braucht bei Google manchmal ein paar Minuten."
                </dd>
                <dt>"invalid_client"</dt>
                <dd>"Die Client-ID stimmt nicht. Vergleich sie mit der in der Google Cloud."</dd>
                <dt>"access_denied"</dt>
                <dd>
                    "Die App steht noch auf „Test“, oder dein Konto darf keine fremden Apps "
                    "verbinden. Bei Google Workspace erlaubt das die Verwaltung."
                </dd>
            </dl>
        </details>
    }
}

const FAILED: &str = "Gescheitert";

/// Wie es um Google Drive steht, als Schlagwort und als Satz.
fn progress(drive: &Drive) -> (&'static str, String) {
    if drive.is_paused {
        return (
            "Angehalten",
            "Der Server lädt nichts hoch. Nach dem Einspielen eines Backups ist das von selbst so, \
             damit nicht zwei Server in denselben Ordner schreiben. Setz es nur auf dem Server \
             fort, mit dem ihr arbeitet."
                .to_owned(),
        );
    }
    if drive.is_creating {
        let text = "Der Server erstellt und prüft gerade ein Backup. Danach geht es hoch.";
        return ("Backup entsteht", text.to_owned());
    }
    if let Some((sent, total)) = drive.progress {
        let text = format!(
            "{} von {} sind hochgeladen.",
            megabytes(sent),
            megabytes(total)
        );
        return ("Lädt hoch", text);
    }
    if let Some(failure) = &drive.failure {
        let text = format!(
            "{}. Der Server versucht es nach einer Stunde noch einmal.",
            failure.reason.trim_end_matches('.')
        );
        return (FAILED, text);
    }
    let text = match drive.last_upload {
        Some(_) => "Das Hochladen läuft von selbst.",
        None => "Das erste Backup geht gleich hoch.",
    };
    ("Verbunden", text.to_owned())
}

fn weekdays(chosen: &BTreeSet<u8>) -> String {
    if chosen.len() == WEEKDAYS.len() {
        return "Jeden Tag".to_owned();
    }
    let names = (1..).zip(WEEKDAYS).filter(|(day, _)| chosen.contains(day));
    names.map(|(_, name)| name).collect::<Vec<_>>().join(", ")
}

#[component]
fn Connected(page: Page) -> impl IntoView {
    let state = app_state();
    let status = read(page, progress);
    let has_failed = Memo::new(move |_| status.get().is_some_and(|(state, _)| state == FAILED));
    let bytes = read(page, |drive| drive.progress);
    let is_paused = read(page, |drive| drive.is_paused);
    let is_only_copy = read(page, |drive| drive.is_only_copy);
    let is_busy = read(page, |drive| drive.is_creating || drive.progress.is_some());
    let plan = read(page, |drive| drive.plan.clone());
    let account = read(page, |drive| drive.account.clone());
    let last = read(page, |drive| describe(drive.last_upload.as_ref()));
    let next = read(page, |drive| {
        drive
            .next_upload_at
            .and_then(local_time)
            .unwrap_or_else(|| "Nicht geplant".to_owned())
    });
    let open = move |dialog| move |_| page.dialog.set(Some(dialog));
    let upload = move |_| {
        page.run(async move {
            page.show(drive::upload_now().await?);
            state.notify(if is_only_copy.get_untracked() == Some(true) {
                "Der Server erstellt jetzt ein Backup."
            } else {
                "Das neueste Backup geht jetzt zu Google Drive."
            });
            Ok(())
        });
    };
    let toggle = move |_| {
        let pause = is_paused.get_untracked() == Some(false);
        page.run(async move {
            page.show(drive::set_paused(pause).await?);
            Ok(())
        });
    };
    view! {
        <section class="account-section login-service">
            <h2>"Google Drive"</h2>
            <p class="badge" class:calm=move || !has_failed.get()>{move || status.get().map(|(state, _)| state)}</p>
            <p role="status">{move || status.get().map(|(_, text)| text)}</p>
            {move || {
                let (sent, total) = bytes.get()??;
                Some(view! { <progress max=total value=sent aria-label="Hochgeladen"></progress> })
            }}
            <dl class="settings-list">
                <dt>"Konto"</dt>
                <dd>{move || account.get().flatten()}</dd>
                <dt>"Zuletzt in Drive"</dt>
                <dd>{last}</dd>
                <dt>"Nächstes Mal"</dt>
                <dd>{next}</dd>
            </dl>
            <div class="tools">
                <button
                    class="button primary"
                    disabled=move || {
                        page.sending.get() || is_paused.get() != Some(false)
                            || is_busy.get() == Some(true)
                    }
                    on:click=upload
                >
                    {move || match is_only_copy.get() {
                        Some(true) => "Jetzt sichern",
                        _ => "Jetzt hochladen",
                    }}
                </button>
                <button class="button" disabled=page.sending on:click=toggle>
                    {move || if is_paused.get() == Some(true) { "Fortsetzen" } else { "Anhalten" }}
                </button>
            </div>
        </section>
        <section class="account-section login-service">
            <h2>"Zeiten und Anzahl"</h2>
            {move || {
                let plan = plan.get()?;
                Some(view! {
                    <dl class="settings-list">
                        <dt>{if is_only_copy.get() == Some(true) { "Backup" } else { "Hochladen" }}</dt>
                        <dd>
                            {format!("{} um {} Uhr", weekdays(&plan.weekdays), plan.time)}
                        </dd>
                        <dt>"Zeitzone"</dt>
                        <dd>{plan.zone}</dd>
                        <dt>"In Drive bleiben"</dt>
                        <dd>{kept(plan.keep)}</dd>
                    </dl>
                })
            }}
            <div>
                <button class="button" on:click=open(BackupDialog::Plan)>"Ändern"</button>
            </div>
        </section>
        <section class="account-section login-service">
            <h2>"Verbindung"</h2>
            <p class="soft">
                "Die Backups liegen in Drive im Ordner „Event Planner Backups“. Du kannst ihn "
                "verschieben oder umbenennen."
            </p>
            <div class="tools">
                <button class="button" on:click=open(BackupDialog::Client)>"Zugang ändern"</button>
                <button class="button danger" on:click=open(BackupDialog::Disconnect)>
                    "Trennen"
                </button>
            </div>
        </section>
    }
}

fn kept(keep: u32) -> String {
    match keep {
        1 => "Nur das neueste Backup".to_owned(),
        _ => format!("Die {keep} neuesten Backups"),
    }
}

const CLIENT: &str = "drive-client";
const SECRET: &str = "drive-secret";

#[component]
fn ClientDialog(drive: Drive, page: Page) -> impl IntoView {
    let state = app_state();
    let known = drive.client.unwrap_or_default();
    let is_connected = drive.account.is_some();
    let is_restored = drive.is_restored;
    let client = RwSignal::new(known.clone());
    let secret = RwSignal::new(String::new());
    let known = StoredValue::new(known);
    let is_known =
        move || !known.read_value().is_empty() && known.get_value() == client.get().trim();
    let is_dirty = move |()| {
        known.get_value() != client.get_untracked() || !secret.read_untracked().is_empty()
    };
    let client_error = RwSignal::new(None::<String>);
    let secret_error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let origin = use_session().server.get_untracked();
    let close = move || page.dialog.set(None);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        problem.set(None);
        let has_client = !client.read_untracked().trim().is_empty();
        let has_secret = !secret.read_untracked().trim().is_empty() || untrack(is_known);
        client_error.set((!has_client).then(|| "Bitte trag die Client-ID ein.".to_owned()));
        secret_error.set((!has_secret).then(|| "Bitte trag das Client-Secret ein.".to_owned()));
        if !has_client || !has_secret {
            focus(if has_client { SECRET } else { CLIENT });
            return;
        }
        let redirect_url = format!("{origin}{CALLBACK_PATH}");
        sending.set(true);
        spawn_local(async move {
            let (id, secret) = (client.get_untracked(), secret.get_untracked());
            match drive::save_client(id.trim(), secret.trim(), &redirect_url).await {
                Ok(drive) => {
                    page.show(drive);
                    page.dialog.try_set(None);
                    state.notify("Zugang gespeichert.");
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(format!("Nicht gespeichert. {}", error.text())));
                }
            }
        });
    };
    view! {
        <DialogFrame title="Zugang aus der Google Cloud" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field id=CLIENT label="Client-ID" error=client_error>
                    <input
                        id=CLIENT
                        autocomplete="off"
                        autocapitalize="none"
                        {..described(CLIENT, client_error.into())}
                        bind:value=client
                    />
                </Field>
                <Field
                    id=SECRET
                    label="Client-Secret, bei Google „Clientschlüssel“"
                    error=secret_error
                >
                    <input
                        id=SECRET
                        type="password"
                        autocomplete="off"
                        {..described(SECRET, secret_error.into())}
                        bind:value=secret
                    />
                </Field>
                <p class="soft" hidden=move || !is_known()>
                    "Lässt du das Secret leer, bleibt das gespeicherte."
                </p>
                <p class="soft" hidden=move || !is_connected || is_known()>
                    "Mit einer anderen Client-ID musst du Google Drive danach neu verbinden. "
                    {(!is_restored)
                        .then_some(
                            "Google beendet dabei den Zugriff für alle Server, die das bisherige \
                             Projekt in der Google Cloud nutzen.",
                        )}
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=sending>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

const TIME: &str = "drive-time";
const KEEP: &str = "drive-keep";
const ZONE: &str = "drive-zone";

/// Wie viel Platz die Backups in Drive etwa brauchen.
fn estimate(keep: &str, size: Option<f64>) -> Option<String> {
    let keep: u32 = keep.trim().parse().ok().filter(|keep| *keep > 0)?;
    let size = size?;
    // Das neue liegt schon dort, bevor das älteste verschwindet.
    let total = megabytes(size * f64::from(keep + 1));
    Some(format!(
        "Ein Backup hat gerade {}. In Drive sind dafür bis zu {total} nötig.",
        megabytes(size)
    ))
}

#[component]
fn PlanDialog(drive: Drive, page: Page) -> impl IntoView {
    let state = app_state();
    let is_only_copy = drive.is_only_copy;
    let size = drive
        .newest_backup
        .or(drive.last_upload)
        .map(|backup| backup.size);
    let before = StoredValue::new(drive.plan.clone());
    let time = RwSignal::new(drive.plan.time);
    let zone = RwSignal::new(drive.plan.zone);
    let keep = RwSignal::new(drive.plan.keep.to_string());
    let days = RwSignal::new(drive.plan.weekdays);
    let is_dirty = move |()| {
        let before = before.read_value();
        before.time != time.get_untracked()
            || before.zone != zone.get_untracked()
            || before.keep.to_string() != keep.get_untracked()
            || before.weekdays != days.get_untracked()
    };
    let no_error = Signal::derive(|| None::<String>);
    let keep_error = RwSignal::new(None::<String>);
    // Wer die Zahl verbessert, soll den alten Hinweis nicht weiter sehen.
    Effect::new(move |_| {
        keep.track();
        keep_error.set(None);
    });
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || page.dialog.set(None);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        problem.set(None);
        let number = keep.read_untracked().trim().parse().ok();
        keep_error.set(
            number
                .is_none()
                .then(|| "Bitte trag eine Zahl von 1 bis 365 ein.".to_owned()),
        );
        let Some(keep) = number else {
            focus(KEEP);
            return;
        };
        let plan = Plan {
            time: time.get_untracked(),
            zone: zone.read_untracked().trim().to_owned(),
            weekdays: days.get_untracked(),
            keep,
        };
        sending.set(true);
        spawn_local(async move {
            match drive::save_plan(&plan).await {
                Ok(drive) => {
                    page.show(drive);
                    page.dialog.try_set(None);
                    state.notify("Zeiten gespeichert.");
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(format!("Nicht gespeichert. {}", error.text())));
                }
            }
        });
    };
    let day_boxes = (1..).zip(WEEKDAYS).map(move |(day, name)| {
        let toggle = move |event| {
            days.update(|days| {
                if event_target_checked(&event) {
                    days.insert(day);
                } else {
                    days.remove(&day);
                }
            });
        };
        view! {
            <label>
                <input
                    type="checkbox"
                    prop:checked=move || days.read().contains(&day)
                    on:change=toggle
                />
                {name}
            </label>
        }
    });
    view! {
        <DialogFrame title="Zeiten und Anzahl" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field id=TIME label="Uhrzeit" error=no_error>
                    <input id=TIME type="time" bind:value=time />
                </Field>
                <fieldset class="weekdays">
                    <legend>"An diesen Tagen"</legend>
                    {day_boxes.collect_view()}
                </fieldset>
                <p class="soft">
                    {if is_only_copy {
                        "Dann erstellt der Server ein Backup, lädt es hoch und löscht es bei sich."
                    } else {
                        "Entsteht zu dieser Zeit gerade ein neues Backup, wartet der Server darauf."
                    }}
                </p>
                <Field id=KEEP label="So viele Backups bleiben in Drive" error=keep_error>
                    <input
                        id=KEEP
                        type="number"
                        min="1"
                        max="365"
                        inputmode="numeric"
                        {..described(KEEP, keep_error.into())}
                        bind:value=keep
                    />
                </Field>
                <p class="soft">
                    {move || estimate(&keep.read(), size)}
                    " Ältere löscht der Server dort beim nächsten Hochladen endgültig."
                </p>
                <details>
                    <summary>"Zeitzone, meistens schon richtig"</summary>
                    <Field id=ZONE label="Zeitzone" error=no_error>
                        <input
                            id=ZONE
                            autocomplete="off"
                            autocapitalize="none"
                            bind:value=zone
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

/// Was „Trennen“ für andere Server bedeutet.
#[component]
fn DisconnectEffect(is_restored: bool) -> impl IntoView {
    if is_restored {
        return view! {
            <p>
                "Auf diesem Server ist ein Backup eingespielt. Deshalb endet nur seine eigene "
                "Verbindung. Andere Server laden weiter hoch."
            </p>
        }
        .into_any();
    }
    view! {
        <div class="warning">
            <p>
                <b>"Das trifft auch andere Server. "</b>
                "Google beendet den Zugriff für alle, die dasselbe Projekt in der Google Cloud "
                "nutzen, zum Beispiel den richtigen Server neben einem Testserver. Auch dort gibt "
                "es dann keine neuen Backups in Drive, bis jemand neu verbindet."
            </p>
        </div>
    }
    .into_any()
}

#[component]
fn DisconnectDialog(is_only_copy: bool, is_restored: bool, page: Page) -> impl IntoView {
    let state = app_state();
    let close = move || page.dialog.set(None);
    let disconnect = move |_| {
        page.run(async move {
            page.show(drive::disconnect().await?);
            page.dialog.try_set(None);
            state.notify("Google Drive ist getrennt.");
            Ok(())
        });
    };
    view! {
        <DialogFrame title="Google Drive trennen?" on_close=move |()| close()>
            <p>
                "Dieser Server lädt dann nichts mehr hoch. Was schon in Drive liegt, bleibt dort. "
                {if is_only_copy {
                    "Neue Backups gibt es erst wieder, wenn Google Drive verbunden ist."
                } else {
                    "Die Backups auf dem Server gehen normal weiter."
                }}
            </p>
            <DisconnectEffect is_restored />
            <p role="alert" class="problem">{page.problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button
                    type="button"
                    class="button danger"
                    disabled=page.sending
                    on:click=disconnect
                >
                    "Trennen"
                </button>
            </div>
        </DialogFrame>
    }
}

#[cfg(test)]
mod tests {
    use ep_core::WallTime;

    use super::*;
    use crate::api::backups::BackupFailure;

    fn connected() -> Drive {
        Drive {
            client: Some("client".to_owned()),
            account: Some("team@example.com".to_owned()),
            plan: Plan {
                time: "04:00".to_owned(),
                zone: "Europe/Berlin".to_owned(),
                weekdays: (1..=7).collect(),
                keep: 7,
            },
            is_only_copy: false,
            is_paused: false,
            is_restored: false,
            last_upload: None,
            next_upload_at: None,
            next_backup_at: None,
            newest_backup: None,
            is_creating: false,
            progress: None,
            failure: None,
        }
    }

    #[test]
    fn status_shows_what_matters_most() {
        let good = connected();
        assert_eq!(progress(&good).0, "Verbunden");
        let failed = Drive {
            failure: Some(BackupFailure {
                at: WallTime::from_unix_millis(1),
                reason: "Kein Platz.".to_owned(),
            }),
            ..good
        };
        let (state, text) = progress(&failed);
        assert_eq!(state, "Gescheitert");
        assert!(text.starts_with("Kein Platz. Der Server"), "{text}");
        let running = Drive {
            progress: Some((1e6, 4e6)),
            ..failed
        };
        let (state, text) = progress(&running);
        assert_eq!(state, "Lädt hoch");
        assert_eq!(text, "1,0 MB von 4,0 MB sind hochgeladen.");
        let creating = Drive {
            is_creating: true,
            ..running
        };
        assert_eq!(progress(&creating).0, "Backup entsteht");
        let paused = Drive {
            is_paused: true,
            ..creating
        };
        assert_eq!(progress(&paused).0, "Angehalten");
    }

    #[test]
    fn weekdays_are_named_in_order() {
        assert_eq!(weekdays(&(1..=7).collect()), "Jeden Tag");
        assert_eq!(weekdays(&[7, 1, 3].into()), "Mo, Mi, So");
    }

    #[test]
    fn estimate_includes_the_backup_that_comes_before_the_oldest_goes() {
        let text = estimate("7", Some(10e6)).unwrap();
        assert!(
            text.contains("10,0 MB") && text.contains("80,0 MB"),
            "{text}"
        );
        for (keep, size) in [
            ("", Some(1.0)),
            ("0", Some(1.0)),
            ("viele", Some(1.0)),
            ("7", None),
        ] {
            assert_eq!(estimate(keep, size), None);
        }
    }
}
