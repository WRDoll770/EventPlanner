//! Kopfzeilen für Dateien, die jemand hochgeladen hat.

use axum::http::{
    HeaderMap, HeaderName, HeaderValue,
    header::{
        CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE,
        X_CONTENT_TYPE_OPTIONS,
    },
};
use ep_core::{FileName, Preview};

/// nginx speichert große Antworten sonst auf der Festplatte zwischen.
const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");

/// Der Browser soll die Datei immer speichern und nie anzeigen. Sonst liefe ein
/// Skript aus einer HTML- oder SVG-Datei mit den Rechten der angemeldeten Person.
pub fn headers(name: &str) -> HeaderMap {
    let disposition = HeaderValue::try_from(disposition("attachment", name));
    [
        (
            CONTENT_DISPOSITION,
            disposition.expect("besteht nur aus ASCII-Zeichen"),
        ),
        (
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        ),
        (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        (
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox; default-src 'none'; frame-ancestors 'none'"),
        ),
        // Auch kein Proxy darf die Datei behalten oder umpacken.
        (
            CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-transform"),
        ),
        (X_ACCEL_BUFFERING, HeaderValue::from_static("no")),
    ]
    .into_iter()
    .collect()
}

/// Damit zeigt der Browser die Datei selbst, aber nur in Arten, die kein Skript
/// ausführen können. Alles andere soll er weiter speichern, siehe [`headers`].
pub fn headers_to_show(name: &str) -> HeaderMap {
    let mut headers = headers(name);
    let Some(preview) = preview(name) else {
        return headers;
    };
    let media_type = match preview {
        Preview::Image(media_type) | Preview::Video(media_type) | Preview::Audio(media_type) => {
            media_type
        }
        Preview::Pdf => "application/pdf",
        Preview::Text => "text/plain; charset=utf-8",
    };
    let policy = match preview {
        // In einer Sandbox zeigt Chrome kein PDF an. Skripte darin laufen nur im
        // Betrachter des Browsers und kommen nicht an die Seite.
        Preview::Pdf => "frame-ancestors 'self'",
        _ => "sandbox; default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'self'",
    };
    let disposition = HeaderValue::try_from(disposition("inline", name));
    headers.insert(
        CONTENT_DISPOSITION,
        disposition.expect("besteht nur aus ASCII-Zeichen"),
    );
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(media_type));
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy));
    headers
}

/// Wie der Browser die Datei zeigen kann.
pub fn preview(name: &str) -> Option<Preview> {
    Preview::of(&FileName::new(name).ok()?)
}

/// Der Name in zwei Formen: für alte Programme nur mit ASCII, dahinter der echte.
fn disposition(kind: &str, name: &str) -> String {
    let simple: String = name
        .chars()
        .map(|character| match character {
            '"' | '\\' | '%' => '_',
            ' '..='~' => character,
            _ => '_',
        })
        .collect();
    let mut exact = String::new();
    for byte in name.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                exact.push(byte.into());
            }
            _ => exact.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("{kind}; filename=\"{simple}\"; filename*=UTF-8''{exact}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_harmless_files_are_shown() {
        for (name, media_type) in [
            ("Foto.jpg", "image/jpeg"),
            ("Probe.mov", "video/mp4"),
            ("Plan.pdf", "application/pdf"),
            ("Patch.csv", "text/plain; charset=utf-8"),
        ] {
            let headers = headers_to_show(name);
            assert_eq!(headers[CONTENT_TYPE], media_type);
            let disposition = headers[CONTENT_DISPOSITION].to_str().unwrap();
            assert!(disposition.starts_with("inline; "), "{disposition}");
            assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff");
        }
        for name in ["Logo.svg", "Seite.html", "Alles.zip", "Foto.jpg.html", ""] {
            assert_eq!(headers_to_show(name), headers(name), "{name}");
        }
    }

    #[test]
    fn names_cannot_break_out_of_the_header() {
        for (name, simple, exact) in [
            ("Plan.pdf", "Plan.pdf", "Plan.pdf"),
            (
                "a\"; b=ü%.html",
                "a_; b=__.html",
                "a%22%3B%20b%3D%C3%BC%25.html",
            ),
            (
                "a\r\nSet-Cookie: b",
                "a__Set-Cookie: b",
                "a%0D%0ASet-Cookie%3A%20b",
            ),
            ("", "", ""),
        ] {
            let expected = format!("attachment; filename=\"{simple}\"; filename*=UTF-8''{exact}");
            assert_eq!(headers(name)[CONTENT_DISPOSITION], expected);
        }
    }
}
