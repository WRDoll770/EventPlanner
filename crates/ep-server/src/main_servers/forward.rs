//! Server 2 leitet Anfragen an Server 1 weiter.
//!
//! Er reicht alles unverändert durch, auch WebSockets. Das Gerät spricht dadurch
//! mit Server 1 selbst und prüft dessen Unterschriften wie immer.

use std::time::Duration;

use axum::{
    body::{Body, HttpBody},
    extract::Request,
    http::{
        HeaderMap, HeaderName, HeaderValue, StatusCode,
        header::{
            CONNECTION, HOST, PROXY_AUTHENTICATE, PROXY_AUTHORIZATION, TE, TRAILER,
            TRANSFER_ENCODING, UPGRADE,
        },
    },
    response::Response,
};
use hyper_util::rt::TokioIo;
use reqwest::redirect::Policy;
use tokio::{io::copy_bidirectional, sync::watch};
use tracing::debug;

use crate::error::ApiError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// So lange darf Server 1 für die Statusabfrage brauchen.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Unter dieser Adresse kam die Anfrage bei Server 2 an. Zugleich das Zeichen, dass
/// sie schon einmal weitergeleitet wurde.
///
/// Jeder kann die Angabe fälschen. Sie darf deshalb nichts erlauben.
pub const FORWARDED_HOST: HeaderName = HeaderName::from_static("x-event-planner-host");

/// Gilt nur für eine Teilstrecke und gehört nicht zur Anfrage selbst.
const PER_CONNECTION: [HeaderName; 7] = [
    CONNECTION,
    HeaderName::from_static("keep-alive"),
    PROXY_AUTHENTICATE,
    PROXY_AUTHORIZATION,
    TE,
    TRAILER,
    TRANSFER_ENCODING,
];

pub struct Forwarder(reqwest::Client);

impl Forwarder {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            // Weiterleitungen sind Antworten für den Browser.
            .redirect(Policy::none())
            // Nur damit lässt sich eine Verbindung auf WebSocket umstellen.
            .http1_only()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .expect("das Betriebssystem hat keine nutzbaren Zertifikate");
        Self(http)
    }

    pub const fn http(&self) -> &reqwest::Client {
        &self.0
    }

    /// Antwortet der Server unter dieser Adresse und ist er bereit?
    pub async fn reaches(&self, address: &str) -> bool {
        let request = self.0.get(format!("{address}/health"));
        let answer = request.timeout(PROBE_TIMEOUT).send().await;
        answer.is_ok_and(|answer| answer.status() == StatusCode::OK)
    }

    /// Holt die Antwort von `address`. Ein WebSocket endet, sobald sich `stop`
    /// ändert.
    pub async fn forward(
        &self,
        address: &str,
        mut request: Request,
        mut stop: watch::Receiver<()>,
    ) -> Result<Response, ApiError> {
        let path = request.uri().path_and_query();
        let url = format!("{address}{}", path.map_or("/", |path| path.as_str()));
        let wants_upgrade = request.headers().contains_key(UPGRADE);
        let upgrade = wants_upgrade.then(|| hyper::upgrade::on(&mut request));
        let (parts, body) = request.into_parts();
        let mut forwarded = self
            .0
            .request(parts.method, url)
            .headers(for_first_server(parts.headers));
        if !body.is_end_stream() {
            forwarded = forwarded.body(reqwest::Body::wrap_stream(body.into_data_stream()));
        }
        let mut answer = forwarded.send().await.map_err(|error| {
            // In der Adresse kann ein geheimer Link stehen.
            let error = error.without_url();
            debug!(
                error = &error as &dyn std::error::Error,
                "Server 1 antwortet nicht auf eine weitergeleitete Anfrage"
            );
            ApiError::FirstServerGone
        })?;

        let status = answer.status();
        let mut headers = std::mem::take(answer.headers_mut());
        let body = match upgrade {
            Some(upgrade) if status == StatusCode::SWITCHING_PROTOCOLS => {
                let mut first = answer
                    .upgrade()
                    .await
                    .map_err(|_| ApiError::FirstServerGone)?;
                tokio::spawn(async move {
                    // Scheitert, wenn das Gerät inzwischen weg ist.
                    let Ok(device) = upgrade.await else { return };
                    let mut device = TokioIo::new(device);
                    tokio::select! {
                        _ = copy_bidirectional(&mut device, &mut first) => {}
                        _ = stop.changed() => {}
                    }
                });
                Body::empty()
            }
            _ => {
                remove_per_connection(&mut headers);
                headers.remove(UPGRADE);
                Body::from_stream(answer.bytes_stream())
            }
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        Ok(response)
    }
}

fn for_first_server(mut headers: HeaderMap) -> HeaderMap {
    let upgrade = headers.remove(UPGRADE);
    remove_per_connection(&mut headers);
    if let Some(upgrade) = upgrade {
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(UPGRADE, upgrade);
    }
    // `Host` muss Server 1 nennen, sonst findet ein Proxy davor ihn nicht.
    let host = headers.remove(HOST);
    let host = host.unwrap_or(HeaderValue::from_static(""));
    headers.insert(FORWARDED_HOST, host);
    headers
}

fn remove_per_connection(headers: &mut HeaderMap) {
    // `Connection` kann weitere nennen.
    let named: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse().ok())
        .collect();
    for name in named.iter().chain(&PER_CONNECTION) {
        if name != UPGRADE {
            headers.remove(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_headers_of_the_request_itself_are_passed_on() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("host", "s2.example.com"),
            ("cookie", "a=b"),
            ("connection", "Upgrade, X-Extra"),
            ("x-extra", "1"),
            ("upgrade", "websocket"),
            ("transfer-encoding", "chunked"),
            // Von außen gefälscht.
            ("x-event-planner-host", "evil.example.com"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        let mut expected = HeaderMap::new();
        for (name, value) in [
            ("cookie", "a=b"),
            ("connection", "upgrade"),
            ("upgrade", "websocket"),
            ("x-event-planner-host", "s2.example.com"),
        ] {
            expected.insert(name, HeaderValue::from_static(value));
        }
        assert_eq!(for_first_server(headers), expected);
    }
}
