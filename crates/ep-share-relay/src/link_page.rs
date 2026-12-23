//! Was die öffentlichen Seiten hinter einem Link gemeinsam haben, beim Tempshare
//! und bei den Links zu Dateien. Sie kommen ohne JavaScript aus,
//! auch die Vorschauen.

use axum::{
    http::{
        HeaderValue, StatusCode,
        header::{
            CONTENT_SECURITY_POLICY, LOCATION, REFERRER_POLICY, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
        },
    },
    response::{Html, IntoResponse, Response},
};
use ep_core::Preview;
use serde::Deserialize;

use crate::attachment::preview;

/// Öffnet die Seite nach dem richtigen Passwort neu. Das Cookie gilt nur für sie
/// und was darunter liegt.
///
/// `is_protected` sagt, ob der Browser über HTTPS kommt. `path` und Cookie dürfen nur aus ASCII-Zeichen bestehen.
pub fn reopen(path: &str, cookie: Option<(&str, &str)>, is_protected: bool) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    let location = HeaderValue::try_from(path).expect("der Link ist ASCII");
    headers.insert(LOCATION, location);
    if let Some((name, value)) = cookie {
        // Ohne HTTPS, etwa im lokalen Netz, nähme der Browser ein Cookie mit
        // `Secure` nicht an.
        let secure = if is_protected { "; Secure" } else { "" };
        let cookie = format!("{name}={value}; Path={path}; HttpOnly; SameSite=Lax{secure}");
        let cookie = HeaderValue::try_from(cookie).expect("das Cookie ist ASCII");
        headers.insert(SET_COOKIE, cookie);
    }
    response
}

/// Macht aus beliebigem Text gültigen Inhalt für XML und HTML.
///
/// `\r` muss maskiert sein, sonst macht der Leser aus dem Zeilenende von
/// iCalendar ein einfaches `\n`. Andere Steuerzeichen verbietet XML ganz.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\r' => escaped.push_str("&#13;"),
            '\n' | '\t' => escaped.push(character),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Leer, wenn es kein Problem gibt.
pub fn problem_note(problem: &str) -> String {
    if problem.is_empty() {
        return String::new();
    }
    format!("<p class=\"problem\" role=\"alert\">{problem}</p>\n")
}

pub fn password_form(path: &str) -> String {
    format!(
        "<form method=\"post\" action=\"{path}\">\n\
         <label for=\"password\">Passwort</label>\n\
         <input id=\"password\" name=\"password\" type=\"password\" \
         autocomplete=\"off\" required>\n\
         <button class=\"button\">Weiter</button>\n</form>\n"
    )
}

/// Zum Beispiel „1,5 GB“, gerechnet wie auf Handys und Macs mit 1000.
pub fn readable_size(bytes: u64) -> String {
    let units = [
        ("TB", 1_000_000_000_000_u64),
        ("GB", 1_000_000_000),
        ("MB", 1_000_000),
        ("KB", 1_000),
    ];
    for (unit, size) in units {
        if bytes >= size {
            let tenths = u128::from(bytes) * 10 / u128::from(size);
            return format!("{},{} {unit}", tenths / 10, tenths % 10);
        }
    }
    format!("{bytes} Bytes")
}

/// Größere Bilder lädt die Seite nicht von selbst.
const LARGEST_PICTURE: u64 = 15_000_000;
/// Von so vielen Videos lädt die Seite gleich das erste Bild. Bei Bildern wartet der
/// Browser selbst, bis man hinscrollt, bei Videos nicht.
const VIDEOS_WITH_PICTURE: usize = 6;

/// Hängt an der Adresse einer Datei, wenn der Browser sie zeigen statt speichern
/// soll.
#[derive(Default, Deserialize)]
pub struct ShowQuery {
    #[serde(default)]
    pub show: bool,
}

/// Baut die Vorschauen einer Seite.
pub struct Previews {
    /// Steht auf der Seite nur diese eine Datei?
    is_alone: bool,
    videos: usize,
}

impl Previews {
    pub const fn new(files: usize) -> Self {
        Self {
            is_alone: files == 1,
            videos: 0,
        }
    }

    /// Die Knöpfe zu einer Datei und ihre Vorschau, falls der Browser sie zeigen
    /// kann. `address` darf nur aus ASCII-Zeichen bestehen, die in HTML nichts
    /// bedeuten.
    pub fn file(&mut self, address: &str, name: &str, size: u64) -> String {
        let load = format!("<a class=\"button\" href=\"{address}\" rel=\"nofollow\">Laden</a>");
        let Some(preview) = preview(name).filter(|_| size > 0) else {
            return load;
        };
        let source = format!("{address}?show=true");
        let both = format!(
            "<p class=\"actions\"><a class=\"button\" href=\"{source}\" rel=\"nofollow\">Ansehen</a>\
             {load}</p>"
        );
        let class = if self.is_alone {
            "preview large"
        } else {
            "preview"
        };
        let name = escape(name);
        match preview {
            Preview::Image(_) if size <= LARGEST_PICTURE => format!(
                "{load}<a class=\"{class}\" href=\"{source}\" rel=\"nofollow\">\
                 <img src=\"{source}\" alt=\"{name} groß zeigen\" loading=\"lazy\"></a>"
            ),
            Preview::Video(_) => {
                self.videos += 1;
                let preload = if self.videos <= VIDEOS_WITH_PICTURE {
                    "metadata"
                } else {
                    "none"
                };
                // Ohne den Zeitpunkt bleibt das Bild auf dem iPhone bis zum Abspielen
                // leer.
                format!(
                    "{load}<video class=\"{class}\" src=\"{source}#t=0.1\" \
                     aria-label=\"{name}\" preload=\"{preload}\" controls playsinline></video>"
                )
            }
            Preview::Audio(_) => format!(
                "{load}<audio src=\"{source}\" aria-label=\"{name}\" preload=\"none\" \
                 controls></audio>"
            ),
            Preview::Pdf | Preview::Text if self.is_alone && size <= preview.largest() => {
                let kind = if preview == Preview::Pdf { " pdf" } else { "" };
                format!(
                    "{both}<iframe class=\"{class}{kind}\" src=\"{source}\" loading=\"lazy\" \
                     title=\"{name}\"></iframe>"
                )
            }
            Preview::Image(_) | Preview::Pdf | Preview::Text => both,
        }
    }
}

