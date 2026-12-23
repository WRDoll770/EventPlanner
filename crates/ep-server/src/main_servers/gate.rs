//! Hält Anfragen an, während ein Server seine Rolle wechselt.

use std::time::Duration;

use tokio::{
    sync::{RwLock, RwLockReadGuard},
    time::timeout,
};

/// Durch dieses Tor geht jede Anfrage, die etwas speichern könnte.
///
/// Ist es zu, ist keine mehr unterwegs. Was danach übertragen wird, ist deshalb
/// vollständig, und keine Änderung geht beim Wechsel still verloren.
pub struct Gate(RwLock<bool>);

impl Gate {
    pub fn open() -> Self {
        Self(RwLock::new(true))
    }

    /// `None`, wenn das Tor zu ist. Sonst gilt es als unterwegs, bis der Wert
    /// verschwindet.
    pub async fn enter(&self) -> Option<RwLockReadGuard<'_, bool>> {
        let is_open = self.0.read().await;
        is_open.then_some(is_open)
    }

    /// Lässt niemanden mehr durch und wartet auf alle, die unterwegs sind. Dauert
    /// das länger als `limit`, bleibt das Tor offen und es kommt `false`.
    pub async fn close(&self, limit: Duration) -> bool {
        match timeout(limit, self.0.write()).await {
            Ok(mut is_open) => {
                *is_open = false;
                true
            }
            Err(_) => false,
        }
    }

    pub async fn reopen(&self) {
        *self.0.write().await = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closed_gate_waits_for_everyone_inside() {
        let limit = Duration::from_millis(20);
        let gate = Gate::open();
        let inside = gate.enter().await;
        assert!(!gate.close(limit).await);
        assert!(gate.enter().await.is_some());
        drop(inside);
        assert!(gate.close(limit).await);
        assert!(gate.enter().await.is_none());
        gate.reopen().await;
        assert!(gate.enter().await.is_some());
    }
}
