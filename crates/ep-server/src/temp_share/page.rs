//! Die öffentliche Seite hinter dem Link. Sie kommt ohne JavaScript aus.

use std::fmt::Write;

use axum::{
    Form,
    extract::{Path, State, rejection::FormRejection},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{
            CONTENT_RANGE, CONTENT_SECURITY_POLICY, LOCATION, REFERRER_POLICY, RETRY_AFTER,
            SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
        },
    },
    response::{Html, IntoResponse, Response},
};
use ep_core::PasswordCheck;
use ep_sync::temp_share::{Link, limits};
use serde::Deserialize;

use super::relay::{NotAvailable, Overview};
use crate::{
    auth::{Password, cookie_value},
    caldav::{escape, is_protected},
    error::ApiError,
    server::AppState,
};

const COOKIE_NAME: &str = "ep_temp_share";

const NOT_FOUND: &str = "Dieser Link gilt nicht. Vielleicht ist er abgelaufen, oder das Gerät mit \
                         der Datei ist gerade nicht verbunden. Frag am besten die Person, die ihn \
                         dir geschickt hat.";

/// Zeigt, was hinter dem Link steckt. Geladen wird erst nach einem Klick, damit
/// Vorschauen in Messengern nichts übertragen.
pub async fn show(
    State(state): State<AppState>,
    Path(link): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(link) = link.parse::<Link>() else {
        return not_available(&state, None, NotAvailable::NotFound);
    };
    let relay = &state.temp_shares;
    match relay.overview(link) {
        None => not_available(&state, None, NotAvailable::NotFound),
        Some(overview) => {
            let password = relay.check_access(link, access_from(&headers));
            let is_open = !overview.needs_password || password == PasswordCheck::Correct;
            page(StatusCode::OK, &overview_html(link, &overview, is_open, ""))
        }
    }
}

#[derive(Deserialize)]
pub struct PasswordForm {
    password: String,
}

/// Prüft das Passwort und merkt sich das Ergebnis im Browser. So lässt sich ein
/// abgebrochener Download ohne neue Eingabe fortsetzen.
pub async fn enter_password(
    State(state): State<AppState>,
    Path(link): Path<String>,
    headers: HeaderMap,
    form: Result<Form<PasswordForm>, FormRejection>,
) -> Response {
    let Ok(link) = link.parse::<Link>() else {
        return not_available(&state, None, NotAvailable::NotFound);
    };
    // Was sich nicht lesen lässt, ist ein falsches Passwort.
    let password = form.map_or(String::new(), |Form(form)| form.password);
    match check_password(&state, link, password).await {
        Ok(access) => {
            let mut response = StatusCode::SEE_OTHER.into_response();
            let headers_out = response.headers_mut();
            let path = link.path();
            let location = HeaderValue::try_from(&path).expect("der Link ist ASCII");
            headers_out.insert(LOCATION, location);
            if let Some(access) = access {
                // Ohne HTTPS, etwa im lokalen Netz, nähme der Browser ein Cookie
                // mit `Secure` nicht an.
                let secure = if is_protected(&headers) {
                    "; Secure"
                } else {
                    ""
                };
                let cookie =
                    format!("{COOKIE_NAME}={access}; Path={path}; HttpOnly; SameSite=Lax{secure}");
                let cookie = HeaderValue::try_from(cookie).expect("das Cookie ist ASCII");
                headers_out.insert(SET_COOKIE, cookie);
            }
            response
        }
        Err(PasswordProblem::NotAvailable(reason)) => not_available(&state, Some(link), reason),
        Err(PasswordProblem::Other(error)) => error.into_response(),
    }
}

enum PasswordProblem {
    NotAvailable(NotAvailable),
    Other(ApiError),
}

impl From<NotAvailable> for PasswordProblem {
    fn from(reason: NotAvailable) -> Self {
        Self::NotAvailable(reason)
    }
}

/// Liefert den Wert für das Cookie, wenn es ein Passwort gibt.
async fn check_password(
    state: &AppState,
    link: Link,
    password: String,
) -> Result<Option<String>, PasswordProblem> {
    let relay = &state.temp_shares;
    let Some(gate) = relay.begin_password_attempt(link)? else {
        return Ok(None);
    };
    if password.chars().count() > limits::PASSWORD {
        return Err(NotAvailable::WrongPassword.into());
    }
    let is_correct = state
        .auth
        .matches(Password::from(password), gate.hash)
        .await
        .map_err(PasswordProblem::Other)?;
    if !is_correct {
        return Err(NotAvailable::WrongPassword.into());
    }
    relay.password_correct(link);
    Ok(Some(gate.access))
}

