//! Die Prüfsumme eines Teils einer geteilten Datei. Berechnet wird sie auf dem
//! Originalgerät. So fällt auch auf, was unterwegs kaputtging.

use std::fmt::Write;

use axum::{
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, HeaderValue, header::ETAG},
    response::{IntoResponse, Response},
};
use ep_core::Chunk;
use ep_sync::temp_share::{CHECKSUM_BLOCK, Link};
use serde::Deserialize;
use tokio::time::timeout;

use crate::{
    Host,
    download::{START_TIMEOUT, etag},
    page::{self, access_from},
    relay::{NotAvailable, Wanted},
};

/// So lang ist eine Prüfsumme mit `blake3`.
const LENGTH: usize = 32;

#[derive(Deserialize)]
pub struct Range {
    start: u64,
    length: u64,
}

pub async fn checksum<H: Host>(
    State(host): State<H>,
    Path((link, file)): Path<(String, String)>,
    range: Result<Query<Range>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    let Ok(link) = link.parse::<Link>() else {
        return page::not_available(&host, None, NotAvailable::NotFound);
    };
    let range = range.ok().map(|Query(range)| range);
    match calculate(&host, link, &file, range, &headers).await {
        Ok((tag, checksum)) => ([(ETAG, tag)], checksum).into_response(),
        Err(reason) => page::not_available(&host, Some(link), reason),
    }
}

async fn calculate<H: Host>(
    host: &H,
    link: Link,
    file: &str,
    range: Option<Range>,
    headers: &HeaderMap,
) -> Result<(HeaderValue, String), NotAvailable> {
    let relay = host.relay();
    let file: usize = file.parse().map_err(|_| NotAvailable::NotFound)?;
    let range = range.filter(|range| (1..=CHECKSUM_BLOCK).contains(&range.length));
    let range = range.ok_or(NotAvailable::NotFound)?;
    let chunk = Chunk {
        start: range.start,
        length: range.length,
    };
    let password = relay.check_access(link, access_from(headers));
    relay.check_checksum(link, file, chunk, password)?;

    // Rechnen kostet das Gerät ungefähr so viel wie eine Vorschau. Zusammen dürfen es
    // nicht mehr werden.
    let places = relay.previews(link).ok_or(NotAvailable::NotFound)?;
    let place = timeout(START_TIMEOUT, places.acquire_owned()).await;
    let _place = place.map_err(|_| NotAvailable::TooManyDownloads)?;
    let mut pending = relay.request(link, file, chunk, Wanted::Checksum);
    let part = timeout(START_TIMEOUT, pending.part())
        .await
        .map_err(|_| NotAvailable::DeviceSilent)?
        .ok_or(NotAvailable::NotFound)?;
    let (stamp, checksum) = part.map_err(|_| NotAvailable::Unreadable)?;
    if checksum.len() != LENGTH {
        return Err(NotAvailable::Unreadable);
    }
    let text = checksum.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").expect("Schreiben in einen String gelingt immer");
        text
    });
    let tag = HeaderValue::try_from(etag(stamp)).expect("besteht nur aus ASCII-Zeichen");
    Ok((tag, text))
}
