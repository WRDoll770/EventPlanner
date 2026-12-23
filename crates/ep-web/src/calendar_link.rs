//! Der persönliche Link, über den Kalender-Apps die Projekte abonnieren.

use ep_core::WallTime;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::{ApiError, calendar_link},
    copy_row::CopyRow,
    dialog::DialogFrame,
    form::focus,
    labels::time_text,
    session::use_session,
    state::app_state,
};

/// Die ganze Adresse eines gerade angelegten Links.
///
/// Der Server zeigt sie nie wieder. Deshalb liegt sie bei der Seite und bleibt
/// auch stehen, wenn die Verbindung abbricht.
pub type FreshLink = RwSignal<Option<String>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Question {
    Renew,
    TurnOff,
}

#[derive(Clone, Copy)]
struct Link {
    /// Außen `None`, solange der Server nicht geantwortet hat.
    created_at: RwSignal<Option<Option<WallTime>>>,
    problem: RwSignal<Option<String>>,
    asks: RwSignal<Option<Question>>,
    fresh: FreshLink,
}

impl Link {
    async fn load(self) {
        // Die Seite kann inzwischen zu sein.
        match calendar_link::created_at().await {
            Ok(created_at) => {
                self.problem.try_set(None);
                self.created_at.try_set(Some(created_at));
            }
            Err(error) => {
                self.problem.try_set(Some(error.text()));
            }
        }
    }

    async fn create(self, server: &str) -> Result<(), String> {
        let result = calendar_link::create().await;
        // Auch nach einem Fehler: Ging nur die Antwort verloren, gibt es jetzt
        // einen Link, den niemand kennt, und der alte gilt nicht mehr.
        self.load().await;
        let path = result.map_err(|error| match error {
            ApiError::Unreachable => "Der Server hat nicht geantwortet. Leg den Link noch einmal \
                                      an oder erneuere ihn."
                .to_owned(),
            _ => format!("Nicht angelegt. {}", error.text()),
        })?;
        self.fresh.try_set(Some(format!("{server}{path}")));
        Ok(())
    }
}

#[component]
pub fn CalendarLinkSection(fresh: FreshLink) -> impl IntoView {
    let link = Link {
        created_at: RwSignal::new(None),
        problem: RwSignal::new(None),
        asks: RwSignal::new(None),
        fresh,
    };
    spawn_local(link.load());
    view! {
        <section class="account-section">
            <h2>"Kalender abonnieren"</h2>
            <p class="soft">
                "Mit einem Link zeigen auch Apps die Projekte, die kein App-Passwort kennen, zum "
                "Beispiel Google Kalender und Outlook. Sie laden Änderungen von selbst nach."
            </p>
            <p>
                <b>"Gib den Link nicht weiter."</b>
                " Wer ihn kennt, sieht ohne Anmeldung alle deine Projekte mit Location und Notiz."
            </p>
            {move || {
                link.problem
                    .get()
                    .map(|text| {
                        view! {
                            <div class="alert" role="alert">
                                <p>{text}</p>
                                <button class="button" on:click=move |_| spawn_local(link.load())>
                                    "Noch einmal versuchen"
                                </button>
                            </div>
                        }
                    })
            }}
            {move || match link.created_at.get() {
                None if link.problem.read().is_some() => None,
                None => Some(view! { <p class="soft">"Wird geladen …"</p> }.into_any()),
                Some(None) => Some(view! { <CreateButton link /> }.into_any()),
                Some(Some(created_at)) => Some(view! { <Existing link created_at /> }.into_any()),
            }}
            {move || link.asks.get().map(|question| view! { <ConfirmDialog question link /> })}
        </section>
    }
}

#[component]
fn CreateButton(link: Link) -> impl IntoView {
    let session = use_session();
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let create = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = link.create(&session.server.get_untracked()).await;
            sending.try_set(false);
            problem.try_set(result.err());
        });
    };
    view! {
        <p role="alert" class="problem">{problem}</p>
        <div>
            <button class="button primary" disabled=sending on:click=create>
                "Link anlegen"
            </button>
        </div>
    }
}

