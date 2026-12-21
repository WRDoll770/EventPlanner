use leptos::{ev, html, prelude::*};

/// Rahmen für ein Fenster über der Seite.
///
/// Der Browser hält den Tastaturfokus darin fest und gibt ihn danach zurück.
/// `on_escape` läuft bei der Escape-Taste und bei „Zurück“ auf Android. Ist
/// das Ergebnis `false`, bleibt das Fenster offen.
#[component]
pub fn DialogFrame(
    title: &'static str,
    #[prop(into)] on_escape: Callback<(), bool>,
    #[prop(into)] on_close: Callback<()>,
    children: Children,
) -> impl IntoView {
    let dialog = NodeRef::<html::Dialog>::new();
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
        if !on_escape.run(()) {
            event.prevent_default();
        }
    };
    view! {
        <dialog
            node_ref=dialog
            aria-labelledby="dialog-title"
            on:cancel=on_cancel
            on:close=move |_| on_close.run(())
        >
            <h2 id="dialog-title">{title}</h2>
            {children()}
        </dialog>
    }
}
