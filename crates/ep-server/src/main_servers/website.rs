//! Die Website spricht mit beiden Hauptservern.
//!
//! Sie bleibt immer auf der Adresse, von der sie stammt, weil der Browser ihre Daten
//! nur dort herausgibt. Fällt dieser Server aus, fragt sie den anderen. Für den
//! Browser ist das eine fremde Website, und die braucht eine ausdrückliche Erlaubnis.

use axum::{
    extract::Request,
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{
            ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS,
            ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
            ACCESS_CONTROL_REQUEST_METHOD, ORIGIN, VARY,
        },
    },
    response::{IntoResponse, Response},
};
use ep_store::{Store, StoreError};
use ep_sync::is_same_address;

/// So viele Sekunden muss der Browser nicht noch einmal fragen.
const REMEMBER: &str = "600";

/// Die Website eines Hauptservers, die gerade mit diesem Server spricht.
pub struct ListedWebsite(HeaderValue);

impl ListedWebsite {
    /// Von welcher Website die Anfrage kommt. Es zählt nur die Schnittstelle, nicht
    /// zum Beispiel der Kalender.
    pub fn origin(request: &Request) -> Option<HeaderValue> {
        let is_api = request.uri().path().starts_with("/api/");
        request.headers().get(ORIGIN).filter(|_| is_api).cloned()
    }

    /// `None`, wenn `origin` nicht in der gespeicherten Serverliste steht.
    ///
    /// Es zählt die ganze Liste und nicht nur der andere Server: Leitet Server 2
    /// weiter, bekommt Server 1 auch Anfragen von seiner eigenen Website so.
    pub async fn find(
        store: &Store,
        origin: Option<HeaderValue>,
    ) -> Result<Option<Self>, StoreError> {
        let Some(origin) = origin else {
            return Ok(None);
        };
        let (Ok(text), Some(list)) = (origin.to_str(), store.server_list().await?) else {
            return Ok(None);
        };
        let mut servers = [Some(list.first()), list.second()].into_iter().flatten();
        let is_listed = servers.any(|server| is_same_address(&server.address, text));
        Ok(is_listed.then(|| Self(origin)))
    }

    /// Lässt die Seite die Antwort lesen.
    pub fn allow(self, headers: &mut HeaderMap) {
        // Ersetzt, was bei einer weitergeleiteten Anfrage schon Server 1 angab. Sonst
        // stünde es doppelt da, und der Browser lehnte ab.
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, self.0);
        let yes = HeaderValue::from_static("true");
        headers.insert(ACCESS_CONTROL_ALLOW_CREDENTIALS, yes);
        headers.insert(VARY, HeaderValue::from_static("origin"));
    }
}

/// Fragt der Browser nur, ob er eine Anfrage schicken darf?
pub fn is_preflight(request: &Request) -> bool {
    let headers = request.headers();
    request.method() == Method::OPTIONS && headers.contains_key(ACCESS_CONTROL_REQUEST_METHOD)
}

/// Die Antwort darauf, ohne [`ListedWebsite::allow`] noch wertlos.
pub fn answer_preflight() -> Response {
    let allowed = [
        (ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, PUT, DELETE"),
        (ACCESS_CONTROL_ALLOW_HEADERS, "content-type"),
        (ACCESS_CONTROL_MAX_AGE, REMEMBER),
    ];
    (StatusCode::NO_CONTENT, allowed).into_response()
}
