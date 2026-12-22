//! Zeichnet QR-Codes, ohne dafür jemanden zu fragen.

use std::fmt::Write;

use leptos::prelude::*;
use qrcode::{Color, QrCode};

/// So viel heller Rand gehört laut Norm um den Code.
const MARGIN: usize = 4;

/// Immer dunkel auf hell, auch in der dunklen Darstellung. Umgekehrte Codes
/// erkennt nicht jedes Handy.
#[component]
pub fn QrImage(text: String) -> impl IntoView {
    // Scheitert nur bei mehreren tausend Zeichen. Der Link steht auch daneben.
    let code = QrCode::new(&text).ok()?;
    let (size, path) = draw(&code);
    Some(view! {
        <svg
            class="qr"
            viewBox=format!("0 0 {size} {size}")
            role="img"
            aria-label="QR-Code mit dem Link"
            shape-rendering="crispEdges"
        >
            <rect width=size height=size fill="#fff" />
            <path d=path fill="#000" />
        </svg>
    })
}

/// Breite mit Rand und alle dunklen Felder, in jeder Zeile zu Balken verbunden.
fn draw(code: &QrCode) -> (usize, String) {
    let width = code.width();
    let mut path = String::new();
    for (y, row) in code.to_colors().chunks(width).enumerate() {
        let mut x = 0;
        for run in row.chunk_by(|left, right| left == right) {
            if run[0] == Color::Dark {
                let length = run.len();
                let (left, top) = (x + MARGIN, y + MARGIN);
                write!(path, "M{left} {top}h{length}v1h-{length}z")
                    .expect("Schreiben in einen String gelingt immer");
            }
            x += run.len();
        }
    }
    (width + 2 * MARGIN, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_starts_after_the_margin() {
        let code = QrCode::new("https://plan.example.com/s/0123456789abcdef").unwrap();
        let (size, path) = draw(&code);
        assert_eq!(size, code.width() + 8);
        // Oben links steht immer ein sieben Felder breites Suchmuster.
        assert!(path.starts_with("M4 4h7v1h-7z"), "{path}");
    }
}
