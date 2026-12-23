//! Was die öffentlichen Seiten hinter einem Link gemeinsam haben, beim Tempshare
//! und bei den Links zu Dateien. Sie kommen ohne JavaScript aus.

use axum::{
    http::{
        HeaderValue, StatusCode,
        header::{
            CONTENT_SECURITY_POLICY, LOCATION, REFERRER_POLICY, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
        },
    },
    response::{Html, IntoResponse, Response},
};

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

pub fn page(status: StatusCode, content: &str) -> Response {
    let html = format!(
        "<!doctype html>\n<html lang=\"de\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"robots\" content=\"noindex\">\n<title>Datei laden</title>\n\
         <style>{STYLE}</style>\n</head>\n<body>\n<main>\n{content}</main>\n</body>\n</html>\n"
    );
    let headers = [
        (
            CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; \
             base-uri 'none'; frame-ancestors 'none'",
        ),
        // Der Link ist das Geheimnis und darf nicht zu anderen Seiten wandern.
        (REFERRER_POLICY, "no-referrer"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (status, headers, Html(html)).into_response()
}

const STYLE: &str = "\
:root{color-scheme:light dark;font:1.0625rem/1.5 system-ui,sans-serif}\
body{margin:0;padding:1.5rem 1rem}\
main{max-width:34rem;margin:auto}\
h1{font-size:1.4rem;overflow-wrap:anywhere}\
ul{list-style:none;padding:0}\
li{display:flex;flex-wrap:wrap;gap:.75rem;align-items:center;justify-content:space-between;\
padding:.9rem 0;border-top:1px solid #8886}\
li div{flex:1 1 12rem;min-width:0}\
b{display:block;overflow-wrap:anywhere}\
span{opacity:.75}\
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
