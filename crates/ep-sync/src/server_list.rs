//! Unterschriften für die Listen der Hauptserver.

use ep_core::{ListRejected, ServerList, Signature, SignedServerList};

use crate::{PublicKey, SecretKey};

impl SecretKey {
    /// Unterschreibt eine Serverliste mit dem Schlüssel dieses Servers.
    pub fn sign_list(&self, list: ServerList) -> SignedServerList {
        SignedServerList {
            // Diese Bytes beginnen schon mit ihrem Zweck.
            signature: self.sign(&list.signed_bytes()),
            signer: self.public().into(),
            list,
        }
    }
}

impl From<PublicKey> for ep_core::PublicKey {
    fn from(key: PublicKey) -> Self {
        Self(key.to_bytes())
    }
}

fn is_signed_by(key: &ep_core::PublicKey, bytes: &[u8], signature: &Signature) -> bool {
    PublicKey::from_bytes(&key.0).is_some_and(|key| key.verify(bytes, signature).is_ok())
}

/// Übernimmt fremde Listen der Reihe nach und liefert die neueste.
///
/// Ohne `known` muss die erste von ihrem eigenen Server 1 unterschrieben sein.
/// Dass man diesem vertrauen kann, prüft dann der Aufrufer.
pub fn accept_lists(
    known: Option<&ServerList>,
    received: &[SignedServerList],
) -> Result<Option<ServerList>, ListRejected> {
    let mut current = known.cloned();
    for signed in received {
        current = Some(match current {
            Some(current) => current.accept(signed.clone(), is_signed_by)?,
            None => {
                let first = signed.list.first().key;
                if signed.signer != first {
                    return Err(ListRejected::UnknownSigner);
                }
                if !is_signed_by(&first, &signed.list.signed_bytes(), &signed.signature) {
                    return Err(ListRejected::InvalidSignature);
                }
                signed.list.clone()
            }
        });
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use ep_core::{MainServer, Term};

    use super::*;

    fn key(number: u8) -> SecretKey {
        SecretKey::from_bytes(&[number; 32])
    }

    fn list(revision: u32, first: u8, second: Option<u8>) -> ServerList {
        let server = |number: u8| MainServer {
            key: key(number).public().into(),
            address: format!("https://s{number}.example.com"),
        };
        let term = Term {
            promotions: 0,
            revision,
        };
        ServerList::from_parts(term, server(first), second.map(server)).unwrap()
    }

    #[test]
    fn only_an_unbroken_chain_of_signatures_is_accepted() {
        let one = key(1).sign_list(list(0, 1, None));
        let two = key(1).sign_list(list(1, 1, Some(2)));
        let three = key(2).sign_list(list(2, 2, Some(1)));
        let all = [one.clone(), two.clone(), three.clone()];
        assert_eq!(accept_lists(None, &all), Ok(Some(three.list.clone())));
        assert_eq!(
            accept_lists(Some(&two.list), &all[2..]),
            Ok(Some(three.list.clone()))
        );
        assert_eq!(accept_lists(Some(&two.list), &[]), Ok(Some(two.list)));

        // Server 2 steht in der ersten Liste noch nicht.
        let gap = [one.clone(), three];
        assert_eq!(accept_lists(None, &gap), Err(ListRejected::UnknownSigner));
        let foreign = key(9).sign_list(one.list.clone());
        assert_eq!(
            accept_lists(None, &[foreign]),
            Err(ListRejected::UnknownSigner)
        );
        let mut changed = one;
        changed.list = list(0, 1, Some(9));
        assert_eq!(
            accept_lists(None, &[changed]),
            Err(ListRejected::InvalidSignature)
        );
    }
}
