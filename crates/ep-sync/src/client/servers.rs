//! Welchen Hauptservern dieses Gerät vertraut.

use ep_core::{ListComparison, Role, SignedServerList, Term, compare_lists};
use ep_store::{MainServer, Store};

use super::Problem;
use crate::{PublicKey, Standing, Welcome, accept_lists};

/// Der Server am anderen Ende und alle Serverlisten, die dazu passen.
pub struct Servers {
    connected: PublicKey,
    lists: Vec<SignedServerList>,
}

impl Servers {
    /// Prüft, ob das Gerät sich diesem Server zu erkennen geben darf.
    ///
    /// Beim ersten Verbinden bürgt die Verschlüsselung für die Adresse. Danach
    /// vertraut das Gerät nur noch demselben Schlüssel und allen aus der neuesten
    /// Serverliste.
    pub async fn check(store: &Store, welcome: &Welcome) -> Result<(), Problem> {
        let Some(known) = store.main_server().await? else {
            return Ok(());
        };
        let list = store.server_list().await?;
        let is_listed = list
            .as_ref()
            .is_some_and(|list| list.role_of(welcome.server.into()).is_some());
        if known.public_key != welcome.server.to_bytes() && !is_listed {
            return Err(Problem::OtherServer);
        }
        let newest = list.map_or(known.term, |list| known.term.max(list.term()));
        if welcome.term < newest {
            return Err(Problem::OutdatedServer);
        }
        Ok(())
    }

    /// Übernimmt neuere Listen und prüft danach, ob der Server die Rolle hat, die
    /// er behauptet. `received` sind alle Listen, die er kennt.
    pub async fn accept(
        store: &Store,
        welcome: &Welcome,
        received: Vec<SignedServerList>,
    ) -> Result<Self, Problem> {
        let known = store.server_lists().await?;
        if let ListComparison::Conflict(_) = compare_lists(&known, &received) {
            return Err(Problem::OtherServer);
        }
        let current = known.last().map(|signed| &signed.list);
        let is_new = |term: Term| current.is_none_or(|current| term > current.term());
        let missing: Vec<_> = received
            .into_iter()
            .filter(|signed| is_new(signed.list.term()))
            .collect();
        // Jede neue muss ein Server aus der Liste davor unterschrieben haben.
        let newest = accept_lists(current, &missing).map_err(|_| Problem::BadSignature)?;
        let term = newest.as_ref().map_or(welcome.term, |list| list.term());
        if let Some(list) = &newest {
            let role = list.role_of(welcome.server.into());
            let expected = match role.ok_or(Problem::OtherServer)? {
                Role::First => Standing::Final,
                Role::Second => Standing::Provisional,
            };
            if welcome.standing != expected || welcome.term != term {
                return Err(Problem::Protocol("falsche Rolle"));
            }
        }
        let before = current.map(|list| list.term());
        if !missing.is_empty() && !store.add_server_lists(before, &missing).await? {
            return Err(Problem::Lost);
        }
        let server = MainServer {
            public_key: welcome.server.to_bytes(),
            term,
        };
        if store.main_server().await?.as_ref() != Some(&server) {
            store.save_main_server(&server).await?;
        }
        Ok(Self {
            connected: welcome.server,
            lists: [known, missing].concat(),
        })
    }

    /// Wer eine endgültige Bestätigung mit dieser Nummer unterschrieben haben muss:
    /// der Server, der damals Server 1 war.
    pub fn signer(&self, term: Term) -> PublicKey {
        self.lists
            .iter()
            .find(|signed| signed.list.term() == term)
            .and_then(|signed| PublicKey::from_bytes(&signed.list.first().key.0))
            .unwrap_or(self.connected)
    }
}
