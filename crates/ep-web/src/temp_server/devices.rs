//! Am PC: Geräte hereinlassen, sperren und rauswerfen.

use ep_web_store::app::{self, DeviceDecision, LocalDevice, LocalDeviceState, TempServerState};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{dialog::DialogFrame, session::use_session, state::app_state};

const fn state_text(state: LocalDeviceState) -> &'static str {
    match state {
        LocalDeviceState::Requested => "Möchte herein",
        LocalDeviceState::Accepted => "Darf herein",
        LocalDeviceState::Rejected => "Abgelehnt, darf noch einmal anfragen",
        LocalDeviceState::Blocked => "Gesperrt, kann nicht mehr anfragen",
    }
}

/// Was gerade möglich ist, das Wichtigste zuerst.
const fn decisions(state: LocalDeviceState) -> &'static [(DeviceDecision, &'static str)] {
    match state {
        LocalDeviceState::Requested => &[
            (DeviceDecision::Accept, "Hereinlassen"),
            (DeviceDecision::Reject, "Ablehnen"),
            (DeviceDecision::Block, "Sperren"),
        ],
        LocalDeviceState::Accepted => &[
            (DeviceDecision::Reject, "Rauswerfen"),
            (DeviceDecision::Block, "Sperren"),
        ],
        LocalDeviceState::Rejected => &[(DeviceDecision::Block, "Sperren")],
        LocalDeviceState::Blocked => &[(DeviceDecision::Unblock, "Entsperren")],
    }
}

/// Offene Anfragen stehen oben, sonst zählt der Name.
fn sorted(mut devices: Vec<LocalDevice>) -> Vec<LocalDevice> {
    devices.sort_by_cached_key(|device| {
        let is_settled = device.state != LocalDeviceState::Requested;
        (is_settled, device.name.to_lowercase(), device.id.clone())
    });
    devices
}

#[component]
pub fn Devices() -> impl IntoView {
    let session = use_session();
    let asks_to_kick = RwSignal::new(false);
    let is_hosting =
        Memo::new(move |_| session.temp_server.read().state == TempServerState::Hosting);
    let ids = Memo::new(move |_| {
        let devices = sorted(session.temp_server.read().devices.clone());
        devices
            .into_iter()
            .map(|device| device.id)
            .collect::<Vec<_>>()
    });
    let has_accepted = Memo::new(move |_| {
        let temp_server = session.temp_server.read();
        let mut devices = temp_server.devices.iter();
        devices.any(|device| device.state == LocalDeviceState::Accepted)
    });
    view! {
        <section class="devices">
            <div class="head">
                <h2>"Geräte an diesem PC"</h2>
                <Show when=move || has_accepted.get()>
                    <button class="button" on:click=move |_| asks_to_kick.set(true)>
                        "Alle rauswerfen"
                    </button>
                </Show>
            </div>
            <p class="soft">
                {move || {
                    if is_hosting.get() {
                        "Dieser PC ist gerade der temporäre Server. Wer hier sitzt, entscheidet, \
                         welche Geräte herein dürfen. Rechte in Projekten ändern sich dadurch nicht."
                    } else {
                        "Dieser PC ist gerade nicht der temporäre Server. Deine Entscheidungen \
                         gelten beim nächsten Mal weiter."
                    }
                }}
            </p>
            <Show when=move || ids.read().is_empty()>
                <p class="empty">"Noch hat kein Gerät angefragt."</p>
            </Show>
            <ul class="people">
                <For each=move || ids.get() key=|id| id.clone() let:id>
                    <DeviceRow id />
                </For>
            </ul>
        </section>
        <Show when=move || asks_to_kick.get()>
            <KickDialog on_close=move |()| asks_to_kick.set(false) />
        </Show>
    }
}

#[component]
fn DeviceRow(id: String) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let row = NodeRef::<html::Li>::new();
    let sending = RwSignal::new(false);
    let device = {
        let id = id.clone();
        Memo::new(move |_| {
            let temp_server = session.temp_server.read();
            let mut devices = temp_server.devices.iter();
            devices.find(|device| device.id == id).cloned()
        })
    };
    // Mit der Entscheidung verschwinden ihre Knöpfe, und die Zeile wandert
    // vielleicht. Der Tastaturfokus soll trotzdem bei diesem Gerät bleiben.
    let has_decided = StoredValue::new(false);
    Effect::new(move || {
        device.track();
        if has_decided.get_value() {
            has_decided.set_value(false);
            request_animation_frame(move || {
                if let Some(row) = row.try_get_untracked().flatten() {
                    let _ = row.focus();
                }
            });
        }
    });
    let id = StoredValue::new(id);
    let decide = move |decision| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        has_decided.set_value(true);
        spawn_local(async move {
            let result = app::decide_device(&id.get_value(), decision).await;
            sending.try_set(false);
            match result {
                Ok(()) => state.alert.set(None),
                Err(error) => {
                    has_decided.try_set_value(false);
                    // Gilt vielleicht trotzdem schon, nur nicht nach einem Neustart.
                    state
                        .alert
                        .set(Some(format!("Das hat nicht ganz geklappt. {error}")));
                }
            }
        });
    };
    let buttons = move |device: &LocalDevice| {
        let name = device.name.clone();
        let decisions = decisions(device.state).iter();
        decisions
            .map(move |(decision, label)| {
                let decision = *decision;
                view! {
                    <button
                        class="button"
                        class:primary=decision == DeviceDecision::Accept
                        aria-label=format!("{label}: {name}")
                        on:click=move |_| decide(decision)
                    >
                        {*label}
                    </button>
                }
            })
            .collect_view()
    };
    view! {
        <li class="person" node_ref=row tabindex="-1">
            <div class="head">
                {move || {
                    device
                        .get()
                        .map(|device| {
                            view! {
                                <div class="row-text">
                                    <h3>{device.name.clone()}</h3>
                                    <span>{state_text(device.state)}</span>
                                </div>
                                {buttons(&device)}
                            }
                        })
                }}
            </div>
        </li>
    }
}

#[component]
fn KickDialog(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let kick = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = app::kick_all_devices().await;
            sending.try_set(false);
            match result {
                Ok(()) => {
                    on_close.try_run(());
                    state.notify("Alle Geräte sind getrennt.");
                }
                Err(error) => {
                    problem.try_set(Some(error.to_string()));
                }
            }
        });
    };
    view! {
        <DialogFrame title="Alle Geräte rauswerfen?" on_close>
            <p>
                "Alle Verbindungen zu diesem PC enden sofort. Wer wieder herein will, muss neu "
                "anfragen. Niemand verliert dabei Änderungen, und Sperren bleiben."
            </p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| on_close.run(())>
                    "Abbrechen"
                </button>
                <button type="button" class="button danger" disabled=sending on:click=kick>
                    "Alle rauswerfen"
                </button>
            </div>
        </DialogFrame>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_come_first_and_then_names() {
        let device = |id: &str, name: &str, state| LocalDevice {
            id: id.to_owned(),
            name: name.to_owned(),
            state,
        };
        let devices = sorted(vec![
            device("1", "zoe", LocalDeviceState::Accepted),
            device("2", "Alex", LocalDeviceState::Blocked),
            device("3", "Robin", LocalDeviceState::Requested),
        ]);
        let ids: Vec<_> = devices.iter().map(|device| device.id.as_str()).collect();
        assert_eq!(ids, ["3", "2", "1"]);
    }
}
