//! Woher eine Datei kommt: der Link und der Weg zum Absender.

use std::{error::Error, fmt, io, time::Duration};

use ep_discovery::recipient_config;
use ep_sync::temp_share::{Link, PAGE_PATH, ShareKeys, SharedPage};
use reqwest::{
    Client, ClientBuilder, RequestBuilder, Response, StatusCode, Url,
    header::{
        ACCEPT, CONTENT_RANGE, COOKIE, ETAG, HeaderMap, IF_RANGE, RANGE, RETRY_AFTER, SET_COOKIE,
    },
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use tokio::net::lookup_host;

use crate::server::read_content;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// Länger als die 60 Sekunden, die der Server auf ein verschwundenes Gerät wartet.
const SILENCE: Duration = Duration::from_secs(90);
/// Der Server wartet erst auf einen freien Platz und dann auf das Gerät.
const CHECKSUM_TIMEOUT: Duration = Duration::from_secs(150);
/// Hundert Dateien mit langen Namen passen leicht hinein.
const LARGEST_ANSWER: usize = 1024 * 1024;
/// Länger pausiert die App nicht, egal was der Server verlangt.
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

/// Hat bewusst kein `Debug`, denn mit dem Link darf jeder laden.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// Zum Beispiel `http://192.168.1.7:8481`.
    server: String,
    pub link: Link,
    way: Way,
    /// Den bekommt die App für das richtige Passwort.
    access: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Way {
    /// Das Zertifikat des Servers schützt die Verbindung.
    Https,
    /// Direkt zu einer anderen App. Beide beweisen, dass sie den Link kennen.
    Encrypted,
    Plain,
}

/// Warum es nicht weitergeht.
#[derive(Debug)]
pub enum Problem {
    Unreachable,
    /// Der Server will, dass die App so lange wartet.
    Busy(Duration),
    /// Falsch, abgelaufen oder beendet. Vielleicht fehlt auch nur das Gerät.
    NotValid,
    NeedsPassword,
    WrongPassword,
    /// Die Gegenseite kann nicht verschlüsseln.
    Unencrypted,
    /// Da antwortet etwas anderes.
    Unexpected,
    /// Die Datei hat sich beim Absender geändert.
    FileChanged,
    /// Die Prüfsumme passt nicht zum Original.
    Damaged,
    /// Das Originalgerät kann keine Prüfsummen berechnen.
    OldSender,
    NoLink,
    /// Der Pfad des Ordners ist kein gültiger Text.
    UnreadableFolder,
    Storage(io::Error),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable => "Das Gerät mit der Datei ist gerade nicht erreichbar.",
            Self::Busy(_) => {
                "Gerade geht es nicht. Vielleicht laden schon zu viele, oder der Absender hat die \
                 Datei geändert."
            }
            Self::NotValid => {
                "Der Link gilt gerade nicht. Vielleicht ist er abgelaufen, oder das Gerät mit der \
                 Datei ist nicht verbunden. Der Absender kann ihn verlängern."
            }
            Self::NeedsPassword => {
                "Das Passwort fehlt. Füge den Link noch einmal ein, dann fragt die App danach."
            }
            Self::WrongPassword => "Das Passwort ist falsch.",
            Self::Unencrypted => "Diese Verbindung ist nicht verschlüsselt.",
            Self::Unexpected => "Unter dieser Adresse gibt es keine geteilten Dateien.",
            Self::FileChanged => "Der Absender hat die Datei geändert. Sie lädt von vorn.",
            Self::Damaged => {
                "Die Datei ist anders als das Original, auch beim zweiten Versuch. Vielleicht ist \
                 das Laufwerk defekt."
            }
            Self::OldSender => {
                "Der Absender muss zuerst seine App aktualisieren oder seine Seite neu laden und \
                 neu teilen. Vorher lässt sich nicht prüfen, ob die Datei dem Original entspricht."
            }
            Self::NoLink => {
                "Das ist kein Link zu geteilten Dateien. Kopiere ihn beim Absender unter „Kurz \
                 teilen“."
            }
            Self::UnreadableFolder => {
                "Im Pfad dieses Ordners stehen Zeichen, die die App nicht lesen kann. Wähl bitte \
                 einen anderen."
            }
            Self::Storage(error) if error.kind() == io::ErrorKind::StorageFull => {
                "Auf dem Laufwerk ist kein Platz mehr."
            }
            Self::Storage(error) if error.kind() == io::ErrorKind::NotFound => {
                "Der Ordner für die Datei fehlt. Vielleicht ist das Laufwerk nicht angeschlossen."
            }
            Self::Storage(error) => {
                return write!(f, "Die Datei lässt sich nicht speichern: {error}");
            }
        })
    }
}

