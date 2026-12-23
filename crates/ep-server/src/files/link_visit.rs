//! Die öffentliche Seite hinter einem Link nach außen.
//!
//! Falsche, abgelaufene und zurückgenommene Links antworten gleich. Name und
//! Größe erscheinen erst nach Passwort oder Anmeldung. Links gehören nicht ins
//! Protokoll.

use std::fmt::Write;

use axum::{
    Form,
    extract::{
        Path, Query, State,
        rejection::{FormRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, Method, StatusCode, header::REFRESH},
    response::Response,
};
use ep_core::{AccessDenied, Id, LinkAccess, NodeKind, PasswordCheck, ProjectFiles};
use ep_share_relay::attachment;
use ep_store::{FileLink, LinkLock};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::download;
use crate::{
    auth::{Password, cookie_value, hex, is_signed_in, now},
    caldav::{escape, is_protected},
    error::ApiError,
    link_page::{
        Previews, ShowQuery, failure, page, password_form, problem_note, readable_size, reopen,
    },
    server::{AppState, Endpoint},
};

const COOKIE_NAME: &str = "ep_file_link";
const TITLE: &str = "Dateien laden";

const NOT_FOUND: &str = "Dieser Link gilt nicht. Vielleicht ist er abgelaufen oder wurde \
                         zurückgenommen. Frag am besten die Person, die ihn dir geschickt hat.";

pub fn endpoints() -> [Endpoint; 3] {
    [
        Endpoint::new(Method::GET, "/f/{link}", show),
        // Speichert nichts, nur der Browser merkt sich etwas.
        Endpoint::new(Method::POST, "/f/{link}", enter_password).also_while_standing_in(),
        Endpoint::new(Method::GET, "/f/{link}/{entry}", show_entry),
    ]
}

/// Der Teil der Adresse nach dem Servernamen.
pub fn page_path(secret: Id) -> String {
    format!("/f/{secret}")
}

/// Warum es hinter dem Link nicht weitergeht.
enum Problem {
    NotFound,
    PasswordRequired { path: String, is_wrong: bool },
    SignInRequired { path: String },
    Other(ApiError),
}

impl<T: Into<ApiError>> From<T> for Problem {
    fn from(error: T) -> Self {
        Self::Other(error.into())
    }
}

/// Sucht den Link. Ob er gerade gilt, prüft erst [`Visit::check`].
async fn find(state: &AppState, link: &str) -> Result<(FileLink, ProjectFiles), Problem> {
    let secret = link.parse().map_err(|_| Problem::NotFound)?;
    let found = state.store.open_file_link(secret).await?;
    found.ok_or(Problem::NotFound)
}

/// Ein Link, der gerade gilt und dessen Passwort oder Anmeldung stimmt.
struct Visit {
    link: FileLink,
    files: ProjectFiles,
    /// Liegt hinter dem Link, nie daneben.
    entry: Id,
}

impl Visit {
    /// Ohne `entry` geht es um das Ziel des Links selbst.
    async fn begin(
        state: &AppState,
        link: &str,
        entry: Option<&str>,
        headers: &HeaderMap,
    ) -> Result<Self, Problem> {
        let (link, files) = find(state, link).await?;
        let access = LinkAccess {
            now: now(),
            password: check_cookie(&link, headers),
            signed_in: link.lock == LinkLock::SignIn && is_signed_in(state, headers).await?,
        };
        Self::check(link, files, entry, access)
    }

    fn check(
        link: FileLink,
        files: ProjectFiles,
        entry: Option<&str>,
        access: LinkAccess,
    ) -> Result<Self, Problem> {
        // Eine unlesbare Kennung zählt erst nach Passwort und Anmeldung.
        let wanted = match entry {
            None => Some(link.entry),
            Some(text) => text.parse().ok(),
        };
        let entry = wanted.unwrap_or(link.entry);
        let path = page_path(link.secret);
        match files.tree.check_link(link.id, access, entry) {
            Ok(()) if wanted.is_some() => Ok(Self { link, files, entry }),
            Ok(())
            | Err(
                AccessDenied::NotShared | AccessDenied::LinkRevoked | AccessDenied::LinkExpired,
            ) => Err(Problem::NotFound),
            // Falsch ist hier höchstens ein altes Cookie, kein getipptes Passwort.
            Err(AccessDenied::PasswordRequired | AccessDenied::WrongPassword) => {
                Err(Problem::PasswordRequired {
                    path,
                    is_wrong: false,
                })
            }
            Err(AccessDenied::SignInRequired) => Err(Problem::SignInRequired { path }),
        }
    }

    fn page(&self) -> Response {
        let Some(node) = self.files.nodes.get(&self.entry) else {
            return explain(Problem::NotFound, &HeaderMap::new());
        };
        let path = page_path(self.link.secret);
        let mut entries = match node.kind {
            NodeKind::File(_) => vec![(self.entry, node)],
            NodeKind::Folder => {
                let nodes = self.files.nodes.iter();
                nodes
                    .filter(|(id, _)| self.files.tree.parent_of(**id) == Some(self.entry))
                    .map(|(&id, node)| (id, node))
                    .collect()
            }
        };
        entries.sort_by_cached_key(|(id, node)| {
            let is_file = node.kind != NodeKind::Folder;
            (is_file, node.name.to_lowercase(), *id)
        });

        let mut html = match node.kind {
            NodeKind::File(_) => "<h1>Geteilte Datei</h1>\n".to_owned(),
            NodeKind::Folder => format!("<h1>{}</h1>\n", escape(&node.name)),
        };
        // Über das Ziel des Links geht es nie hinaus.
        if self.entry != self.link.entry
            && let Some(parent) = self.files.tree.parent_of(self.entry)
            && let Some(parent_node) = self.files.nodes.get(&parent)
        {
            let name = escape(&parent_node.name);
            writeln!(
                html,
                "<p><a href=\"{path}/{parent}\">Zurück zu „{name}“</a></p>"
            )
            .expect("Schreiben in einen String gelingt immer");
        }
        if entries.is_empty() {
            html.push_str("<p>Dieser Ordner ist leer.</p>\n");
        }
        html.push_str("<ul>\n");
        let files = entries
            .iter()
            .filter(|(_, node)| node.kind != NodeKind::Folder);
        let mut previews = Previews::new(files.count());
        for (id, node) in entries {
            let name = escape(&node.name);
            let address = format!("{path}/{id}");
            let (detail, actions) = match node.kind {
                NodeKind::Folder => (
                    "Ordner".to_owned(),
                    format!("<a class=\"button\" href=\"{address}\" rel=\"nofollow\">Öffnen</a>"),
                ),
                NodeKind::File(Some(content)) => (
                    readable_size(content.size),
                    previews.file(&address, &node.name, content.size),
                ),
                NodeKind::File(None) => ("Der Inhalt fehlt gerade".to_owned(), String::new()),
            };
            writeln!(
                html,
                "<li><div><b>{name}</b><span>{detail}</span></div>{actions}</li>"
            )
            .expect("Schreiben in einen String gelingt immer");
        }
        html.push_str("</ul>\n");
        page(StatusCode::OK, &html)
    }
}

/// Zeigt, was hinter dem Link steckt. Bilder und Videos holt erst der Browser dazu.
/// Vorschauen in Messengern lesen nur die Seite und übertragen deshalb nichts.
async fn show(
    State(state): State<AppState>,
    Path(link): Path<String>,
    headers: HeaderMap,
) -> Response {
    match Visit::begin(&state, &link, None, &headers).await {
        Ok(visit) => visit.page(),
        Err(problem) => explain(problem, &headers),
    }
}

/// Lädt oder zeigt eine Datei oder öffnet einen Ordner.
async fn show_entry(
    State(state): State<AppState>,
    Path((link, entry)): Path<(String, String)>,
    query: Result<Query<ShowQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    let visit = match Visit::begin(&state, &link, Some(&entry), &headers).await {
        Ok(visit) => visit,
        Err(problem) => return explain(problem, &headers),
    };
    match visit.files.nodes.get(&visit.entry) {
        Some(node) if node.kind != NodeKind::Folder => {
            let answer = if query.is_ok_and(|Query(query)| query.show) {
                attachment::headers_to_show(&node.name)
            } else {
                attachment::headers(&node.name)
            };
            download::send(&state, node.kind, answer, &headers)
                .await
                .unwrap_or_else(|error| failure(TITLE, &error))
        }
        _ => visit.page(),
    }
}

#[derive(Deserialize)]
struct PasswordForm {
    password: String,
}

/// Prüft das Passwort und merkt sich das Ergebnis im Browser. So lässt sich ein
/// abgebrochener Download ohne neue Eingabe fortsetzen.
async fn enter_password(
    State(state): State<AppState>,
    Path(link): Path<String>,
    headers: HeaderMap,
    form: Result<Form<PasswordForm>, FormRejection>,
) -> Response {
    // Was sich nicht lesen lässt, ist ein falsches Passwort.
    let password = form.map_or(String::new(), |Form(form)| form.password);
    match check_password(&state, &link, password.into()).await {
        Ok((path, access)) => {
            let cookie = access.as_deref().map(|access| (COOKIE_NAME, access));
            reopen(&path, cookie, is_protected(&headers))
        }
        Err(problem) => explain(problem, &headers),
    }
}

/// Liefert die Adresse der Seite und den Wert für das Cookie. Dieser fehlt, wenn
/// der Link kein Passwort hat.
async fn check_password(
    state: &AppState,
    link: &str,
    password: Password,
) -> Result<(String, Option<String>), Problem> {
    let (link, files) = find(state, link).await?;
    // Ein abgelaufener Link soll auch hier aussehen wie ein falscher.
    let access = LinkAccess {
        now: now(),
        password: PasswordCheck::Correct,
        signed_in: true,
    };
    let Visit { link, .. } = Visit::check(link, files, None, access)?;
    let path = page_path(link.secret);
    let LinkLock::Password(hash) = link.lock else {
        return Ok((path, None));
    };
    let access = access_token(&hash);
    let link = link.id;
    // Was als Passwort nicht erlaubt ist, muss der Server gar nicht erst prüfen.
    if password.has_valid_link_length() && state.auth.matches_link(link, password, hash).await? {
        Ok((path, Some(access)))
    } else {
        Err(Problem::PasswordRequired {
            path,
            is_wrong: true,
        })
    }
}

/// Was der Browser nach dem richtigen Passwort vorzeigt. Der Hash enthält Zufall
/// und verlässt den Server nie, deshalb lässt sich der Wert nicht erraten.
fn access_token(password_hash: &str) -> String {
    hex(&Sha256::digest(format!(
        "EventPlanner file link v1 {password_hash}"
    )))
}

fn check_cookie(link: &FileLink, headers: &HeaderMap) -> PasswordCheck {
    let (LinkLock::Password(hash), Some(value)) = (&link.lock, cookie_value(headers, COOKIE_NAME))
    else {
        return PasswordCheck::Missing;
    };
    // Vergleicht Prüfsummen. So verrät die Dauer nicht, wie viele Zeichen schon
    // stimmen.
    if Sha256::digest(value) == Sha256::digest(access_token(hash)) {
        PasswordCheck::Correct
    } else {
        PasswordCheck::Wrong
    }
}

/// Sagt dem Empfänger, warum es nicht weitergeht.
fn explain(problem: Problem, request: &HeaderMap) -> Response {
    match problem {
        Problem::NotFound => page(
            StatusCode::NOT_FOUND,
            &format!("<h1>{TITLE}</h1>\n<p>{NOT_FOUND}</p>\n"),
        ),
        Problem::PasswordRequired { path, is_wrong } => {
            let note = if is_wrong {
                "Das Passwort ist falsch."
            } else {
                ""
            };
            let content = format!(
                "<h1>{TITLE}</h1>\n<p>Für diesen Link brauchst du ein Passwort.</p>\n{}{}",
                problem_note(note),
                password_form(&path)
            );
            page(StatusCode::FORBIDDEN, &content)
        }
        Problem::SignInRequired { path } => {
            let content = format!(
                "<h1>{TITLE}</h1>\n\
                 <p>Für diesen Link musst du im Event Planner angemeldet sein. Melde dich an, \
                 komm dann hierher zurück und klick auf „Weiter“.</p>\n\
                 <p><a class=\"button\" href=\"/\" target=\"_blank\" rel=\"noopener\">Anmelden</a> \
                 <a class=\"button\" href=\"{path}\">Weiter</a></p>\n"
            );
            let mut response = page(StatusCode::FORBIDDEN, &content);
            // Kommt jemand von einer anderen Website, etwa aus dem Webmailer,
            // schickt der Browser das Cookie der Anmeldung nicht mit. Beim
            // zweiten Aufruf kommt er von hier, dann klappt es.
            let is_foreign = request
                .get("sec-fetch-site")
                .is_some_and(|site| site == "cross-site");
            if is_foreign {
                let again = HeaderValue::try_from(format!("0;url={path}"));
                let again = again.expect("der Link ist ASCII");
                response.headers_mut().insert(REFRESH, again);
            }
            response
        }
        Problem::Other(error) => failure(TITLE, &error),
    }
}
