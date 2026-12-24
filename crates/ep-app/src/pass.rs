//! Was dieses Gerät vom Hauptserver für die Zeit ohne ihn braucht: seinen Ausweis und die
//! Schlüssel für Direktnachrichten.

use ep_core::{Id, WallTime};
use ep_json::ServerRequest;
use ep_store::Store;
use ep_sync::{
    DeviceProof, KeyRequest, PassRequest, PublicKey, SignedKeyList, SignedPass,
    client::{device_key, envelope::opening_key, trusted_servers},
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

/// Damit bekommt dieses Gerät beim Hauptserver, was es für Dateien am temporären Server
/// braucht. `None`, bevor es einem Hauptserver vertraut.
pub async fn device_proof(store: &Store, account: Id) -> Result<Option<DeviceProof>, AppError> {
    let Some(server) = store.main_server().await? else {
        return Ok(None);
    };
    let server = PublicKey::from_bytes(&server.public_key).ok_or(AppError::NoPlanner)?;
    let device = device_key(store).await?;
    Ok(Some(DeviceProof::new(&device, server, account)))
}

/// Trägt den eigenen Schlüssel für Direktnachrichten beim Hauptserver ein und speichert die
/// Schlüssel der anderen, wenn es Neues gibt.
pub async fn refresh_message_keys(
    http: &Http,
    store: &Store,
    account: Id,
    address: &str,
    session: &str,
    now: WallTime,
) -> Result<(), AppError> {
    // Das hängt nicht am Server, soll aber auch regelmäßig passieren.
    store.forget_old_envelopes(now).await?;
    let Some(server) = store.main_server().await? else {
        return Ok(());
    };
    let server = PublicKey::from_bytes(&server.public_key).ok_or(AppError::NoPlanner)?;
    let device = device_key(store).await?;
    let key = opening_key(store).await?.public();
    let servers = trusted_servers(store).await?;
    let known = store
        .message_key_list()
        .await?
        .and_then(|(content, signature)| {
            let known = SignedKeyList { content, signature }.open_from(&servers);
            Some(known.ok()?.known())
        });
    let request = KeyRequest::new(&device, key, server, account, known);
    let request = ServerRequest {
        method: "POST".to_owned(),
        path: "api/message-keys".to_owned(),
        body: Some(serde_json::to_string(&request).expect("nur Texte, das geht immer")),
    };
    // Ältere Server kennen die Adresse noch nicht. Dann warten Direktnachrichten auf sie.
    let signed: Option<SignedKeyList> = http.ask(address, Some(session), request).await?;
    if let Some(signed) = signed {
        signed
            .open_from(&[server])
            .map_err(|_| AppError::NoPlanner)?;
        store
            .save_message_key_list(&signed.content, &signed.signature)
            .await?;
    }
    Ok(())
}
