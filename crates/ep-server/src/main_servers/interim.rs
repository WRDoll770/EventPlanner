//! Was Server 2 annimmt, solange er einspringt, und wie es zu Server 1 kommt.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, PoisonError},
};

use axum::Router;
use ep_core::{Accepted, Entry, Id, Known, NotAccepted, Permission, Person, Place, Refusal, Term};
use ep_store::{FileStore, InterimAccounts, Store, StoreError};
use ep_sync::{
    BadSignature, PublicKey, Receipt, SecretKey, SignedEntry, Standing, limits, peer::InterimEntry,
};
use tracing::{info, warn};

use crate::{
    auth::{OidcSettings, now, owns_new_projects, people},
    files::{genuine_files, is_genuine},
    server::AppState,
};

/// So viele Einträge gehen höchstens auf einmal an Server 1.
const RETURN_AT_ONCE: u32 = 100;

/// Der laufende Zwischenstand.
pub struct Interim {
    /// Damit beantwortet Server 2 alle Anfragen, solange er einspringt.
    pub state: AppState,
    pub router: Router,
    /// Bis zu dieser Nummer hat Server 1 selbst bestätigt.
    start: u64,
    progress: Mutex<Progress>,
}

/// Was Server 1 davon schon gespeichert hat.
#[derive(Clone, Default)]
struct Progress {
    /// Bis zu dieser Nummer im Zwischenstand.
    returned: u64,
    accounts: InterimAccounts,
    /// So weit muss die eigene Kopie von Server 1 reichen, damit sie alles
    /// Zurückgegebene enthält: letzte Bestätigung und Stand der Konten.
    position: (u64, i64),
}

/// Die nächsten Einträge für Server 1.
pub struct Batch {
    pub entries: Vec<InterimEntry>,
    pub accounts: Option<InterimAccounts>,
    end: u64,
}

impl Interim {
    pub fn new(state: AppState, router: Router, start: u64) -> Self {
        Self {
            state,
            router,
            start,
            progress: Mutex::new(Progress {
                returned: start,
                ..Progress::default()
            }),
        }
    }

    /// Beginnt für eine neue Verbindung von vorn. Server 1 kann dazwischen ein
    /// Backup eingespielt haben. Doppeltes ändert dort nichts.
    pub fn restart(&self) {
        *self.lock() = Progress {
            returned: self.start,
            ..Progress::default()
        };
    }

    /// `None`, wenn Server 1 schon alles hat.
    pub async fn next(&self) -> Result<Option<Batch>, StoreError> {
        let Progress {
            returned, accounts, ..
        } = self.lock().clone();
        // Vor den Einträgen lesen: Wer danach gesperrt wird, durfte das noch
        // schreiben, was in dieser Gruppe steht.
        let current = self.state.store.interim_accounts(now()).await?;
        let found = self.state.store.interim_entries(returned, RETURN_AT_ONCE);
        let found = found.await?;
        let is_full = found.len() == RETURN_AT_ONCE as usize;
        let mut batch = Batch {
            entries: Vec::with_capacity(found.len()),
            accounts: None,
            end: returned,
        };
        let mut size = 0;
        for (confirmation, device) in found {
            if size >= limits::BATCH {
                return Ok(Some(batch));
            }
            let signed = SignedEntry {
                entry: confirmation.accepted.original(),
                signature: confirmation.device_signature,
            };
            size += signed.json_size();
            batch.end = confirmation.place.number;
            let device = PublicKey::from_bytes(&device).ok_or(StoreError::DamagedKey {
                column: "public_key",
            })?;
            batch.entries.push(InterimEntry { device, signed });
        }
        if !is_full && current != accounts {
            batch.accounts = Some(current);
        }
        let is_empty = batch.entries.is_empty() && batch.accounts.is_none();
        Ok((!is_empty).then_some(batch))
    }

    /// Server 1 hat diese Gruppe gespeichert.
    pub fn stored(&self, end: u64, accounts: Option<InterimAccounts>, position: (u64, i64)) {
        let mut progress = self.lock();
        progress.returned = end;
        if let Some(accounts) = accounts {
            progress.accounts = accounts;
        }
        progress.position = position;
    }

