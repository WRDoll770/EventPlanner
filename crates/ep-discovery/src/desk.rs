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
}

impl JoinDesk {
    pub fn new() -> Self {
        Self::default()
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
                })
            })
            .collect()
    }

    /// Meldet, wenn sich an [`JoinDesk::devices`] etwas geändert haben kann.
    pub fn changes(&self) -> Changes {
        Changes(self.list.subscribe())
    }

    pub fn accept(&self, device: Id) -> Result<(), JoinError> {
        // Ohne sicheren Zufall darf niemand hereinkommen.
        let mut secret = [0; 16];
        SystemRandom::new()
            .fill(&mut secret)
            .expect("das Betriebssystem liefert keinen Zufall");
        self.change(|registry| registry.accept(device, u128::from_ne_bytes(secret)))?;
        Ok(())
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

    pub fn allows(&self, token: &SessionToken) -> bool {
        // Ohne Liste kann niemand mehr rauswerfen. Dann darf auch niemand bleiben.
        self.list.has_changed().is_ok()
            && self.list.borrow().registry.allows_data(self.device, token)
    }

    /// Wartet, bis das Gerät mit diesem Token keine Daten mehr bekommen darf.
    pub async fn revoked(mut self, token: SessionToken) {
        let device = self.device;
        let _ = self
            .list
            .wait_for(|list| !list.registry.allows_data(device, &token))
            .await;
    }
}
