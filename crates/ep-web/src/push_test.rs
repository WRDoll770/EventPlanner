//! Eine Testnachricht für dieses Gerät. Sie zeigt, woran es liegt, wenn keine
//! Benachrichtigung ankommt: am Server, am Push-Dienst oder am Gerät.

use std::time::Duration;

use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::push::{self, Tested},
    browser::sleep,
    notification::{expect_test, has_test_arrived, stop_expecting_test},
    push::is_iphone_or_ipad,
};

const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Danach steht auf der Seite, was zu prüfen ist.
const PATIENCE: Duration = Duration::from_secs(15);
/// So lange hebt der Dienst den Test auf. Kommt er noch, stimmt die Anzeige wieder.
const KEPT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Sending,
    /// Der Dienst hat angenommen, auf dem Gerät ist noch nichts eingetroffen.
    Waiting,
    Arrived,
    NotArrived,
    /// Der Dienst kennt das Gerät nicht mehr.
    Forgotten,
    Refused {
        status: u16,
        reason: Option<String>,
    },
    ServiceUnreachable,
    /// Der eigene Server hat gar nicht erst gefragt, mit dem Grund.
    Failed(String),
}

impl Outcome {
    fn new(answer: Tested) -> Self {
        match answer {
            Tested::Accepted => Self::Waiting,
            Tested::Refused {
                status: 404 | 410, ..
            } => Self::Forgotten,
            Tested::Refused { status, reason } => Self::Refused { status, reason },
            Tested::Unreachable => Self::ServiceUnreachable,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self, Self::Sending | Self::Waiting)
    }

    fn text(&self) -> String {
        match self {
            Self::Sending => "Der Server schickt die Testnachricht …".to_owned(),
            Self::Waiting => {
                "Der Dienst hat sie angenommen. Jetzt muss sie hier noch ankommen …".to_owned()
            }
            Self::Arrived => "Die Testnachricht ist angekommen. Hast du keine Benachrichtigung \
                              gesehen, blendet dein Gerät sie aus. Sieh dann in seinen \
                              Einstellungen nach, ob Mitteilungen erlaubt sind und ob „Nicht \
                              stören“ oder ein Fokus an ist."
                .to_owned(),
            Self::NotArrived => "Der Dienst hat die Testnachricht angenommen, aber hier ist sie \
                                 nicht angekommen. Das kannst du prüfen:"
                .to_owned(),
            Self::Forgotten => "Der Dienst kennt dieses Gerät nicht mehr. Schalte die \
                                Benachrichtigungen hier wieder ein."
                .to_owned(),
            Self::Refused { status, reason } => {
                let reason = reason.as_ref().map(|reason| format!(", „{reason}“"));
                let reason = reason.unwrap_or_default();
                let advice = if *status == 429 || *status >= 500 {
                    "Versuch es später noch einmal."
                } else {
                    "Das liegt nicht an deinem Gerät. Gib einem Admin Bescheid."
                };
                format!("Der Dienst lehnt die Testnachricht ab (Status {status}{reason}). {advice}")
            }
            Self::ServiceUnreachable => "Der Server erreicht den Dienst nicht. Das liegt nicht an \
                                         deinem Gerät. Gib einem Admin Bescheid: Der Server \
                                         braucht dafür Internet."
                .to_owned(),
            Self::Failed(reason) => reason.clone(),
        }
    }
}

