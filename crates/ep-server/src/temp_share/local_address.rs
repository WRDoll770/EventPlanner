//! Die Adresse des Servers im lokalen Netz.
//!
//! Der Server läuft meist in Docker und kennt sie nicht selbst. Deshalb trägt ein
//! Admin sie ein.

use std::net::IpAddr;

use axum::{
    Json,
    extract::State,
    http::{StatusCode, Uri},
};
use ep_sync::client::normalize_address;
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::{
    auth::{Admin, Body},
    error::ApiError,
    server::AppState,
};

pub const PATH: &str = "/api/local-address";

#[derive(Serialize)]
pub struct Shown {
    /// Fehlt, solange keine eingetragen ist.
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entered {
    address: String,
}

pub async fn show(State(state): State<AppState>, _: Admin) -> Result<Json<Shown>, ApiError> {
    let address = state.store.local_address().await?;
    Ok(Json(Shown { address }))
}

/// Antwortet mit der Adresse in der Form, in der sie gespeichert ist.
pub async fn save(
    State(state): State<AppState>,
    _: Admin,
    Body(entered): Body<Entered>,
) -> Result<Json<Shown>, ApiError> {
    let address = parse(&entered.address).map_err(ApiError::InvalidLocalAddress)?;
    state.store.set_local_address(Some(&address)).await?;
    state.temp_shares.local_address_changed();
    info!("Die Adresse im lokalen Netz ist eingetragen");
    Ok(Json(Shown {
        address: Some(address),
    }))
}

pub async fn remove(State(state): State<AppState>, _: Admin) -> Result<StatusCode, ApiError> {
    state.store.set_local_address(None).await?;
    state.temp_shares.local_address_changed();
    info!("Die Adresse im lokalen Netz ist entfernt");
    Ok(StatusCode::NO_CONTENT)
}

/// Prüft die Adresse und bringt sie in die Form, die auch der Browser verwendet.
/// Sonst merkt die Website nicht, wenn sie selbst über diese Adresse geöffnet ist.
fn parse(text: &str) -> Result<String, &'static str> {
    const UNUSABLE: &str = "Die Adresse muss mit https:// beginnen und darf nach dem Namen \
                            höchstens einen Port haben, zum Beispiel https://lan.example.com";
    const OWN_COMPUTER: &str = "Unter dieser Adresse erreicht jedes Gerät nur sich selbst. \
                                Nimm die Adresse, unter der andere Geräte den Server erreichen";

    let address = normalize_address(text).map_err(|_| UNUSABLE)?;
    let uri: Uri = address.parse().map_err(|_| UNUSABLE)?;
    let authority = uri.authority().ok_or(UNUSABLE)?;
    let host = authority.host().to_ascii_lowercase();
    let port = &authority.as_str()[host.len()..];
    let port: u16 = match port.strip_prefix(':') {
        None if port.is_empty() => 443,
        Some(port) => port.parse().map_err(|_| UNUSABLE)?,
        None => return Err(UNUSABLE),
    };
    if host.is_empty() || port == 0 {
        return Err(UNUSABLE);
    }
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    let ip = ip.parse::<IpAddr>().map(|ip| ip.to_canonical());
    let name = host.trim_end_matches('.');
    if name == "localhost"
        || name.ends_with(".localhost")
        || ip.is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
    {
        return Err(OWN_COMPUTER);
    }
    if uri.scheme_str() != Some("https") {
        return Err(UNUSABLE);
    }
    Ok(if port == 443 {
        format!("https://{host}")
    } else {
        format!("https://{host}:{port}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_get_the_form_of_the_browser() {
        for (text, expected) in [
            ("https://lan.example.com", "https://lan.example.com"),
            (" https://LAN.example.com/ ", "https://lan.example.com"),
            ("https://lan.example.com:443", "https://lan.example.com"),
            (
                "https://lan.example.com:8443/",
                "https://lan.example.com:8443",
            ),
            ("https://192.168.1.20", "https://192.168.1.20"),
            ("https://[fd00::1]:8443", "https://[fd00::1]:8443"),
        ] {
            assert_eq!(parse(text).as_deref(), Ok(expected), "{text}");
        }
    }

    #[test]
    fn unusable_addresses_are_refused() {
        for text in [
            "",
            "lan.example.com",
            "http://lan.example.com",
            "ftp://lan.example.com",
            "https://",
            "https://:8443",
            "https://lan.example.com:",
            "https://lan.example.com:0",
            "https://lan.example.com:99999",
            "https://lan.example.com/planer",
            "https://lan.example.com?a=b",
            "https://kim:geheim@lan.example.com",
            "https://lan example.com",
            "https://localhost",
            "https://app.localhost:8443",
            "https://localhost.",
            "http://127.0.0.1:8080",
            "https://127.0.0.1",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://0.0.0.0",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