impl Error for Problem {}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

impl Source {
    /// Liest, was die Person eingefügt hat, auch mit der Nummer einer Datei dahinter.
    pub fn parse(text: &str) -> Result<Self, Problem> {
        let text = text.trim();
        let url = if text.contains("://") {
            Url::parse(text)
        } else {
            Url::parse(&format!("https://{text}"))
        };
        let url = url.map_err(|_| Problem::NoLink)?;
        let way = match url.scheme() {
            "https" => Way::Https,
            "http" => Way::Encrypted,
            _ => return Err(Problem::NoLink),
        };
        let path = url.path().strip_prefix(PAGE_PATH);
        let secret = path.and_then(|path| path.split('/').next());
        let link = secret.and_then(|secret| secret.parse().ok());
        let is_plain = url.username().is_empty() && url.password().is_none();
        Ok(Self {
            server: url.origin().ascii_serialization(),
            link: link.filter(|_| is_plain).ok_or(Problem::NoLink)?,
            way,
            access: None,
        })
    }

    /// Fragt, was hinter dem Link steckt, und löst dabei das Passwort ein.
    ///
    /// Ohne `may_be_unencrypted` geht der Link nie unverschlüsselt durchs Netz, sondern
    /// höchstens an ein Programm auf demselben Rechner.
    pub async fn look(
        &mut self,
        password: Option<&str>,
        may_be_unencrypted: bool,
    ) -> Result<SharedPage, Problem> {
        let mut page = self.page().await;
        let may_be_plain = may_be_unencrypted || self.is_this_computer();
        if matches!(page, Err(Problem::Unencrypted)) && may_be_plain {
            self.way = Way::Plain;
            page = self.page().await;
        }
        let page = page?;
        match password {
            _ if !page.needs_password => Ok(page),
            Some(password) => {
                self.enter(password).await?;
                self.page().await
            }
            None => Err(Problem::NeedsPassword),
        }
    }

    fn is_this_computer(&self) -> bool {
        let url = Url::parse(&self.server).ok();
        let host = url.and_then(|url| url.host_str().map(str::to_owned));
        host.is_some_and(|host| match host.parse::<std::net::IpAddr>() {
            Ok(address) => address.is_loopback(),
            Err(_) => host == "[::1]",
        })
    }

    async fn page(&self) -> Result<SharedPage, Problem> {
        let sender = self.connect().await?;
        let asking = sender.get("").header(ACCEPT, SharedPage::MEDIA_TYPE);
        let response = send(asking.timeout(ANSWER_TIMEOUT)).await?;
        let content = read_content(response, LARGEST_ANSWER).await;
        let text = content.ok().and_then(|bytes| String::from_utf8(bytes).ok());
        let page = text.and_then(|text| SharedPage::from_json(&text).ok());
        page.ok_or(Problem::Unexpected)
    }

    async fn enter(&mut self, password: &str) -> Result<(), Problem> {
        let sender = self.connect().await?;
        let form = [("password", password)];
        let entering = sender.client.post(sender.url("")).form(&form);
        let response = match send(entering.timeout(ANSWER_TIMEOUT)).await {
            Err(Problem::NeedsPassword) => return Err(Problem::WrongPassword),
            other => other?,
        };
        let access = access(response.headers()).ok_or(Problem::Unexpected)?;
        self.access = Some(access);
        Ok(())
    }

    /// Bereitet die Verbindung vor. Sie entsteht erst mit der ersten Anfrage.
    pub async fn connect(&self) -> Result<Sender, Problem> {
        let builder = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(SILENCE)
            .tcp_keepalive(Duration::from_secs(20))
            // Sonst ginge der Link womöglich an einen fremden Server.
            .redirect(Policy::none())
            .no_proxy();
        let (builder, server) = match self.way {
            Way::Https | Way::Plain => (builder, self.server.clone()),
            Way::Encrypted => self.encrypted(builder).await?,
        };
        Ok(Sender {
            client: builder.build().map_err(|_| Problem::Unreachable)?,
            page: format!("{server}{}", self.link.path()),
            access: self.access.clone(),
        })
    }

