//! Liefert die Dateien der Website aus.

use std::path::{Path, PathBuf};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderName, HeaderValue, header},
    middleware::{Next, from_fn},
    response::{IntoResponse, Response},
};
use ep_web_policy::{Servers, content_security_policy};
use tower_http::services::ServeDir;

use crate::error::ApiError;

/// Mehr als genug für die Startseite. Sie lädt alles andere nach.
const MAX_PAGE: usize = 1024 * 1024;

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

const HEADERS: [(HeaderName, HeaderValue); 3] = [
    // Der Browser fragt jedes Mal nach, ob es etwas Neues gibt. So passen nach
    // einem Update alle Dateien zusammen.
    (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
    (
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ),
    (
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    ),
];

async fn add_headers(mut request: Request, next: Next) -> Response {
    let is_start = ["/", "/index.html"].contains(&request.uri().path());
    if is_start {
        // Die Vorgabe gehört zu genau diesem Inhalt. „Unverändert“ oder nur ein Teil
        // davon passen deshalb nicht.
        for name in [
            header::IF_MODIFIED_SINCE,
            header::IF_NONE_MATCH,
            header::RANGE,
        ] {
            request.headers_mut().remove(name);
        }
    }
    let servers = servers_for(request.headers());
    let mut response = next.run(request).await;
    let mut policy = content_security_policy("", servers);
    if is_start {
        let (parts, body) = response.into_parts();
        let page = match to_bytes(body, MAX_PAGE).await {
            Ok(page) => page,
            Err(error) => return ApiError::internal(&error).into_response(),
        };
        policy = content_security_policy(&String::from_utf8_lossy(&page), servers);
        response = Response::from_parts(parts, Body::from(page));
    }
    let headers = response.headers_mut();
    headers.extend(HEADERS);
    let policy = policy.parse().expect("die Vorgabe besteht aus ASCII");
    headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    response
}

fn servers_for(headers: &HeaderMap) -> Servers {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let name = host.map(|host| host.split(':').next().unwrap_or_default());
    match name {
        Some("127.0.0.1" | "localhost") => Servers::MainOnThisComputer,
        _ => Servers::Main,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use axum::{http::StatusCode, routing::get};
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
        let start = "Startseite<script>start()</script>";
        fs::write(dist.join("index.html"), start).unwrap();
        fs::write(dist.join("app.wasm"), "Programm").unwrap();

        let interface = Router::new().route("/api/session", get(async || "Sitzung"));
        let router = Website::open(&dist).unwrap().serve_with(interface);

        let (page, text) = answer(&router, "/").await;
        assert_eq!(text, start);
        assert_eq!(page.headers()["cache-control"], "no-cache");
        let policy = page.headers()["content-security-policy"].to_str().unwrap();
        assert_eq!(policy, content_security_policy(start, Servers::Main));
        assert!(policy.contains("'sha256-"));
        let (program, _) = answer(&router, "/app.wasm").await;
        // Nur mit diesem Typ übersetzt der Browser schon während des Ladens.
        assert_eq!(program.headers()["content-type"], "application/wasm");
        // Auch für Hilfsprogramme im Hintergrund, die sonst mehr dürften als die Seite.
        let policy = &program.headers()["content-security-policy"];
        assert_eq!(policy, &content_security_policy("", Servers::Main));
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

    #[tokio::test]
    async fn the_start_page_always_comes_whole() {
        let directory = TempDir::new().unwrap();
        fs::write(directory.path().join("index.html"), "<script>a()</script>").unwrap();
        fs::write(directory.path().join("style.css"), "b {}").unwrap();
        let website = Website::open(directory.path()).unwrap();
        let router = website.serve_with(Router::new());
        let ask = async |path: &str, name: HeaderName, value: &str| {
            let request = Request::get(path).header(name, value);
            let request = request.body(Body::empty()).unwrap();
            router.clone().oneshot(request).await.unwrap()
        };
        let later = "Fri, 01 Jan 2100 00:00:00 GMT";
        for path in ["/", "/index.html"] {
            for (name, value) in [
                (header::IF_MODIFIED_SINCE, later),
                (header::RANGE, "bytes=0-3"),
            ] {
                let page = ask(path, name, value).await;
                assert_eq!(page.status(), StatusCode::OK, "{path}");
                let policy = page.headers()["content-security-policy"].to_str().unwrap();
                assert!(policy.contains("'sha256-"), "{policy}");
            }
        }
        // Alles andere muss der Browser nicht jedes Mal neu laden.
        let style = ask("/style.css", header::IF_MODIFIED_SINCE, later).await;
        assert_eq!(style.status(), StatusCode::NOT_MODIFIED);
    }

    #[test]
    fn only_this_computer_goes_without_encryption() {
        let servers = |host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            servers_for(&headers)
        };
        for host in ["127.0.0.1", "127.0.0.1:8080", "localhost:8080"] {
            assert_eq!(servers(host), Servers::MainOnThisComputer, "{host}");
        }
        for host in [
            "plan.example.com",
            "127.0.0.1.example.com",
            "192.168.1.20:8080",
            "",
        ] {
            assert_eq!(servers(host), Servers::Main, "{host}");
        }
        assert_eq!(servers_for(&HeaderMap::new()), Servers::Main);
    }
}