    /// Hat Server 1 alles, und steht es auch schon in der eigenen Kopie von ihm?
    /// Fiele er gleich wieder aus, fehlte sonst das eben Zurückgegebene.
    pub async fn is_returned(&self, copy: &Store, rows: i64) -> Result<bool, StoreError> {
        let (newest, revision) = self.lock().position;
        Ok(self.next().await?.is_none() && rows >= revision && copy.last_number().await? >= newest)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Batch {
    pub fn end(&self) -> u64 {
        self.end
    }
}

/// Warum Server 1 nichts aus einem Zwischenstand annimmt.
#[derive(Debug)]
pub enum TakeError {
    BadSignature,
    Store(StoreError),
}

impl From<StoreError> for TakeError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<BadSignature> for TakeError {
    fn from(_: BadSignature) -> Self {
        Self::BadSignature
    }
}

/// Speichert auf Server 1, was während seines Ausfalls dazukam, und liefert, bis
/// wohin eine Kopie danach reichen muss.
///
/// Jeder Eintrag wird geprüft wie einer, der direkt vom Gerät kommt. Es zählen die
/// Rechte, die auf Server 1 gelten. Was er ablehnt, geht nicht verloren: Beim Gerät
/// steht es noch im Postausgang, und dort erfährt die Person den Grund.
pub async fn take_back(
    store: &Store,
    files: &FileStore,
    oidc: &OidcSettings,
    key: &SecretKey,
    term: Term,
    entries: &[InterimEntry],
    accounts: Option<&InterimAccounts>,
) -> Result<(u64, i64), TakeError> {
    for InterimEntry { device, signed } in entries {
        signed.verify(*device)?;
        if signed.entry.timestamp().device() != device.id() {
            return Err(TakeError::BadSignature);
        }
        store
            .remember_device(device.id(), &device.to_bytes())
            .await?;
    }
    if !entries.is_empty() {
        let people = people(store, oidc).await?;
        let all: Vec<_> = entries.iter().map(|entry| &entry.signed.entry).collect();
        // Ein Fehler darf das Übernehmen nicht aufhalten. Abgelehntes schickt das Gerät
        // selbst noch einmal.
        let genuine = genuine_files(store, files, &all)
            .await
            .unwrap_or_else(|error| {
                warn!(?error, "GDTF-Dateien lassen sich nicht prüfen");
                HashSet::new()
            });
        let judge = |entry: Entry, known: Known<'_>| {
            let is_genuine_gdtf = is_genuine(&genuine, &entry);
            judge(
                &people,
                entry,
                Known {
                    is_genuine_gdtf,
                    ..known
                },
            )
        };
        let owns = |author| owns_new_projects(&people, author);
        let sign = |accepted: &Accepted, signature: &_, place: Place| {
            Receipt::sign(key, Standing::Final, accepted, signature, place)
        };
        let signed: Vec<_> = entries
            .iter()
            .map(|entry| (entry.signed.entry.clone(), entry.signed.signature.clone()))
            .collect();
        let outcomes = store.accept(&signed, term, &judge, &owns, &sign).await?;
        let refused = outcomes.iter().filter(|outcome| outcome.is_err()).count();
        info!(
            count = entries.len(),
            "Einträge aus der Zeit des Einspringens sind übernommen"
        );
        if refused > 0 {
            warn!(
                count = refused,
                "Einträge aus der Zeit des Einspringens sind abgelehnt. Die Geräte melden es \
                 ihren Personen"
            );
        }
    }
    if let Some(accounts) = accounts {
        store.take_interim_accounts(accounts, term, now()).await?;
    }
    Ok(store.copy_position().await?)
}

fn judge(
    people: &HashMap<Id, Person>,
    entry: Entry,
    known: Known<'_>,
) -> Result<Accepted, NotAccepted> {
    match people.get(&entry.author()) {
        Some(person) => ep_core::judge(*person, entry, now(), known),
        // Gesperrt oder gelöscht. Ein genauerer Grund kommt hier nirgends an.
        None => Err(Refusal::MissingPermission(Permission::EditProjects).into()),
    }
}
