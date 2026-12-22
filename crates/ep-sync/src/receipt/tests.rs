use ep_core::{Action, ChangeContent, ObjectRef, Timestamp};

use super::*;

fn key(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

fn entry() -> Entry {
    Entry::Change(ChangeContent {
        timestamp: Timestamp::from_parts(WallTime::from_unix_millis(5), 0, key(1).public().id()),
        id: Id::from_u128(1),
        author: Id::from_u128(2),
        object: ObjectRef {
            project: Id::from_u128(3),
            object: Id::from_u128(4),
        },
        action: Action::Delete,
        seen: [].into(),
        seen_decisions: [].into(),
    })
}

fn receipt(standing: Standing) -> Receipt {
    let accepted = Accepted {
        entry: entry(),
        written_at: entry().timestamp(),
        may_resolve: false,
    };
    let device_signature = SignedEntry::new(entry(), &key(1)).signature;
    let place = Place {
        term: Term::default(),
        number: 9,
    };
    Receipt {
        standing,
        confirmation: Confirmation {
            server_signature: Receipt::sign(&key(2), standing, &accepted, &device_signature, place),
            accepted,
            device_signature,
            place,
        },
    }
}

#[test]
fn every_part_of_a_receipt_is_protected() {
    let server = key(2).public();
    let receipt = receipt(Standing::Final);
    assert_eq!(receipt.verify(server), Ok(()));
    assert_eq!(receipt.verify(key(3).public()), Err(BadSignature));

    let changes: [fn(&mut Receipt); 8] = [
        // Aus vorläufig darf nie endgültig werden und umgekehrt.
        |r| r.standing = Standing::Provisional,
        |r| r.confirmation.place.term.promotions += 1,
        |r| r.confirmation.place.term.revision += 1,
        |r| r.confirmation.place.number += 1,
        |r| r.confirmation.accepted.may_resolve = true,
        |r| {
            let later = Timestamp::from_parts(WallTime::from_unix_millis(6), 0, Id::from_u128(1));
            r.confirmation.accepted.written_at = later;
        },
        |r| {
            let Entry::Change(change) = &mut r.confirmation.accepted.entry else {
                unreachable!()
            };
            change.author = Id::from_u128(9);
        },
        |r| r.confirmation.device_signature = Signature::from_bytes([0]),
    ];
    for change in changes {
        let mut changed = receipt.clone();
        change(&mut changed);
        assert_ne!(changed, receipt);
        assert_eq!(changed.verify(server), Err(BadSignature), "{changed:?}");
    }
}

#[test]
fn provisional_receipt_stays_provisional() {
    let mut receipt = receipt(Standing::Provisional);
    assert_eq!(receipt.verify(key(2).public()), Ok(()));
    receipt.standing = Standing::Final;
    assert_eq!(receipt.verify(key(2).public()), Err(BadSignature));
}

#[test]
fn refusal_names_exactly_one_entry_and_reason() {
    let server = key(2).public();
    let refusal = RefusalReceipt::new(&key(2), Standing::Final, &entry(), Refusal::Outdated);
    assert_eq!(refusal.entry, EntryDigest::of(&entry()));
    assert_eq!(refusal.verify(server), Ok(()));
    let mut other = refusal.clone();
    other.refusal = Refusal::DuplicateId;
    assert_eq!(other.verify(server), Err(BadSignature));
    let mut other = refusal.clone();
    other.standing = Standing::Provisional;
    assert_eq!(other.verify(server), Err(BadSignature));
    let mut other = refusal;
    other.entry.0[0] ^= 1;
    assert_eq!(other.verify(server), Err(BadSignature));
}

#[test]
fn every_part_of_a_placeholder_is_protected() {
    let server = key(2).public();
    let confirmation = receipt(Standing::Final).confirmation;
    let withheld = Withheld::new(&key(2), &confirmation);
    assert_eq!(withheld.entry, EntryDigest::of(&entry()));
    assert_eq!(withheld.confirmation, confirmation.server_signature);
    assert_eq!(withheld.verify(server), Ok(()));
    assert_eq!(withheld.verify(key(3).public()), Err(BadSignature));
    let changes: [fn(&mut Withheld); 5] = [
        |w| w.place.term.promotions += 1,
        |w| w.place.term.revision += 1,
        |w| w.place.number += 1,
        |w| w.confirmation = Signature::from_bytes([0]),
        |w| w.entry.0[0] ^= 1,
    ];
    for change in changes {
        let mut changed = withheld.clone();
        change(&mut changed);
        assert_eq!(changed.verify(server), Err(BadSignature), "{changed:?}");
    }
}

#[test]
fn handshake_signatures_cannot_be_swapped_or_reused() {
    let handshake = Handshake {
        offered: vec![1],
        version: 1,
        device: key(1).public(),
        device_nonce: [1; 32],
        server: key(2).public(),
        server_nonce: [2; 32],
        standing: Standing::Final,
        term: Term::default(),
        time: WallTime::from_unix_millis(5),
        account: Id::from_u128(1),
    };
    let by_server = handshake.sign_as_server(&key(2));
    let by_device = handshake.sign_as_device(&key(1));
    assert_eq!(handshake.verify_server(&by_server), Ok(()));
    assert_eq!(handshake.verify_device(&by_device), Ok(()));

    // Mit demselben Schlüssel für beide Rollen gälte sonst eine für die andere.
    let mirrored = Handshake {
        server: key(1).public(),
        ..handshake.clone()
    };
    let own = mirrored.sign_as_device(&key(1));
    assert_eq!(mirrored.verify_server(&own), Err(BadSignature));

    for later in [
        Handshake {
            device_nonce: [9; 32],
            ..handshake.clone()
        },
        Handshake {
            server_nonce: [9; 32],
            ..handshake.clone()
        },
        Handshake {
            offered: vec![1, 2],
            ..handshake.clone()
        },
        Handshake {
            account: Id::from_u128(9),
            ..handshake.clone()
        },
    ] {
        assert_eq!(later.verify_server(&by_server), Err(BadSignature));
        assert_eq!(later.verify_device(&by_device), Err(BadSignature));
    }
}
