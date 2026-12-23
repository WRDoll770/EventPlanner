//! Löscht empfangene Dateien, deren Zeit um ist. Die Regeln dafür stehen in `ep-core`.

use std::{fs, io, sync::Arc, time::Duration};

use ep_core::{CopyStep, FoundCopy, is_due, step_when_due};
use ep_json::ReceivedState;
use tokio::{task::spawn_blocking, time::sleep};

use super::{Phase, Shared, record::Record};
use crate::{AppError, workspace::local_time};

/// So oft sieht die App spätestens nach. Der Rechner kann zwischendurch schlafen, und
/// seine Uhr kann sich ändern.
const CHECK_EVERY: Duration = Duration::from_secs(30);

/// Löscht, was fällig ist, auch wenn die App zu der Zeit aus war.
pub async fn watch(shared: Arc<Shared>) {
    loop {
        for id in due(&shared) {
            // Lässt sich die Liste nicht speichern, zählt der nächste Versuch.
            let _ = delete(&shared, &id, false).await;
        }
        tokio::select! {
            () = sleep(until_next(&shared)) => {}
            () = shared.due_changed.notified() => {}
        }
    }
}

fn due(shared: &Shared) -> Vec<String> {
    let state = shared.state();
    let now = local_time();
    let due = state.saved.files.iter().filter(|record| {
        // Zu einer veränderten Kopie fehlt nur noch die Antwort der Person.
        let live = state.live.get(&record.id);
        let is_asked = live.is_some_and(|live| live.state == ReceivedState::Changed);
        !is_asked && is_due(record.delete_at(), now)
    });
    due.map(|record| record.id.clone()).collect()
}

fn until_next(shared: &Shared) -> Duration {
    let now = local_time().as_unix_millis();
    let state = shared.state();
    let times = state.saved.files.iter().filter_map(Record::delete_at);
    let left = times.map(|time| time.as_unix_millis().saturating_sub(now));
    // Was schon fällig ist, aber noch nicht weg, wartet auf den nächsten Blick.
    let next = left.filter(|left| *left > 0).min();
    next.map_or(CHECK_EVERY, |left| {
        Duration::from_millis(left).min(CHECK_EVERY)
    })
}

/// Löscht eine fertige Datei. Eine veränderte nur mit `may_delete_changed`, sonst
/// fragt die Oberfläche nach.
///
/// Das Vergleichen dauert bei großen Dateien. Ob sie noch fällig ist, zählt deshalb
/// ganz am Ende.
pub async fn delete(shared: &Shared, id: &str, may_delete_changed: bool) -> Result<(), AppError> {
    let record = shared.state().record(id).cloned();
    let Some(record) = record.filter(is_done) else {
        return Ok(());
    };
    let looking = spawn_blocking({
        let record = record.clone();
        move || {
            let before = seen(&record);
            (record.find(), before)
        }
    });
    let (found, before) = looking.await.unwrap_or((FoundCopy::Unknown, None));
    // Hat jemand währenddessen gespeichert, sagt der Vergleich nichts mehr.
    let found = if seen(&record) == before {
        found
    } else {
        FoundCopy::Unknown
    };
    let mut step = step_when_due(found, may_delete_changed);
    shared.change(|state| {
        let is_still_due = state
            .record(id)
            .is_some_and(|record| is_due(record.delete_at(), local_time()));
        if !is_still_due {
            return;
        }
        let mut reason =
            "Die App findet den Ordner gerade nicht oder darf die Datei nicht lesen.".to_owned();
        if step == CopyStep::Delete {
            match fs::remove_file(record.path()) {
                Ok(()) => step = CopyStep::Forget,
                Err(error) if error.kind() == io::ErrorKind::NotFound => step = CopyStep::Forget,
                Err(error) => {
                    step = CopyStep::TryLater;
                    reason = format!("Das System meldet: {error}");
                }
            }
        }
        match step {
            CopyStep::Forget => state.remove(id),
            CopyStep::Ask => state.show(id, ReceivedState::Changed),
            CopyStep::TryLater => state.show(id, ReceivedState::NotDeleted(reason)),
            // Oben erledigt.
            CopyStep::Delete => {}
        }
    })
}

const fn is_done(record: &Record) -> bool {
    matches!(record.phase, Phase::Done { .. })
}

/// Größe und Zeit, falls es die Datei gibt.
fn seen(record: &Record) -> Option<(u64, std::time::SystemTime)> {
    let metadata = fs::symlink_metadata(record.path()).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}
