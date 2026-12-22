//! Entfernt, was in der Dateiablage niemand mehr braucht.

use std::{
    convert::Infallible,
    error::Error,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ep_core::WallTime;
use ep_store::{FileStore, Store};
use tokio::time::{MissedTickBehavior, interval};
use tracing::{error, info};

/// So lange darf jemand eine Pause beim Hochladen machen, und so lange nach dem
/// Hochladen kann daraus noch eine Datei werden.
const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const RUN_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Räumt beim Start und danach alle paar Stunden auf, auf beiden Hauptservern.
pub async fn clean_files_regularly(store: Store, files: FileStore) -> Infallible {
    let mut next = interval(RUN_EVERY);
    next.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        next.tick().await;
        match clean_files(&store, &files, SystemTime::now()).await {
            Ok(Removed {
                uploads: 0,
                contents: 0,
            }) => {}
            Ok(Removed { uploads, contents }) => info!(
                uploads,
                contents, "Abgebrochene und nicht verwendete Dateien sind entfernt"
            ),
            Err(error) => error!(error = error.as_ref(), "Dateiablage aufräumen"),
        }
    }
}

/// Wie viel ein Aufräumen entfernt hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Removed {
    /// Angefangene Übertragungen.
    pub uploads: usize,
    /// Vollständige Inhalte, die keine Datei verwendet.
    pub contents: usize,
}

/// Entfernt, was seit sieben Tagen liegt und zu keiner Fassung einer Datei gehört.
pub async fn clean_files(
    store: &Store,
    files: &FileStore,
    now: SystemTime,
) -> Result<Removed, Box<dyn Error + Send + Sync>> {
    let cutoff = now.checked_sub(KEEP).unwrap_or(UNIX_EPOCH);
    let since_epoch = cutoff.duration_since(UNIX_EPOCH).unwrap_or_default();
    let millis = u64::try_from(since_epoch.as_millis())?;
    // Die Reihenfolge ist wichtig, siehe `FileStore::start_cleanup`.
    let cleanup = files.start_cleanup();
    let needed = store
        .needed_contents(WallTime::from_unix_millis(millis))
        .await?;
    let files = files.clone();
    let removed = tokio::task::spawn_blocking(move || {
        Ok::<_, ep_store::FileStoreError>(Removed {
            uploads: files.remove_stale_uploads(cutoff)?,
            contents: cleanup.remove_unused(&needed, cutoff)?.len(),
        })
    });
    Ok(removed.await??)
}
