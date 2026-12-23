//! Der Ausweis dieses Geräts für die Zeit ohne Hauptserver.

use ep_core::Id;
use ep_json::ServerRequest;
use ep_store::Store;
use ep_sync::{
    PassRequest, PublicKey, SignedPass,
    client::{device_key, trusted_servers},
};

use crate::{AppError, server::Http};

/// Holt den Ausweis beim Hauptserver und speichert ihn, wenn er Neues enthält.
///
/// Vor dem ersten Abgleich passiert nichts, weil das Gerät dann noch nicht weiß,
/// welchem Schlüssel es vertraut.
pub async fn refresh(
    http: &Http,
    store: &Store,
    account: Id,
    address: &str,
    session: &str,
) -> Result<(), AppError> {
    let Some(server) = store.main_server().await? else {
        return Ok(());
    };
    let server = PublicKey::from_bytes(&server.public_key).ok_or(AppError::NoPlanner)?;
    let device = device_key(store).await?;
    let request = PassRequest::new(&device, server, account);
    let request = ServerRequest {
        method: "POST".to_owned(),
        path: "api/device-pass".to_owned(),
        body: Some(serde_json::to_string(&request).expect("nur Texte, das geht immer")),
    };
    // Ältere Server kennen die Adresse noch nicht. Dann gibt es keinen Ausweis.
    let signed: SignedPass = http.ask(address, Some(session), request).await?;
    let new = signed.open(server).map_err(|_| AppError::NoPlanner)?;
    if new.account != account || new.device != device.public().into() {
        return Err(AppError::NoPlanner);
    }
    let known = store.device_pass().await?;
    let servers = trusted_servers(store).await?;
    let known = known.and_then(|(content, signature)| {
        // Unlesbar oder von einem fremden Server ist er so gut wie keiner.
        SignedPass { content, signature }.open_from(&servers).ok()
    });
    if known.is_none_or(|known| known.is_outdated_by(&new)) {
        store
            .save_device_pass(&signed.content, &signed.signature)
            .await?;
    }
    Ok(())
}