/// Der Knopf für den Test und darunter, was dabei herauskam.
#[component]
pub fn PushTest(
    /// Ist es auf diesem Gerät eingeschaltet?
    #[prop(into)]
    is_on: Signal<bool>,
    /// Geht gerade nichts, zum Beispiel ohne Verbindung?
    #[prop(into)]
    is_off: Signal<bool>,
    /// Der Dienst kennt das Gerät nicht mehr, und der Server hat es gelöscht.
    #[prop(into)]
    on_forgotten: Callback<()>,
) -> impl IntoView {
    let outcome = RwSignal::new(None::<Outcome>);
    // Ein neuer Test oder das Ausschalten beendet das Warten auf den vorigen.
    let number = RwSignal::new(0_u32);
    Effect::new(move |was_on: Option<bool>| {
        let is_on = is_on.get();
        let is_forgotten = outcome.with_untracked(|now| *now == Some(Outcome::Forgotten));
        if was_on.is_some_and(|was_on| was_on != is_on) && (is_on || !is_forgotten) {
            number.update(|number| *number += 1);
            outcome.set(None);
            stop_expecting_test();
        }
        is_on
    });
    let is_running = move || outcome.with(|now| now.as_ref().is_some_and(Outcome::is_running));
    let start = move |_| {
        if is_running() {
            return;
        }
        number.update(|number| *number += 1);
        let mine = number.get_untracked();
        let show = move |new: Outcome| {
            if number.try_get_untracked() == Some(mine) {
                outcome.try_set(Some(new));
            }
        };
        show(Outcome::Sending);
        // Schon jetzt, denn sie kann vor der Antwort des Servers da sein.
        expect_test();
        spawn_local(async move {
            let new = match push::test().await {
                Ok(answer) => Outcome::new(answer),
                Err(error) => Outcome::Failed(error.text()),
            };
            let (is_waiting, is_forgotten) = (new == Outcome::Waiting, new == Outcome::Forgotten);
            show(new);
            if is_forgotten {
                on_forgotten.run(());
            }
            let mut waited = Duration::ZERO;
            // Endet auch, wenn die Person die Seite „Chat“ verlässt.
            while is_waiting && waited < KEPT && number.try_get_untracked() == Some(mine) {
                if has_test_arrived() {
                    show(Outcome::Arrived);
                    break;
                }
                if waited == PATIENCE {
                    show(Outcome::NotArrived);
                }
                sleep(LOOK_EVERY).await;
                waited += LOOK_EVERY;
            }
            // Ein neuerer Test wartet vielleicht noch auf seine Nachricht.
            if number.try_get_untracked().is_none_or(|now| now == mine) {
                stop_expecting_test();
            }
        });
    };
    let is_disabled = move || is_off.get() || is_running();
    let advice = move || {
        let is_missing = outcome.with(|now| *now == Some(Outcome::NotArrived));
        is_missing.then(|| {
            let settings = if is_iphone_or_ipad() {
                "Sind in den Einstellungen des Geräts unter „Mitteilungen“ welche für den Event \
                 Planner erlaubt?"
            } else {
                "Darf der Browser in den Einstellungen des Geräts benachrichtigen?"
            };
            view! {
                <ul>
                    <li>"Hat das Gerät Internet? Manche Firmennetze sperren den Dienst."</li>
                    <li>{settings}</li>
                    <li>"Hilft das nicht, schalte es hier aus und wieder ein."</li>
                </ul>
            }
        })
    };
    view! {
        <Show when=move || is_on.get()>
            <button class="button" disabled=is_disabled on:click=start>"Testnachricht schicken"</button>
        </Show>
        <div role="status">
            {move || outcome.get().map(|now| view! { <p>{now.text()}</p> })}
            {advice}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(status: u16, reason: Option<&str>) -> String {
        let reason = reason.map(str::to_owned);
        Outcome::new(Tested::Refused { status, reason }).text()
    }

    #[test]
    fn a_refusal_names_status_and_reason() {
        let text = refused(403, Some("BadJwtToken"));
        assert!(text.contains("(Status 403, „BadJwtToken“)"), "{text}");
        assert!(text.contains("Admin"), "{text}");
        let text = refused(400, None);
        assert!(text.contains("(Status 400)"), "{text}");
        for status in [429, 500, 503] {
            assert!(refused(status, None).contains("später"), "{status}");
        }
    }

    #[test]
    fn a_forgotten_device_must_be_turned_on_again() {
        for status in [404, 410] {
            assert!(refused(status, Some("Unregistered")).contains("wieder ein"));
        }
    }
}
