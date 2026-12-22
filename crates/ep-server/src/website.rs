//! Liefert die Dateien der Website aus.

use std::path::{Path, PathBuf};

use axum::{
    Router,
    extract::Request,
    http::{HeaderName, HeaderValue, header},
    middleware::{Next, from_fn},
    response::Response,
};
use tower_http::services::ServeDir;

/// Ordner mit der fertig gebauten Website.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Website(PathBuf);

impl Website {
    /// `None`, wenn in dem Ordner keine Startseite liegt.
    pub fn open(directory: &Path) -> Option<Self> {
        directory
            .join("index.html")
            .is_file()
            .then(|| Self(directory.to_owned()))
    }

    /// Ergänzt `router`: Was er nicht selbst beantwortet, kommt aus dem Ordner.
    pub fn serve_with(self, router: Router) -> Router {
        let files = Router::new()
            .fallback_service(ServeDir::new(self.0))
            .layer(from_fn(add_headers));
        router.fallback_service(files)
    }
}

const HEADERS: [(HeaderName, HeaderValue); 4] = [
    // Der Browser fragt jedes Mal nach, ob es etwas Neues gibt. So passen nach
    // einem Update alle Dateien zusammen.
    (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
    (
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ),
    // Fremde Websites dürfen die Seite nicht einbetten und so Klicks abfangen.
    (
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'self'",
        ),
    ),
    (
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    ),
];

async fn add_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().extend(HEADERS);
    response
}

#[cfg(test)]
mod tests {
    use std::fs;

    use axum::{
        body::{Body, to_bytes},
        http::StatusCode,
        routing::get,
    };
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;

    async fn answer(router: &Router, path: &str) -> (Response, String) {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        (Response::from_parts(parts, Body::empty()), text)
    }

    #[tokio::test]
    async fn files_are_served_next_to_the_interface() {
        let directory = TempDir::new().unwrap();
        fs::write(directory.path().join("geheim.txt"), "geheim").unwrap();
        let dist = directory.path().join("dist");
        fs::create_dir(&dist).unwrap();
        assert_eq!(Website::open(&dist), None);
        fs::write(dist.join("index.html"), "Startseite").unwrap();
        fs::write(dist.join("app.wasm"), "Programm").unwrap();

        let interface = Router::new().route("/api/session", get(async || "Sitzung"));
        let router = Website::open(&dist).unwrap().serve_with(interface);

        let (page, text) = answer(&router, "/").await;
        assert_eq!(text, "Startseite");
        assert_eq!(page.headers()["cache-control"], "no-cache");
        assert!(page.headers().contains_key("content-security-policy"));
        let (program, _) = answer(&router, "/app.wasm").await;
        // Nur mit diesem Typ übersetzt der Browser schon während des Ladens.
        assert_eq!(program.headers()["content-type"], "application/wasm");
        assert_eq!(answer(&router, "/api/session").await.1, "Sitzung");

        for path in [
            "/api/gibt-es-nicht",
            "/../geheim.txt",
            "/%2e%2e/geheim.txt",
            "/..%2fgeheim.txt",
        ] {
            let (response, text) = answer(&router, path).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(text, "", "{path}");
        }
    }
}
