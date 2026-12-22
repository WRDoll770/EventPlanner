//! Unterschriften für die Listen der Hauptserver.

use ep_core::{ListRejected, Role, ServerList, Signature, SignedServerList};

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

/// Die Listen, die Server 1 nach dem Einspielen eines Backups fehlen und die
/// `second` noch hat.
///
/// `None` heißt: Dieser Server ist nach der neuesten Liste nicht mehr Server 1
/// oder der andere nicht Server 2. Dann darf er sie nicht einfach übernehmen.
///
/// Kennt er gar keine Liste mehr, muss er die erste selbst unterschrieben haben.
/// Sonst könnte ihm jeder eine unterschieben.
pub fn forgotten_lists(
    own: PublicKey,
    second: PublicKey,
    known: Option<&ServerList>,
    received: &[SignedServerList],
) -> Result<Option<Vec<SignedServerList>>, ListRejected> {
    let is_new = |list: &ServerList| known.is_none_or(|known| list.term() > known.term());
    let missing: Vec<_> = received
        .iter()
        .filter(|signed| is_new(&signed.list))
        .cloned()
        .collect();
    let oldest = missing.first().ok_or(ListRejected::NotNewer)?;
    if known.is_none() && oldest.signer != own.into() {
        return Err(ListRejected::UnknownSigner);
    }
    let newest = accept_lists(known, &missing)?;
    let keeps_roles = newest.is_some_and(|list| {
        list.role_of(own.into()) == Some(Role::First)
            && list.role_of(second.into()) == Some(Role::Second)
    });
    Ok(keeps_roles.then_some(missing))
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

    /// Server 1 hat ein Backup eingespielt und fragt Server 2.
    #[test]
    fn restored_first_server_recovers_only_lists_that_keep_its_role() {
        let (first, second) = (key(1).public(), key(2).public());
        let alone = key(1).sign_list(list(0, 1, None));
        let paired = key(1).sign_list(list(1, 1, Some(2)));
        let swapped = key(1).sign_list(list(2, 2, Some(1)));
        let swapped_back = key(2).sign_list(list(3, 1, Some(2)));
        let all = [alone, paired, swapped, swapped_back];
        let forgotten = |known, received: &[_]| forgotten_lists(first, second, known, received);

        assert_eq!(forgotten(None, &all[..2]), Ok(Some(all[..2].to_vec())));
        let known = Some(&all[0].list);
        assert_eq!(forgotten(known, &all[..2]), Ok(Some(all[1..2].to_vec())));
        let known = Some(&all[1].list);
        assert_eq!(forgotten(known, &all), Ok(Some(all[2..].to_vec())));

        // Er ist nicht mehr Server 1, oder der andere ist nicht Server 2.
        assert_eq!(forgotten(None, &all[..3]), Ok(None));
        assert_eq!(forgotten(known, &all[..3]), Ok(None));
        let third = key(3).public();
        assert_eq!(forgotten_lists(first, third, None, &all[..2]), Ok(None));

        let nothing = Err(ListRejected::NotNewer);
        assert_eq!(forgotten(None, &[]), nothing);
        assert_eq!(forgotten(known, &all[..2]), nothing);
    }

    #[test]
    fn restored_first_server_does_not_believe_foreign_lists() {
        let own = key(1).public();
        let foreign = [
            key(9).sign_list(list(0, 9, None)),
            // Damit wäre der eigene Schlüssel sogar Server 1.
            key(9).sign_list(list(1, 1, Some(9))),
        ];
        let refused = Err(ListRejected::UnknownSigner);
        for received in [&foreign[..], &foreign[1..]] {
            let result = forgotten_lists(own, key(9).public(), None, received);
            assert_eq!(result, refused);
        }
        let mut forged = key(1).sign_list(list(0, 1, None));
        forged.list = list(0, 1, Some(9));
        let result = forgotten_lists(own, key(9).public(), None, &[forged]);
        assert_eq!(result, Err(ListRejected::InvalidSignature));
    }
}
