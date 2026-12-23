//! Die öffentliche Seite hinter dem Link. Sie kommt ohne JavaScript aus.

use std::fmt::Write;

use axum::{
    Form,
    extract::{Path, State, rejection::FormRejection},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{ACCEPT, CONTENT_RANGE, CONTENT_TYPE, RETRY_AFTER},
    },
    response::{IntoResponse, Response},
};
use ep_core::PasswordCheck;
use ep_sync::temp_share::{Link, SharedPage, SharedPageFile, limits};
use serde::Deserialize;

use crate::{
    Host, cookie_value,
    link_page::{Previews, escape, page, password_form, problem_note, readable_size, reopen},
    relay::{NotAvailable, Overview},
};

const COOKIE_NAME: &str = "ep_temp_share";

const NOT_FOUND: &str = "Dieser Link gilt nicht. Vielleicht ist er abgelaufen, oder das Gerät mit \
                         der Datei ist gerade nicht verbunden. Frag am besten die Person, die ihn \
                         dir geschickt hat.";

/// Zeigt, was hinter dem Link steckt. Bilder und Videos holt erst der Browser dazu.
/// Vorschauen in Messengern lesen nur die Seite und übertragen deshalb nichts.
pub async fn show<H: Host>(
    State(host): State<H>,
    Path(link): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(link) = link.parse::<Link>() else {
        return not_available(&host, None, NotAvailable::NotFound);
    };
    let relay = host.relay();
    match relay.overview(link) {
        None => not_available(&host, None, NotAvailable::NotFound),
        Some(overview) => {
            let password = relay.check_access(link, access_from(&headers));
            let is_open = !overview.needs_password || password == PasswordCheck::Correct;
            if wants_json(&headers) {
                return as_json(overview, is_open);
            }
            page(StatusCode::OK, &overview_html(link, &overview, is_open, ""))
        }
    }
}

/// Browser nennen immer auch HTML.
fn wants_json(headers: &HeaderMap) -> bool {
    headers
        .get(ACCEPT)
        .is_some_and(|accept| accept.as_bytes() == SharedPage::MEDIA_TYPE.as_bytes())
}

fn as_json(overview: Overview, is_open: bool) -> Response {
    let files = overview.files.into_iter();
    let page = SharedPage {
        sender: overview.sender,
        files: files
            .map(|file| SharedPageFile {
                name: file.name,
                size: file.stamp.size,
            })
            .collect(),
        needs_password: !is_open,
    };
    let headers = [(CONTENT_TYPE, SharedPage::MEDIA_TYPE)];
    (headers, page.to_json()).into_response()
}

#[derive(Deserialize)]
pub struct PasswordForm {
    password: String,
}

/// Prüft das Passwort und merkt sich das Ergebnis im Browser. So lässt sich ein
/// abgebrochener Download ohne neue Eingabe fortsetzen.
pub async fn enter_password<H: Host>(
    State(host): State<H>,
    Path(link): Path<String>,
    headers: HeaderMap,
    form: Result<Form<PasswordForm>, FormRejection>,
) -> Response {
    let Ok(link) = link.parse::<Link>() else {
        return not_available(&host, None, NotAvailable::NotFound);
    };
    // Was sich nicht lesen lässt, ist ein falsches Passwort.
    let password = form.map_or(String::new(), |Form(form)| form.password);
    match check_password(&host, link, password).await {
        Ok(access) => {
            let cookie = access.as_deref().map(|access| (COOKIE_NAME, access));
            reopen(&link.path(), cookie, host.is_protected(&headers))
        }
        Err(PasswordProblem::NotAvailable(reason)) => not_available(&host, Some(link), reason),
        Err(PasswordProblem::Other(response)) => *response,
    }
}

enum PasswordProblem {
    NotAvailable(NotAvailable),
    Other(Box<Response>),
}

impl From<NotAvailable> for PasswordProblem {
    fn from(reason: NotAvailable) -> Self {
        Self::NotAvailable(reason)
    }
}

/// Liefert den Wert für das Cookie, wenn es ein Passwort gibt.
async fn check_password<H: Host>(
    host: &H,
    link: Link,
    password: String,
) -> Result<Option<String>, PasswordProblem> {
    let relay = host.relay();
    let Some(gate) = relay.begin_password_attempt(link)? else {
        return Ok(None);
    };
    if password.chars().count() > limits::PASSWORD {
        return Err(NotAvailable::WrongPassword.into());
    }
    let is_correct = host
        .matches(password, gate.hash)
        .await
        .map_err(|response| PasswordProblem::Other(Box::new(response)))?;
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
pub fn not_available<H: Host>(host: &H, link: Option<Link>, reason: NotAvailable) -> Response {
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
        NotAvailable::NoChecksums => (
            StatusCode::NOT_IMPLEMENTED,
            "Das Gerät mit der Datei kann noch keine Prüfsummen berechnen.",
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
        .and_then(|link| Some((link, host.relay().overview(link)?)));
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
    let mut previews = Previews::new(overview.files.len());
    for (number, file) in overview.files.iter().enumerate() {
        let name = escape(&file.name);
        let size = readable_size(file.stamp.size);
        let actions = if is_open {
            previews.file(&format!("{path}/{number}"), &file.name, file.stamp.size)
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
            "<li><div><b>{name}</b><span>{size}</span></div>{actions}{changed}</li>"
        )
        .expect("Schreiben in einen String gelingt immer");
    }
    html.push_str("</ul>\n");
    html.push_str(&problem_note(problem));
    if !is_open {
        html.push_str(&password_form(&path));
    }
    html
}
