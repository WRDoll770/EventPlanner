//! Verteilt die Schlüssel, mit denen Geräte Direktnachrichten für die Zeit ohne
//! Hauptserver verschließen. Den Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use axum::{Json, extract::State, http::Method};
use ep_core::{Permission, Person, WallTime};
use ep_store::MessageKey;
use ep_sync::{KeyList, KeyRequest, ListedDevice, PublicKey, SealingKey, SignedKeyList};

use crate::{
    auth::{Body, SignedIn, now, person_of_session},
    error::ApiError,
    server::{AppState, Endpoint},
    sync::server_key,
};

pub fn endpoint() -> Endpoint {
    Endpoint::new(Method::POST, "/api/message-keys", exchange).also_while_standing_in()
}

/// Trägt den Schlüssel des Geräts ein und liefert die Liste aller Geräte, wenn es sie
/// noch nicht hat.
async fn exchange(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<KeyRequest>,
) -> Result<Json<Option<SignedKeyList>>, ApiError> {
    let server = server_key(&state).await?;
    let account = signed_in.person.account().id();
    let (device, sealing) = request
        .verify(server.public(), account)
        .map_err(|_| ApiError::WrongDeviceKey)?;
    let now = now();
    // Was Server 2 beim Einspringen einträgt, ginge mit seiner Kopie verloren.
    if state.provisional_after.is_none() {
        let store = &state.store;
        let is_own = store
            .remember_app(device.id(), device.into(), account, now)
            .await?;
        let key = MessageKey {
            device: device.id(),
            public_key: device.into(),
            account,
            session: *signed_in.session(),
            sealing_key: sealing.0,
        };
        if !is_own || !store.remember_message_key(&key).await? {
            return Err(ApiError::WrongDeviceKey);
        }
    }
    // Sonst erführe jemand, der damit nichts anfangen kann, wer wie viele Geräte hat.
    if !has(signed_in.person, Permission::ReadDirect)
        && !has(signed_in.person, Permission::WriteDirect)
    {
        return Ok(Json(None));
    }
    let list = KeyList::issue(listed_devices(&state, now).await?, now);
    let is_new = request.known.is_none_or(|known| list.replaces(&known));
    Ok(Json(is_new.then(|| SignedKeyList::sign(&list, server))))
}

/// Alle Geräte, deren Person gerade Direktnachrichten lesen oder schreiben darf.
async fn listed_devices(state: &AppState, now: WallTime) -> Result<Vec<ListedDevice>, ApiError> {
    let mut devices = Vec::new();
    for key in state.store.message_keys(now).await? {
        let person = match person_of_session(state, &key.session).await {
            Ok(person) => person,
            Err(ApiError::NotSignedIn | ApiError::NewPasswordNeeded) => continue,
            Err(error) => return Err(error),
        };
        let reads = has(person, Permission::ReadDirect);
        if (reads || has(person, Permission::WriteDirect))
            && let Some(public) = PublicKey::from_bytes(&key.public_key.0)
        {
            devices.push(ListedDevice {
                key: public,
                account: key.account,
                sealing: reads.then_some(SealingKey(key.sealing_key)),
            });
        }
    }
    Ok(devices)
}

fn has(person: Person, permission: Permission) -> bool {
    person.is_admin() || person.account().permissions().contains(permission)
}
