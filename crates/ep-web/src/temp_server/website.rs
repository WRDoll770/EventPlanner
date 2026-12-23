//! Am PC: Unter welcher Adresse Browser im selben Netz mitlesen können.

use ep_core::Permission;
use leptos::prelude::*;

use crate::{copy_row::CopyRow, session::use_session, temp_share::QrImage};

#[component]
pub fn Website() -> impl IntoView {
    let session = use_session();
    // Hat die App eine Adresse, darf man auch. Sie kennt die Projekte genauer.
    let reads = Memo::new(move |_| {
        !session.temp_server.read().website.addresses.is_empty()
            || !session.lacks_somewhere(Permission::ReadProjects)
    });
    view! {
        <section class="lan-website">
            <h2>"Im Browser mitlesen"</h2>
            <Show when=move || reads.get() fallback=MissingRight>
                <Addresses />
            </Show>
        </section>
    }
}

/// Es zählt jedes Projekt, das der PC bereitstellt. Sonst sähe die Person im eigenen
/// Browser, was sie nicht sehen darf.
#[component]
fn MissingRight() -> impl IntoView {
    let right = format!("„{}“", Permission::ReadProjects);
    view! {
        <p class="rights-hint">
            "Hier kann gerade niemand im Browser mitlesen. Dafür brauchst du in allen Projekten dieses PCs das Recht " {right}
            ". Ein Owner des Projekts oder ein Admin kann es dir geben."
        </p>
    }
}

#[component]
fn Addresses() -> impl IntoView {
    let session = use_session();
    let addresses = Memo::new(move |_| session.temp_server.read().website.addresses.clone());
    let codes = move || {
        let addresses = addresses.get().into_iter();
        let codes = addresses.map(|address| {
            view! {
                <div>
                    <QrImage text=address.clone() />
                    <dl class="copy-rows">
                        <CopyRow name="Adresse" value=address />
                    </dl>
                </div>
            }
        });
        codes.collect_view()
    };
    view! {
        <p class="soft">
            "Handys und Rechner ohne Desktop-App öffnen im selben Netz diese Adresse. Sie "
            "können nur lesen, und erst, wenn du sie oben hereinlässt. Vergleich dabei den "
            "Code. Die Verbindung ist nicht verschlüsselt. Wer im Netz ist, könnte mitlesen."
        </p>
        {move || match addresses.read().len() {
            0 => {
                Some(
                    view! {
                        <p class="empty">
                            "Gerade gibt es keine Adresse. Ist dieser PC mit einem Netz verbunden?"
                        </p>
                    }
                        .into_any(),
                )
            }
            1 => None,
            _ => {
                Some(
                    view! {
                        <p class="hint">
                            "Dieser PC ist in mehreren Netzen. Geht eine Adresse nicht, nimm eine "
                            "andere."
                        </p>
                    }
                        .into_any(),
                )
            }
        }}
        <div class="lan-addresses">{codes}</div>
    }
}