    async fn encrypted(&self, builder: ClientBuilder) -> Result<(ClientBuilder, String), Problem> {
        let url = Url::parse(&self.server).map_err(|_| Problem::NoLink)?;
        let host = url.host_str().ok_or(Problem::NoLink)?;
        let port = url.port_or_known_default().ok_or(Problem::NoLink)?;
        let addresses = lookup_host(format!("{host}:{port}")).await;
        let addresses: Vec<_> = addresses.map_err(|_| Problem::Unreachable)?.collect();
        let keys = ShareKeys::new(self.link);
        let config = recipient_config(&keys).map_err(|_| Problem::Unreachable)?;
        let builder = builder
            .use_preconfigured_tls(config)
            .https_only(true)
            .resolve_to_addrs(&keys.name, &addresses);
        Ok((builder, format!("https://{}:{port}", keys.name)))
    }
}

/// Stellt Anfragen zu einem Link.
pub struct Sender {
    client: Client,
    page: String,
    access: Option<String>,
}

/// Der Anfang einer Antwort mit dem Rest einer Datei.
pub struct Rest {
    pub start: u64,
    pub size: u64,
    /// Ändert sich mit der Datei.
    pub tag: String,
    pub response: Response,
}

impl Sender {
    fn url(&self, rest: &str) -> String {
        format!("{}{rest}", self.page)
    }

    fn get(&self, rest: &str) -> RequestBuilder {
        let request = self.client.get(self.url(rest));
        match &self.access {
            Some(access) => request.header(COOKIE, access),
            None => request,
        }
    }

    /// Lädt ab `start`, falls die Datei noch die mit `tag` ist, sonst von vorn.
    pub async fn load(
        &self,
        number: usize,
        start: u64,
        tag: Option<&str>,
    ) -> Result<Rest, Problem> {
        let mut request = self.get(&format!("/{number}"));
        if let Some(tag) = tag.filter(|_| start > 0) {
            request = request
                .header(RANGE, format!("bytes={start}-"))
                .header(IF_RANGE, tag);
        }
        let response = send(request).await?;
        let tag = tag_of(&response).ok_or(Problem::Unexpected)?;
        let (start, size) = match response.status() {
            StatusCode::PARTIAL_CONTENT => {
                let range = response.headers().get(CONTENT_RANGE);
                let size = range.and_then(|range| {
                    let range = range.to_str().ok()?.strip_prefix("bytes ")?;
                    let (range, size) = range.split_once('/')?;
                    let first = range.split_once('-')?.0;
                    (first.parse() == Ok(start)).then(|| size.parse().ok())?
                });
                (start, size)
            }
            _ => (0, response.content_length()),
        };
        Ok(Rest {
            start,
            size: size.ok_or(Problem::Unexpected)?,
            tag,
            response,
        })
    }

    /// Die Prüfsumme eines Teils beim Absender und zu welchem Stand sie gehört.
    pub async fn checksum(
        &self,
        number: usize,
        start: u64,
        length: u64,
    ) -> Result<(String, String), Problem> {
        let path = format!("/{number}/checksum?start={start}&length={length}");
        let response = send(self.get(&path).timeout(CHECKSUM_TIMEOUT)).await?;
        let tag = tag_of(&response).ok_or(Problem::Unexpected)?;
        let content = read_content(response, blake3::OUT_LEN * 2).await;
        let text = content.ok().and_then(|bytes| String::from_utf8(bytes).ok());
        Ok((tag, text.ok_or(Problem::Unreachable)?))
    }
}

fn tag_of(response: &Response) -> Option<String> {
    let tag = response.headers().get(ETAG)?.to_str().ok()?;
    Some(tag.to_owned())
}

/// Das Cookie der Seite, so wie es zurück an sie geht.
fn access(headers: &HeaderMap) -> Option<String> {
    let cookie = headers.get(SET_COOKIE)?.to_str().ok()?;
    let pair = cookie.split(';').next()?.trim();
    pair.contains('=').then(|| pair.to_owned())
}