#[component]
fn Existing(link: Link, created_at: WallTime) -> impl IntoView {
    view! {
        <p>
            {format!("Dein Link gilt seit {}. ", time_text(created_at))}
            "Hast du ihn nicht mehr, erneuere ihn."
        </p>
        <div class="head">
            <button class="button" on:click=move |_| link.asks.set(Some(Question::Renew))>
                "Link erneuern"
            </button>
            <button class="button danger" on:click=move |_| link.asks.set(Some(Question::TurnOff))>
                "Link abschalten"
            </button>
        </div>
    }
}

#[component]
fn ConfirmDialog(question: Question, link: Link) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || link.asks.set(None);
    let (title, text, action) = match question {
        Question::Renew => (
            "Link erneuern?",
            "Du bekommst einen neuen Link. Der alte gilt dann sofort nicht mehr, trag also in \
             allen Kalender-Apps den neuen ein.",
            "Erneuern",
        ),
        Question::TurnOff => (
            "Link abschalten?",
            "Kalender-Apps bekommen darüber keine Änderungen mehr. Schon geladene Termine \
             können dort stehen bleiben, bis du das Abo entfernst.",
            "Abschalten",
        ),
    };
    let confirm = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = match question {
                Question::Renew => link.create(&session.server.get_untracked()).await,
                Question::TurnOff => match calendar_link::remove().await {
                    Ok(()) => {
                        link.fresh.try_set(None);
                        state.notify("Der Link gilt nicht mehr.");
                        link.load().await;
                        Ok(())
                    }
                    Err(error) => Err(format!("Nicht abgeschaltet. {}", error.text())),
                },
            };
            sending.try_set(false);
            match result {
                Ok(()) => {
                    link.asks.try_set(None);
                }
                Err(text) => {
                    problem.try_set(Some(text));
                }
            }
        });
    };
    view! {
        <DialogFrame title on_close=move |()| close()>
            <p>{text}</p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button type="button" class="button danger" disabled=sending on:click=confirm>
                    {action}
                </button>
            </div>
        </DialogFrame>
    }
}

const FRESH_TITLE: &str = "fresh-link";

/// Zeigt den neuen Link, bis die Person „Fertig“ drückt.
#[component]
pub fn FreshLinkCard(fresh: FreshLink) -> impl IntoView {
    move || {
        fresh.get().map(|address| {
            // Sonst übersieht man auf dem Handy, dass sich oben etwas getan hat.
            Effect::new(|| focus(FRESH_TITLE));
            view! {
                <section class="fresh-login" aria-labelledby=FRESH_TITLE>
                    <h2 id=FRESH_TITLE tabindex="-1">"Dein Link zum Abonnieren"</h2>
                    <p>
                        <b>"Diesen Link siehst du nur jetzt."</b>
                        " Trag ihn gleich in deinen Kalender-Apps ein und gib ihn nicht weiter. "
                        "Wer ihn kennt, sieht alle deine Projekte."
                    </p>
                    <dl class="copy-rows">
                        <CopyRow name="Link" value=address />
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

/// Die Wege stehen so in den Anleitungen der Hersteller, Stand Dezember 2026.
const STEPS: [(&str, &[&str]); 4] = [
    (
        "iPhone und iPad",
        &[
            "Öffne den Kalender und tippe auf „Kalender“, dann auf „Kalender hinzufügen“.",
            "Wähle „Kalenderabonnement hinzufügen“.",
            "Füg den Link ein und tippe auf „Suchen“.",
        ],
    ),
    (
        "Mac",
        &[
            "Öffne den Kalender und im Menü „Ablage“ den Punkt „Neues Kalenderabonnement“.",
            "Füg den Link ein und klick auf „Abonnieren“.",
        ],
    ),
    (
        "Google Kalender und Android",
        &[
            "Öffne Google Kalender am Computer im Browser. In der App geht es nicht.",
            "Klick links neben „Weitere Kalender“ auf das Plus und dann auf „Per URL“.",
            "Füg den Link ein und klick auf „Kalender hinzufügen“.",
            "Danach steht der Kalender auch in der App auf dem Handy.",
        ],
    ),
    (
        "Outlook",
        &[
            "Öffne Outlook im Browser und darin den Kalender.",
            "Klick auf „Kalender hinzufügen“ und dann auf „Vom Web abonnieren“.",
            "Füg den Link ein und klick auf „Importieren“.",
            "Bis Outlook Änderungen zeigt, kann es länger als einen Tag dauern.",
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