pub fn page(status: StatusCode, content: &str) -> Response {
    let html = format!(
        "<!doctype html>\n<html lang=\"de\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"robots\" content=\"noindex\">\n<title>Geteilte Dateien</title>\n\
         <style>{STYLE}</style>\n</head>\n<body>\n<main>\n{content}</main>\n</body>\n</html>\n"
    );
    let headers = [
        (
            CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; \
             media-src 'self'; frame-src 'self'; form-action 'self'; \
             base-uri 'none'; frame-ancestors 'none'",
        ),
        // Der Link ist das Geheimnis und darf nicht zu anderen Seiten wandern.
        (REFERRER_POLICY, "no-referrer"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (status, headers, Html(html)).into_response()
}

// Handys zeigen ein PDF in einer Seite gar nicht oder nur dessen erstes Blatt. Dort
// bleibt der Knopf „Ansehen“, und was nicht zu sehen ist, lädt der Browser nicht.
const STYLE: &str = "\
:root{color-scheme:light dark;font:1.0625rem/1.5 system-ui,sans-serif}\
body{margin:0;padding:1.5rem 1rem}\
main{max-width:34rem;margin:auto}\
main:has(.large){max-width:60rem}\
h1{font-size:1.4rem;overflow-wrap:anywhere}\
ul{list-style:none;padding:0}\
li{display:flex;flex-wrap:wrap;gap:.75rem;align-items:center;justify-content:space-between;\
padding:.9rem 0;border-top:1px solid #8886}\
li div{flex:1 1 12rem;min-width:0}\
b{display:block;overflow-wrap:anywhere}\
span{opacity:.75}\
.preview{display:block;box-sizing:border-box;flex-basis:100%;width:100%;height:16rem;border:0;\
border-radius:.5rem;background:#8882;overflow:hidden}\
.preview img{display:block;width:100%;height:100%;object-fit:contain}\
.large{height:75vh;height:75dvh}\
.actions{display:flex;gap:.75rem;margin:0}\
iframe.preview{background:#fff;color-scheme:light}\
@media (pointer:coarse),(max-width:40rem){.pdf{display:none}}\
audio{flex-basis:100%;width:100%}\
.note{flex-basis:100%;margin:0}\
.problem{border-left:.25rem solid #c62828;padding-left:.75rem}\
label{display:block;font-weight:600}\
input{font:inherit;box-sizing:border-box;width:100%;padding:.6rem;margin:.3rem 0 .8rem}\
.button{display:inline-block;font:inherit;font-weight:600;padding:.6rem 1.2rem;border:0;\
border-radius:.5rem;background:#1f5fbf;color:#fff;text-decoration:none;cursor:pointer}";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_browser_can_show_gets_a_preview() {
        let of = |name: &str, size| Previews::new(2).file("/f/1/2", name, size);
        for (name, element) in [
            ("Foto.jpg", "<img "),
            ("Probe.mp4", "<video "),
            ("Ansage.mp3", "<audio "),
            ("Plan.pdf", ">Ansehen<"),
            ("Patch.csv", ">Ansehen<"),
        ] {
            let html = of(name, 9);
            assert!(html.contains(element), "{html}");
            assert!(html.contains("\"/f/1/2?show=true"), "{html}");
            assert!(html.contains("href=\"/f/1/2\""), "{html}");
            assert!(!html.contains("<iframe"), "{html}");
            // Leere Dateien zeigen nichts.
            assert!(!of(name, 0).contains("show=true"), "{name}");
        }
        for name in ["Alles.zip", "Logo.svg", "Seite.html"] {
            assert!(!of(name, 9).contains("show=true"), "{name}");
        }
        // Große Bilder erst nach einem Klick.
        let large = of("Foto.jpg", LARGEST_PICTURE + 1);
        assert!(!large.contains("<img") && large.contains("Ansehen"));
        let html = of("\"><script>.jpg", 9);
        assert!(!html.contains("<script"), "{html}");
    }

    #[test]
    fn a_single_document_is_shown_at_once() {
        for name in ["Plan.pdf", "Patch.csv"] {
            let html = Previews::new(1).file("/f/1/2", name, 9);
            assert!(html.contains("<iframe "), "{html}");
        }
        let html = Previews::new(1).file("/f/1/2", "Log.txt", 3_000_000);
        assert!(!html.contains("<iframe ") && html.contains("Ansehen"));
    }

    #[test]
    fn many_videos_do_not_all_load_at_once() {
        let mut previews = Previews::new(50);
        let pages: Vec<_> = (0..50)
            .map(|_| previews.file("/f/1/2", "Probe.mp4", 9))
            .collect();
        let loading = pages.iter().filter(|html| html.contains("\"metadata\""));
        assert_eq!(loading.count(), VIDEOS_WITH_PICTURE);
    }

    #[test]
    fn sizes_are_readable() {
        for (bytes, expected) in [
            (0, "0 Bytes"),
            (999, "999 Bytes"),
            (1_000, "1,0 KB"),
            (4_294_967_296, "4,2 GB"),
            (u64::MAX, "18446744,0 TB"),
        ] {
            assert_eq!(readable_size(bytes), expected);
        }
    }
}