async fn send(request: RequestBuilder) -> Result<Response, Problem> {
    let response = request.send().await.map_err(|error| match () {
        () if speaks_no_tls(&error) => Problem::Unencrypted,
        // Diese App kennt den Link nicht oder nicht mehr.
        () if was_turned_away(&error) => Problem::NotValid,
        () => Problem::Unreachable,
    })?;
    let wait = response.headers().get(RETRY_AFTER);
    let wait = wait.and_then(|wait| wait.to_str().ok()?.parse().ok());
    let wait = wait.map_or(Duration::ZERO, Duration::from_secs);
    match response.status() {
        StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::SEE_OTHER => Ok(response),
        StatusCode::FORBIDDEN => Err(Problem::NeedsPassword),
        StatusCode::NOT_FOUND => Err(Problem::NotValid),
        // Die Datei ist jetzt kürzer.
        StatusCode::RANGE_NOT_SATISFIABLE => Err(Problem::FileChanged),
        StatusCode::TOO_MANY_REQUESTS => Err(Problem::Busy(wait.min(LONGEST_WAIT))),
        StatusCode::NOT_IMPLEMENTED => Err(Problem::OldSender),
        status if status.is_server_error() => Err(Problem::Busy(wait.min(LONGEST_WAIT))),
        _ => Err(Problem::Unexpected),
    }
}

/// Geht die Ursachen eines Fehlers durch, auch die in einem [`io::Error`]. Dessen
/// `source` überspringt den Fehler, den er selbst enthält.
fn has_cause(error: &reqwest::Error, check: impl Fn(&(dyn Error + 'static)) -> bool) -> bool {
    let mut cause = error.source();
    while let Some(error) = cause {
        if check(error) {
            return true;
        }
        let wrapped = error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref);
        cause = match wrapped {
            Some(wrapped) => Some(wrapped),
            None => error.source(),
        };
    }
    false
}

fn speaks_no_tls(error: &reqwest::Error) -> bool {
    has_cause(error, |cause| {
        matches!(cause.downcast_ref(), Some(rustls::Error::InvalidMessage(_)))
    })
}

/// Eine andere App legt beim Verbinden auf, wenn sie den Link nicht kennt.
fn was_turned_away(error: &reqwest::Error) -> bool {
    error.is_connect()
        && has_cause(error, |cause| {
            let is_end = |error: &io::Error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                )
            };
            cause.downcast_ref().is_some_and(is_end)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "3deda66706db505be359a17cf3315c45";

    #[test]
    fn links_are_read_as_people_paste_them() {
        for (text, server, way) in [
            (
                format!(" https://planer.example.com/s/{LINK}\n"),
                "https://planer.example.com",
                Way::Https,
            ),
            (
                format!("planer.example.com/s/{LINK}"),
                "https://planer.example.com",
                Way::Https,
            ),
            (
                format!("http://192.168.1.7:8481/s/{LINK}/3?show=true"),
                "http://192.168.1.7:8481",
                Way::Encrypted,
            ),
        ] {
            let source = Source::parse(&text).ok().unwrap();
            assert_eq!(source.server, server);
            assert_eq!(source.link.path(), format!("/s/{LINK}"));
            assert_eq!(source.way, way);
        }
        for wrong in [
            "",
            "Hallo",
            "https://planer.example.com",
            "https://planer.example.com/s/",
            "https://planer.example.com/s/123",
            &format!("https://planer.example.com/x/{LINK}"),
            &format!("https://kim@planer.example.com/s/{LINK}"),
            &format!("ftp://planer.example.com/s/{LINK}"),
        ] {
            let result = Source::parse(wrong);
            assert!(matches!(result, Err(Problem::NoLink)), "{wrong}");
        }
    }

    #[test]
    fn only_loopback_counts_as_this_computer() {
        for (server, expected) in [
            ("http://127.0.0.1:8481", true),
            ("http://[::1]:8481", true),
            ("http://192.168.1.7:8481", false),
            // Namen kann ein fremdes Netz beliebig auflösen.
            ("http://localhost:8481", false),
        ] {
            let source = Source::parse(&format!("{server}/s/{LINK}")).ok().unwrap();
            assert_eq!(source.is_this_computer(), expected, "{server}");
        }
    }
}