pub fn access_from(headers: &HeaderMap) -> Option<&str> {
    cookie_value(headers, COOKIE_NAME)
}

/// Sagt dem Empfänger, warum es nicht weitergeht.
pub fn not_available(state: &AppState, link: Option<Link>, reason: NotAvailable) -> Response {
    let wait_text;
    let (status, text) = match &reason {
        NotAvailable::NotFound => (StatusCode::NOT_FOUND, NOT_FOUND),
        NotAvailable::PasswordRequired => (
            StatusCode::FORBIDDEN,
            "Für diesen Link brauchst du ein Passwort.",
        ),
        NotAvailable::WrongPassword => (StatusCode::FORBIDDEN, "Das Passwort ist falsch."),
        NotAvailable::MustWait(wait) => {
            wait_text = format!("{wait}.");
            (StatusCode::TOO_MANY_REQUESTS, wait_text.as_str())
        }
        NotAvailable::TooManyDownloads => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Gerade laden schon zu viele. Bitte versuch es in ein paar Minuten noch einmal.",
        ),
        NotAvailable::DeviceSilent => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Das Gerät mit der Datei antwortet nicht. Bitte versuch es gleich noch einmal.",
        ),
        NotAvailable::Unreadable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Die Datei lässt sich auf dem Gerät nicht mehr lesen. Frag am besten die Person, die \
             dir den Link geschickt hat.",
        ),
        NotAvailable::RangeNotSatisfiable { .. } => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            "Diesen Teil der Datei gibt es nicht. Bitte lade sie noch einmal ganz.",
        ),
    };
    let asks_for_password = matches!(
        reason,
        NotAvailable::PasswordRequired | NotAvailable::WrongPassword
    );
    let overview = link
        .filter(|_| asks_for_password)
        .and_then(|link| Some((link, state.temp_shares.overview(link)?)));
    let mut response = match overview {
        Some((link, overview)) => page(status, &overview_html(link, &overview, false, text)),
        None => page(status, &format!("<h1>Datei laden</h1>\n<p>{text}</p>\n")),
    };
    let headers = response.headers_mut();
    match reason {
        NotAvailable::MustWait(wait) => {
            headers.insert(RETRY_AFTER, HeaderValue::from(wait.as_whole_seconds()));
        }
        NotAvailable::RangeNotSatisfiable { size } => {
            let range = HeaderValue::try_from(format!("bytes */{size}"));
            headers.insert(CONTENT_RANGE, range.expect("ist ASCII"));
        }
        _ => {}
    }
    response
}

fn overview_html(link: Link, overview: &Overview, is_open: bool, problem: &str) -> String {
    let path = link.path();
    let mut html = format!(
        "<h1>{} teilt mit dir</h1>\n<ul>\n",
        escape(&overview.sender)
    );
    for (number, file) in overview.files.iter().enumerate() {
        let name = escape(&file.name);
        let size = readable_size(file.stamp.size);
        let button = if is_open {
            format!("<a class=\"button\" href=\"{path}/{number}\" rel=\"nofollow\">Laden</a>")
        } else {
            String::new()
        };
        let changed = if file.has_changed {
            "<p class=\"note\">Diese Datei wurde geändert, seit sie geteilt wird. Ein \
             abgebrochener Download beginnt von vorn.</p>"
        } else {
            ""
        };
        writeln!(
            html,
            "<li><div><b>{name}</b><span>{size}</span></div>{button}{changed}</li>"
        )
        .expect("Schreiben in einen String gelingt immer");
    }
    html.push_str("</ul>\n");
    if !problem.is_empty() {
        writeln!(html, "<p class=\"problem\" role=\"alert\">{problem}</p>")
            .expect("Schreiben in einen String gelingt immer");
    }
    if !is_open {
        writeln!(
            html,
            "<form method=\"post\" action=\"{path}\">\n\
             <label for=\"password\">Passwort</label>\n\
             <input id=\"password\" name=\"password\" type=\"password\" \
             autocomplete=\"off\" required>\n\
             <button class=\"button\">Weiter</button>\n</form>"
        )
        .expect("Schreiben in einen String gelingt immer");
    }
    html
}

/// Zum Beispiel „1,5 GB“, gerechnet wie auf Handys und Macs mit 1000.
fn readable_size(bytes: u64) -> String {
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

fn page(status: StatusCode, content: &str) -> Response {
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
