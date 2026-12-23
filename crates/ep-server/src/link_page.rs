//! Seiten hinter einem Link, siehe [`ep_share_relay::link_page`].

use axum::{
    http::{HeaderValue, header::RETRY_AFTER},
    response::Response,
};
pub use ep_share_relay::link_page::*;

use crate::error::ApiError;

/// Zeigt einen Fehler als Seite statt als JSON.
pub fn failure(title: &str, error: &ApiError) -> Response {
    let text = escape(&error.message());
    let content = format!("<h1>{title}</h1>\n<p>{text}.</p>\n");
    let mut response = page(error.status(), &content);
    if let ApiError::MustWait(wait) = error {
        let seconds = HeaderValue::from(wait.as_whole_seconds());
        response.headers_mut().insert(RETRY_AFTER, seconds);
    }
    response
}
