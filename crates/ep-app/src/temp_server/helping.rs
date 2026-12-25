//! Was dieses Gerät für andere zum Hauptserver weiterleitet und was die Person dazu
//! entschieden hat.

use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Id, LARGEST_BRIDGED_FILE, OnlineConsent, OnlineRequest};
use ep_json::{BridgeState, BrowserWay, CarriedShare, CarriedShares};
use ep_sync::{
    client::{Link, Status},
    lan::{WishAnswer, WishOf},
};

/// Was dieses Gerät über das Weiterleiten weiß.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Helping {
    pub(super) pc: Nearness,
    /// Was die Person entschieden hat. `None`, solange sie noch gefragt werden muss.
    pub(super) allowed: Option<bool>,
    /// Wem das Gerät gehört, das gerade weiterleitet.
    pub(super) through: Option<String>,
    /// Gehen darüber auch kleine Dateien?
    pub(super) takes_files: bool,
    /// Welche Tempshares anderer die Person hier erlaubt.
    pub(super) online: OnlineConsent,
    /// Wem die Geräte darin gehören.
    pub(super) names: BTreeMap<Id, String>,
    /// So viele Bytes gingen für Dateien schon über dieses Gerät, auch für kleine.
    pub(super) file_bytes: u64,
    /// So viele Geräte erreichen den Hauptserver gerade über diesen PC. `None`, wenn es
    /// nicht der festgelegte ist oder er ihn selbst nicht erreicht.
    pub(super) gateway: Option<u32>,
    /// Der PC fehlt, und jemand ohne Internet sucht ein Gerät wie dieses.
    pub(super) is_neighbour_needed: bool,
    /// Der Umweg geht über eine andere App und nicht über den PC.
    pub(super) is_through_neighbour: bool,
    /// Die Person am festgelegten PC möchte niemanden weiterreichen. Ohne ihr Zutun tut
    /// er es, denn dafür hat ihn ein Admin ausgewählt.
    pub(super) is_closed: bool,
    pub(super) are_browsers_allowed: bool,
    /// Unter diesen Adressen holen sich Browser die Proxy-Datei.
    pub(super) browser_addresses: Vec<String>,
    /// Projekte, deren Chat gerade über den temporären Server geht.
    pub(super) chats: BTreeSet<Id>,
    /// Gehen gerade auch Material und Wiki über den temporären Server?
    pub(super) has_material_and_wiki: bool,
    /// Gehen gerade auch GDTF-Ablage und Plugins über den temporären Server?
    pub(super) has_libraries: bool,
    /// Konten, an die Direktnachrichten gerade über den temporären Server gehen.
    pub(super) direct_messages: BTreeSet<Id>,
}

/// Wie nah dieses Gerät dem temporären Server ist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Nearness {
    #[default]
    Unknown,
    /// Er ist im Netz, aber dieses Gerät hat noch nicht angefragt.
    Seen,
    /// Die Anfrage ist noch offen.
    Waiting,
    Connected,
}

impl Helping {
    /// Ein neues Ja gilt noch für keinen Tempshare. Liefert, ob sich etwas ändert.
    pub(super) fn allow(&mut self, allowed: Option<bool>) -> bool {
        let is_new = self.allowed != allowed;
        if is_new {
            self.online.clear();
            self.file_bytes = 0;
        }
        self.allowed = allowed;
        is_new
    }

    pub(super) fn set_wishes(&mut self, wishes: Vec<WishOf>) {
        let requests = wishes
            .iter()
            .map(|WishOf { device, wish, .. }| OnlineRequest {
                device: *device,
                id: wish.id,
                files: wish.files,
                size: wish.size,
            });
        self.online.set_requests(requests.collect());
        self.names = wishes.into_iter().map(|of| (of.device, of.name)).collect();
    }

    pub(super) fn answers(&self) -> Vec<WishAnswer> {
        let answers = self.online.requests().filter_map(|(request, answer)| {
            Some(WishAnswer {
                id: request.id,
                allowed: answer?,
            })
        });
        answers.collect()
    }

    pub(super) fn carried(&self) -> CarriedShares {
        let requests = self.online.requests();
        let shares = requests.map(|(request, allowed)| CarriedShare {
            device: request.device.to_string(),
            id: request.id.to_string(),
            name: self.names.get(&request.device).cloned().unwrap_or_default(),
            files: request.files,
            size: request.size,
            allowed,
        });
        CarriedShares {
            shares: shares.collect(),
            bytes: self.file_bytes,
        }
    }

    pub(super) fn browser_way(&self) -> Option<BrowserWay> {
        (self.gateway.is_some() && !self.is_closed).then(|| BrowserWay {
            is_allowed: self.are_browsers_allowed,
            addresses: self.browser_addresses.clone(),
        })
    }

    pub(super) fn file_limit(&self, main_server: &Status) -> Option<u64> {
        let is_through = matches!(self.state(main_server), BridgeState::Through(_));
        (is_through && self.takes_files).then_some(LARGEST_BRIDGED_FILE)
    }

    pub(super) fn state(&self, main_server: &Status) -> BridgeState {
        if !matches!(main_server.link, Link::Online) {
            return BridgeState::Unused;
        }
        if main_server.is_detour {
            let name = self.through.clone().unwrap_or_default();
            return if main_server.is_sync_only {
                BridgeState::Through(name)
            } else {
                BridgeState::ThroughPc(name)
            };
        }
        match self.gateway {
            Some(_) if self.is_closed => return BridgeState::Closed,
            Some(0) => return BridgeState::Unused,
            Some(devices) => return BridgeState::Serving(devices),
            None => {}
        }
        match (self.pc, self.allowed) {
            (Nearness::Unknown, _) if !self.is_neighbour_needed => BridgeState::Unused,
            (_, None) => BridgeState::Offered,
            (_, Some(false)) => BridgeState::Declined,
            (Nearness::Unknown | Nearness::Connected, Some(true)) => BridgeState::Active,
            (Nearness::Seen | Nearness::Waiting, Some(true)) => BridgeState::Waiting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::main_server::tests::status, *};

    #[test]
    fn person_is_only_asked_when_someone_needs_this_device() {
        let main_server = status(Link::Online);
        let state = |pc, is_neighbour_needed, allowed| {
            let helping = Helping {
                pc,
                is_neighbour_needed,
                allowed,
                ..Helping::default()
            };
            helping.state(&main_server)
        };
        let answers = [None, Some(false), Some(true)];
        for answer in answers {
            let nobody = state(Nearness::Unknown, false, answer);
            assert_eq!(nobody, BridgeState::Unused);
        }
        assert_eq!(
            answers.map(|answer| state(Nearness::Unknown, true, answer)),
            [
                BridgeState::Offered,
                BridgeState::Declined,
                BridgeState::Active
            ]
        );
        // Ist der PC da, muss dort erst jemand zustimmen.
        let at_pc = state(Nearness::Seen, true, Some(true));
        assert_eq!(at_pc, BridgeState::Waiting);
    }
}
