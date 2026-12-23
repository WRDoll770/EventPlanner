//! Sagt der Desktop-App, ob noch etwas gespeichert wird. Erst danach beendet sie sich.

use std::cell::Cell;

use js_sys::Reflect;

thread_local! {
    static RUNNING: Cell<u32> = const { Cell::new(0) };
}

/// Solange es diesen Wert gibt, wird etwas gespeichert.
pub struct Saving(());

impl Saving {
    pub fn begin() -> Self {
        change(1);
        Self(())
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        change(-1);
    }
}

/// Die App liest `EP_SAVING`, siehe `background.rs` in `ep-app`.
fn change(by: i32) {
    let running = RUNNING.get().saturating_add_signed(by);
    RUNNING.set(running);
    if let Some(window) = web_sys::window() {
        // Scheitert nur, wenn jemand das Fenster eingefroren hat.
        let _ = Reflect::set(&window, &"EP_SAVING".into(), &running.into());
    }
}
