//! Welchen Hauptservern dieses Gerät vertraut, mit dem Speicher verbunden.

use ep_core::{SignedServerList, Term};
use ep_store::{MainServer, Store};

use super::Problem;
use crate::{Distrust, KnownServers, PublicKey, Welcome};

/// Der Server am anderen Ende und alle Serverlisten, die dazu passen.
pub struct Servers {
    connected: PublicKey,
    known: KnownServers,
}

impl Servers {
    /// Siehe [`KnownServers::check`].
    pub async fn check(store: &Store, welcome: &Welcome) -> Result<(), Problem> {
        Ok(load(store).await?.check(welcome)?)
    }

    /// Siehe [`KnownServers::accept`]. Speichert das Ergebnis.
    pub async fn accept(
        store: &Store,
        welcome: &Welcome,
        received: Vec<SignedServerList>,
    ) -> Result<Self, Problem> {
        let before = load(store).await?;
        let known = before.accept(welcome, received)?;
        let missing = &known.lists[before.lists.len()..];
        let term = before.list().map(|list| list.term());
        if !missing.is_empty() && !store.add_server_lists(term, missing).await? {
            return Err(Problem::Lost);
        }
        if before.last != known.last
            && let Some((key, term)) = known.last
        {
            let server = MainServer {
                public_key: key.to_bytes(),
                term,
            };
            store.save_main_server(&server).await?;
        }
        Ok(Self {
            connected: welcome.server,
            known,
        })
    }

    /// Siehe [`KnownServers::signer`].
    pub fn signer(&self, term: Term) -> PublicKey {
        self.known.signer(term, self.connected)
    }
}

async fn load(store: &Store) -> Result<KnownServers, Problem> {
    let last = match store.main_server().await? {
        Some(server) => {
            // So einen Schlüssel hätte das Gerät nie gespeichert.
            let key = PublicKey::from_bytes(&server.public_key);
            Some((key.ok_or(Problem::OtherServer)?, server.term))
        }
        None => None,
    };
    Ok(KnownServers {
        last,
        lists: store.server_lists().await?,
    })
}

impl From<Distrust> for Problem {
    fn from(distrust: Distrust) -> Self {
        match distrust {
            Distrust::OtherServer => Self::OtherServer,
            Distrust::Outdated => Self::OutdatedServer,
            Distrust::BadSignature => Self::BadSignature,
            Distrust::WrongRole => Self::Protocol("falsche Rolle"),
        }
    }
}
