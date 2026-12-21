use std::net::SocketAddr;

use ep_core::Id;

use crate::{CheckError, Sighting};

/// Merkt sich, unter welcher Adresse ein bekanntes Gerät zuletzt bestätigt wurde.
///
/// Die Prüfung kommt als Funktion von außen, darum lässt sich diese Regel ohne
/// Netz testen.
#[derive(Clone, Debug)]
pub struct Follower {
    id: Id,
    address: Option<SocketAddr>,
}

/// Was eine Meldung bewirkt hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Die Meldung nennt eine andere Kennung.
    OtherDevice,
    /// Das Gerät ist weiter unter der bekannten Adresse erreichbar.
    Unchanged,
    /// Das Gerät hat unter einer anderen Adresse seinen Schlüssel bewiesen.
    Moved {
        from: Option<SocketAddr>,
        to: SocketAddr,
    },
    /// Keine Adresse wurde bestätigt, die bekannte bleibt gespeichert.
    /// `wrong_key` sagt, ob jemand mit falschem Schlüssel geantwortet hat.
    NotConfirmed { wrong_key: bool },
}

impl Follower {
    /// `address` ist die gespeicherte Adresse vom letzten Mal, falls es eine gibt.
    pub fn new(id: Id, address: Option<SocketAddr>) -> Self {
        Self { id, address }
    }

    pub fn address(&self) -> Option<SocketAddr> {
        self.address
    }

    /// Verarbeitet eine Meldung aus dem Netz.
    ///
    /// Die bekannte Adresse wird zuerst geprüft. Solange das Gerät dort
    /// antwortet, kann eine fremde Meldung mit kopierter Kennung nichts ändern.
    pub fn observe(
        &mut self,
        sighting: &Sighting,
        mut check: impl FnMut(Id, SocketAddr) -> Result<(), CheckError>,
    ) -> Change {
        if sighting.id != self.id {
            return Change::OtherDevice;
        }

        let mut wrong_key = false;
        let new_addresses = sighting
            .addresses
            .iter()
            .copied()
            .filter(|address| Some(*address) != self.address);
        for address in self.address.into_iter().chain(new_addresses) {
            match check(self.id, address) {
                Ok(()) if Some(address) == self.address => return Change::Unchanged,
                Ok(()) => {
                    let from = self.address.replace(address);
                    return Change::Moved { from, to: address };
                }
                Err(CheckError::WrongKey) => wrong_key = true,
                Err(_) => {}
            }
        }
        Change::NotConfirmed { wrong_key }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    const ID: Id = Id::from_u128(7);

    fn address(last: u8) -> SocketAddr {
        ([192, 0, 2, last], 4000).into()
    }

    fn sighting(addresses: &[u8]) -> Sighting {
        Sighting {
            id: ID,
            addresses: addresses.iter().map(|last| address(*last)).collect(),
        }
    }

    fn unreachable() -> CheckError {
        CheckError::Unreachable(io::ErrorKind::TimedOut.into())
    }

    /// Das echte Gerät antwortet unter `real`, ein falsches unter `fake`.
    fn network(real: u8, fake: u8) -> impl FnMut(Id, SocketAddr) -> Result<(), CheckError> {
        move |_, tested| {
            if tested == address(real) {
                Ok(())
            } else if tested == address(fake) {
                Err(CheckError::WrongKey)
            } else {
                Err(unreachable())
            }
        }
    }

    #[test]
    fn adopts_the_first_confirmed_address() {
        let mut follower = Follower::new(ID, None);
        let change = follower.observe(&sighting(&[1, 2, 3]), network(2, 9));
        assert_eq!(
            change,
            Change::Moved {
                from: None,
                to: address(2)
            }
        );
        assert_eq!(follower.address(), Some(address(2)));
    }

    #[test]
    fn follows_a_real_address_change() {
        let mut follower = Follower::new(ID, Some(address(1)));
        let change = follower.observe(&sighting(&[2]), network(2, 9));
        assert_eq!(
            change,
            Change::Moved {
                from: Some(address(1)),
                to: address(2)
            }
        );
        assert_eq!(follower.address(), Some(address(2)));
    }

    #[test]
    fn follows_when_a_stranger_got_the_old_address() {
        let mut follower = Follower::new(ID, Some(address(1)));
        let change = follower.observe(&sighting(&[2]), network(2, 1));
        assert!(matches!(change, Change::Moved { .. }));
        assert_eq!(follower.address(), Some(address(2)));
    }

    #[test]
    fn copied_id_with_wrong_key_changes_nothing() {
        // Das echte Gerät ist gerade weg, nur das falsche antwortet.
        let mut follower = Follower::new(ID, Some(address(1)));
        let change = follower.observe(&sighting(&[2]), network(9, 2));
        assert_eq!(change, Change::NotConfirmed { wrong_key: true });
        assert_eq!(follower.address(), Some(address(1)));
    }

    #[test]
    fn working_address_is_kept_and_nothing_else_is_contacted() {
        let mut follower = Follower::new(ID, Some(address(1)));
        let mut tested = Vec::new();
        let change = follower.observe(&sighting(&[2, 3]), |_, address| {
            tested.push(address);
            Ok(())
        });
        assert_eq!(change, Change::Unchanged);
        assert_eq!(tested, [address(1)]);
    }

    #[test]
    fn unreachable_device_keeps_its_last_address() {
        let mut follower = Follower::new(ID, Some(address(1)));
        let change = follower.observe(&sighting(&[1, 2]), |_, _| Err(unreachable()));
        assert_eq!(change, Change::NotConfirmed { wrong_key: false });
        assert_eq!(follower.address(), Some(address(1)));
    }

    #[test]
    fn other_devices_are_not_contacted() {
        let mut follower = Follower::new(Id::from_u128(8), None);
        let change = follower.observe(&sighting(&[1]), |_, _| panic!("keine Prüfung erwartet"));
        assert_eq!(change, Change::OtherDevice);
    }
}
