//! Wer sich mit dem temporären Server verbinden darf. Die Regeln stehen in
//! `ep-core`, hier kommen die Namen dazu und das Warten auf eine Entscheidung.

use std::{collections::BTreeMap, sync::Arc};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use ep_core::{AccountName, DevicePass, Id, JoinError, JoinRegistry, JoinState, SessionToken};
use tokio::sync::watch;

/// Die Liste der Geräte für den lokalen Admin.
///
/// Kopien zeigen auf dieselbe Liste. Der Aufrufer stellt sicher, dass nur der
/// lokale Admin entscheidet.
#[derive(Clone, Debug, Default)]
pub struct JoinDesk {
    list: Arc<watch::Sender<List>>,
}

#[derive(Debug, Default)]
struct List {
    registry: JoinRegistry,
    /// Zu wem ein Gerät nach seinem zuletzt gezeigten Ausweis gehört.
    owners: BTreeMap<Id, Owner>,
}

impl List {
    fn allows(&self, device: Id, token: Option<&SessionToken>) -> bool {
        match token {
            Some(token) => self.registry.allows_data(device, token),
            None => self.registry.state(device) != Some(JoinState::Blocked),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Owner {
    account: Id,
    name: AccountName,
}

/// Ein Gerät, das angefragt hat oder über das schon entschieden ist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoiningDevice {
    pub device: Id,
    pub account: Id,
    pub name: AccountName,
    pub state: JoinState,
    /// Kommt das Gerät auch beim nächsten Ausfall ohne neue Anfrage herein? Nur wer
    /// angenommen ist, kann gemerkt sein.
    pub is_remembered: bool,
}

impl JoinDesk {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stellt die Liste nach einem Neustart wieder her, siehe [`JoinDesk::devices`].
    ///
    /// Wer angenommen war, bleibt es. Die alten Token gelten trotzdem nicht mehr.
    pub fn restore(devices: impl IntoIterator<Item = JoiningDevice>) -> Self {
        let mut list = List::default();
        for JoiningDevice {
            device,
            account,
            name,
            state,
            is_remembered,
        } in devices
        {
            let registry = &mut list.registry;
            // Bei einer frischen Liste scheitert keiner dieser Schritte.
            let restored = match state {
                JoinState::Requested => registry.request(device).map(drop),
                JoinState::Accepted => registry.request(device).and_then(|_| {
                    let secret = new_secret();
                    if is_remembered {
                        registry.accept(device, secret).map(drop)
                    } else {
                        registry.accept_once(device, secret).map(drop)
                    }
                }),
                JoinState::Rejected => registry
                    .request(device)
                    .and_then(|_| registry.reject(device)),
                JoinState::Blocked => {
                    registry.block(device);
                    Ok(())
                }
            };
            if restored.is_ok() {
                list.owners.insert(device, Owner { account, name });
            }
        }
        Self {
            list: Arc::new(watch::Sender::new(list)),
        }
    }

    pub fn devices(&self) -> Vec<JoiningDevice> {
        let list = self.list.borrow();
        list.owners
            .iter()
            .filter_map(|(device, owner)| {
                Some(JoiningDevice {
                    device: *device,
                    account: owner.account,
                    name: owner.name.clone(),
                    state: list.registry.state(*device)?,
                    is_remembered: list.registry.is_remembered(*device),
                })
            })
            .collect()
    }

    /// Meldet, wenn sich an [`JoinDesk::devices`] etwas geändert haben kann.
    pub fn changes(&self) -> Changes {
        Changes(self.list.subscribe())
    }

    pub fn accept(&self, device: Id) -> Result<(), JoinError> {
        self.change(|registry| registry.accept(device, new_secret()))?;
        Ok(())
    }

    /// Wie [`JoinDesk::accept`], aber nur bis [`JoinDesk::forget_once`].
    pub fn accept_once(&self, device: Id) -> Result<(), JoinError> {
        self.change(|registry| registry.accept_once(device, new_secret()))?;
        Ok(())
    }

    /// Ein neuer Ausfall beginnt. Wer nur für den letzten angenommen war, muss neu
    /// anfragen.
    pub fn forget_once(&self) {
        self.change(JoinRegistry::forget_once);
    }

    /// Lehnt eine Anfrage ab oder nimmt eine Annahme zurück.
    pub fn reject(&self, device: Id) -> Result<(), JoinError> {
        self.change(|registry| registry.reject(device))
    }

    pub fn block(&self, device: Id) {
        self.change(|registry| registry.block(device));
    }

    pub fn unblock(&self, device: Id) -> Result<(), JoinError> {
        self.change(|registry| registry.unblock(device))
    }

    /// Trennt alle. Wer wieder herein will, muss neu anfragen.
    pub fn kick_all(&self) {
        self.change(JoinRegistry::kick_all);
    }

    fn change<T>(&self, change: impl FnOnce(&mut JoinRegistry) -> T) -> T {
        let mut result = None;
        self.list
            .send_modify(|list| result = Some(change(&mut list.registry)));
        result.expect("`send_modify` ruft die Funktion immer auf")
    }

    /// Ein Gerät mit geprüftem Schlüssel und Ausweis ist da.
    pub(crate) fn arrive(&self, device: Id, pass: &DevicePass, ask: bool) -> Seat {
        self.list.send_modify(|list| {
            if ask {
                // Bei einer Sperre bleibt es dabei. Das zeigt danach der Zustand.
                let _ = list.registry.request(device);
            }
            if list.registry.state(device).is_some() {
                let owner = Owner {
                    account: pass.account,
                    name: pass.name.clone(),
                };
                list.owners.insert(device, owner);
            }
        });
        Seat {
            device,
            list: self.list.subscribe(),
        }
    }
}

fn new_secret() -> u128 {
    let mut secret = [0; 16];
    // Ohne sicheren Zufall darf niemand hereinkommen.
    SystemRandom::new()
        .fill(&mut secret)
        .expect("das Betriebssystem liefert keinen Zufall");
    u128::from_ne_bytes(secret)
}

/// Wartet auf Änderungen an der Liste.
#[derive(Clone, Debug)]
pub struct Changes(watch::Receiver<List>);

impl Changes {
    /// Endet mit `false`, wenn es die Liste nicht mehr gibt.
    pub async fn next(&mut self) -> bool {
        self.0.changed().await.is_ok()
    }
}

/// Der Blick eines einzelnen Geräts auf die Liste.
#[derive(Clone, Debug)]
pub(crate) struct Seat {
    device: Id,
    list: watch::Receiver<List>,
}

/// Wie es gerade um das Gerät steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Open,
    Accepted(SessionToken),
    Rejected,
    Blocked,
    NotAsked,
}

impl Seat {
    pub fn decision(&self) -> Decision {
        let registry = &self.list.borrow().registry;
        match (registry.state(self.device), registry.token(self.device)) {
            (Some(JoinState::Accepted), Some(token)) => Decision::Accepted(token),
            (Some(JoinState::Requested), _) => Decision::Open,
            (Some(JoinState::Rejected), _) => Decision::Rejected,
            (Some(JoinState::Blocked), _) => Decision::Blocked,
            (Some(JoinState::Accepted) | None, _) => Decision::NotAsked,
        }
    }

