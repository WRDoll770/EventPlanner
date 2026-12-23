//! Anmeldung über Keycloak oder Ähnliches im normalen Browser des Systems.
//!
//! Die App lauscht kurz auf dem eigenen Rechner. Nach der Anmeldung schickt der
//! Server den Browser mit einem Einmalcode hierher. Der Code allein ist wertlos:
//! Zum Einlösen gehört [`BrowserLogin::secret`], und das kennt nur diese App.

use std::{io, time::Duration};

use reqwest::Url;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::timeout,
};

use crate::AppError;

/// Browser schicken ihre Anfrage sofort.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Mehr liest die App von einer Anfrage nicht.
const LARGEST_REQUEST: usize = 16 * 1024;

/// Ein Anmeldeversuch, der auf den Browser wartet.
pub struct BrowserLogin {
    listener: TcpListener,
    /// Diese Adresse gehört in den Browser.
    url: String,
    /// Damit nur der Rücksprung zu diesem Versuch zählt.
    state: String,
    secret: String,
}

/// Der Browser ist mit dem Einmalcode zurück und wartet auf eine Seite.
pub struct Returned {
    pub code: String,
    browser: TcpStream,
}

impl BrowserLogin {
    /// `server` ist die gespeicherte Adresse des Servers.
    pub async fn start(server: &str) -> Result<Self, AppError> {
        // Nur von diesem Rechner aus erreichbar. Den Anschluss sucht das System aus.
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(AppError::Browser)?;
        let port = listener.local_addr().map_err(AppError::Browser)?.port();
        let (state, secret) = (random_text()?, random_text()?);
        let challenge = hex(&Sha256::digest(&secret));
        let mut url = Url::parse(server)
            .and_then(|server| server.join("api/oidc/app-login"))
            .map_err(|_| AppError::InvalidRequest)?;
        url.query_pairs_mut()
            .append_pair("port", &port.to_string())
            .append_pair("state", &state)
            .append_pair("challenge", &challenge);
        Ok(Self {
            listener,
            url: url.into(),
            state,
            secret,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// Wartet, bis der Browser mit dem Einmalcode kommt. Alles andere bekommt eine
    /// Absage und stört nicht.
    pub async fn returned(&self) -> Result<Returned, AppError> {
        // Browser öffnen manchmal Verbindungen auf Vorrat, über die nichts kommt.
        // Darum darf keine die anderen aufhalten.
        let mut open = JoinSet::new();
        loop {
            tokio::select! {
                connection = self.listener.accept() => {
                    let (browser, _) = connection.map_err(AppError::Browser)?;
                    let state = self.state.clone();
                    open.spawn(async move {
                        timeout(REQUEST_TIMEOUT, receive(browser, &state)).await.ok()?
                    });
                }
                Some(result) = open.join_next() => {
                    if let Ok(Some(returned)) = result {
                        return Ok(returned);
                    }
                }
            }
        }
    }
}

impl Returned {
    /// Zeigt im Browser, wie es ausgegangen ist.
    pub async fn show(self, has_worked: bool) {
        let text = if has_worked {
            "Du bist angemeldet. Du kannst diese Seite schließen und zum Event Planner zurückkehren."
        } else {
            "Die Anmeldung hat nicht geklappt. Bitte versuch es im Event Planner noch einmal."
        };
        // Angemeldet ist die Person auch, wenn sie diese Seite nicht mehr sieht.
        let _ = timeout(REQUEST_TIMEOUT, answer(self.browser, "200 OK", text)).await;
    }
}

async fn receive(mut browser: TcpStream, state: &str) -> Option<Returned> {
    let mut request = Vec::new();
    while !request.windows(4).any(|end| end == b"\r\n\r\n") {
        if request.len() > LARGEST_REQUEST || browser.read_buf(&mut request).await.ok()? == 0 {
            return None;
        }
    }
    let line = request.split(|byte| *byte == b'\r').next()?;
    match str::from_utf8(line).ok().and_then(|line| code(line, state)) {
        Some(code) => Some(Returned { code, browser }),
        None => {
            let text = "Hier gibt es nichts zu sehen.";
            let _ = answer(browser, "404 Not Found", text).await;
            None
        }
    }
}

/// Der Einmalcode aus der ersten Zeile einer Anfrage, falls sie zu `state` gehört.
fn code(line: &str, state: &str) -> Option<String> {
    let path = line.strip_prefix("GET ")?.split(' ').next()?;
    let url = Url::parse("http://127.0.0.1").ok()?.join(path).ok()?;
    let value = |wanted: &str| {
        let mut pairs = url.query_pairs();
        pairs.find_map(|(name, value)| (name == wanted).then(|| value.into_owned()))
    };
    (url.path() == "/" && value("state")? == state).then(|| value("code"))?
}

async fn answer(mut browser: TcpStream, status: &str, text: &str) -> io::Result<()> {
    let page = format!(
        "<!doctype html>\n<html lang=\"de\">\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width\">\n\
         <title>Event Planner</title>\n<p>{text}</p>\n"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n",
        page.len()
    );
    browser.write_all(head.as_bytes()).await?;
    browser.write_all(page.as_bytes()).await?;
    browser.shutdown().await
}

pub fn random_text() -> Result<String, AppError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_own_attempt_counts() {
        let read = |line| code(line, "abc");
        let found = Some("123".to_owned());
        assert_eq!(read("GET /?state=abc&code=123 HTTP/1.1"), found);
        assert_eq!(read("GET /?code=123&state=abc HTTP/1.1"), found);
        for other in [
            "",
            "GET / HTTP/1.1",
            "GET /favicon.ico HTTP/1.1",
            "GET /?state=abd&code=123 HTTP/1.1",
            "GET /?code=123 HTTP/1.1",
            "GET /?state=abc HTTP/1.1",
            "GET /x?state=abc&code=123 HTTP/1.1",
            "POST /?state=abc&code=123 HTTP/1.1",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }

    #[tokio::test]
    async fn address_shows_the_checksum_but_not_the_secret() {
        let login = BrowserLogin::start("https://planer.example.com")
            .await
            .unwrap();
        let start = "https://planer.example.com/api/oidc/app-login?port=";
        assert!(login.url().starts_with(start), "{}", login.url());
        assert!(!login.url().contains(login.secret()));
        let checksum = hex(&Sha256::digest(login.secret()));
        assert!(login.url().contains(&checksum));
    }

    #[tokio::test]
    async fn silent_and_foreign_connections_do_not_block_the_browser() {
        let login = BrowserLogin::start("http://127.0.0.1:9").await.unwrap();
        let address = login.listener.local_addr().unwrap();
        let send = async |text: String| {
            let mut connection = TcpStream::connect(address).await.unwrap();
            connection.write_all(text.as_bytes()).await.unwrap();
            connection
        };
        let _silent = send(String::new()).await;
        let mut foreign = send("GET /?state=x&code=falsch HTTP/1.1\r\n\r\n".to_owned()).await;
        let state = &login.state;
        let mut own = send(format!("GET /?state={state}&code=richtig HTTP/1.1\r\n\r\n")).await;

        let returned = login.returned().await.unwrap();
        assert_eq!(returned.code, "richtig");
        returned.show(true).await;
        let mut page = String::new();
        own.read_to_string(&mut page).await.unwrap();
        assert!(page.contains("Du bist angemeldet"), "{page}");
        // Die fremde bekam je nach Reihenfolge eine Absage oder gar nichts.
        let mut page = Vec::new();
        let _ = foreign.read_to_end(&mut page).await;
        assert!(!String::from_utf8_lossy(&page).contains("angemeldet"));
    }
}
