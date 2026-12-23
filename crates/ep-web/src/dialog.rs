use leptos::{ev, html, prelude::*};

/// Rahmen für ein Fenster über der Seite.
///
/// Der Browser hält den Tastaturfokus darin fest und gibt ihn danach zurück.
/// Bei der Escape-Taste und bei „Zurück“ auf Android fragt es nach, falls
/// `is_dirty` ungespeicherte Eingaben meldet.
#[component]
pub fn DialogFrame(
    title: &'static str,
    #[prop(into, default = Callback::new(|()| false))] is_dirty: Callback<(), bool>,
    /// `false`, solange etwas läuft, das sich nicht abbrechen lässt.
    #[prop(into, default = Callback::new(|()| true))]
    may_close: Callback<(), bool>,
    #[prop(into)] on_close: Callback<()>,
    children: Children,
) -> impl IntoView {
    let dialog = NodeRef::<html::Dialog>::new();
    let asks_to_discard = RwSignal::new(false);
    Effect::new(move || {
        if let Some(dialog) = dialog.get() {
            // Schlägt nur fehl, wenn das Fenster schon offen ist.
            let _ = dialog.show_modal();
        }
    });
    on_cleanup(move || {
        if let Some(dialog) = dialog.get_untracked() {
            dialog.close();
        }
    });
    let on_cancel = move |event: ev::Event| {
        if !may_close.run(()) {
            event.prevent_default();
        } else if is_dirty.run(()) {
            event.prevent_default();
            asks_to_discard.set(true);
        }
    };
    // Öffnet ein Fenster ein anderes, meldet der Browser das Schließen des alten
    // erst danach. Leptos kann dafür dasselbe Element weiterverwenden, das dann
    // schon wieder offen ist. Das neue Fenster darf dadurch nicht zugehen.
    let on_closed = move |event: ev::Event| {
        let dialog: web_sys::HtmlDialogElement = event_target(&event);
        if dialog.is_connected() && !dialog.open() {
            on_close.run(());
        }
    };
    view! {
        <dialog
            node_ref=dialog
            aria-labelledby="dialog-title"
            on:cancel=on_cancel
            on:close=on_closed
        >
            <h2 id="dialog-title">{title}</h2>
            <Show when=move || asks_to_discard.get()>
                <div class="discard" role="alert">
                    <p>"Deine Eingaben sind noch nicht gespeichert."</p>
                    <button type="button" class="button" on:click=move |_| on_close.run(())>
                        "Verwerfen"
                    </button>
                    <button type="button" class="button" on:click=move |_| {
                        asks_to_discard.set(false);
                    }>"Weiter bearbeiten"</button>
                </div>
            </Show>
            {children()}
        </dialog>
    }
}