    /// Wartet, bis die Anfrage nicht mehr offen ist.
    pub async fn decided(&mut self) {
        let device = self.device;
        let still_open = |list: &List| list.registry.state(device) == Some(JoinState::Requested);
        // Ohne Liste gibt es auch keine Entscheidung mehr. Das sieht man am Zustand.
        let _ = self.list.wait_for(|list| !still_open(list)).await;
    }

    /// Darf das Gerät bleiben? Ohne Token kam es herein, ohne angenommen zu sein. Dann
    /// darf es bleiben, bis es jemand sperrt.
    pub fn allows(&self, token: Option<&SessionToken>) -> bool {
        // Ohne Liste kann niemand mehr rauswerfen. Dann darf auch niemand bleiben.
        self.list.has_changed().is_ok() && self.list.borrow().allows(self.device, token)
    }

    /// Wartet, bis das Gerät nach denselben Regeln nicht mehr bleiben darf.
    pub async fn revoked(mut self, token: Option<SessionToken>) {
        let device = self.device;
        let _ = self
            .list
            .wait_for(|list| !list.allows(device, token.as_ref()))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_list_keeps_every_decision_but_no_token() {
        let id = Id::from_u128;
        let known = |number, state| JoiningDevice {
            device: id(number),
            account: id(number + 10),
            name: AccountName::new("Alex").unwrap(),
            state,
            is_remembered: state == JoinState::Accepted,
        };
        let devices = vec![
            known(1, JoinState::Requested),
            known(2, JoinState::Accepted),
            known(3, JoinState::Rejected),
            known(4, JoinState::Blocked),
            JoiningDevice {
                is_remembered: false,
                ..known(5, JoinState::Accepted)
            },
        ];
        let first = JoinDesk::restore(devices.clone());
        let second = JoinDesk::restore(first.devices());
        assert_eq!(second.devices(), devices);

        let token = |desk: &JoinDesk| desk.list.borrow().registry.token(id(2)).unwrap();
        let old = token(&first);
        assert_ne!(old, token(&second));
        assert!(!second.list.borrow().registry.allows_data(id(2), &old));
    }
}
