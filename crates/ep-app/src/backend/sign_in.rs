//! Anmelden, mit Passwort oder über den Browser.

use std::{io, sync::PoisonError, time::Duration};

use ep_json::ServerRequest;
use tokio::sync::oneshot;

use super::Backend;
use crate::{
    AppError,
    browser_login::BrowserLogin,
    offline_files::delete_copies_except,
    saved::{Login, Saved},
};

/// So lange wartet die App auf die Anmeldung im Browser. Länger gilt der Versuch
/// auch beim Server nicht.
const BROWSER_LOGIN_LIMIT: Duration = Duration::from_secs(10 * 60);

impl Backend {
    /// Meldet über Keycloak oder Ähnliches an. `open` öffnet die Adresse im normalen
    /// Browser des Systems.
    ///
    /// Wartet auf die Person und liefert `false`, wenn der Versuch abgebrochen oder
    /// durch einen neueren ersetzt wurde.
    pub async fn sign_in_with_browser(
        &self,
        open: impl FnOnce(&str) -> io::Result<()> + Send,
    ) -> Result<bool, AppError> {
        let addresses = self.signed_out_servers().await;
        let addresses = addresses.ok_or(AppError::InvalidRequest)?;
        let (keep_waiting, mut cancelled) = oneshot::channel();
        self.replace_browser_login(Some(keep_waiting));
        let starting = async {
            // Den Einmalcode kennt nur der Server, der ihn ausgestellt hat.
            let address = self.0.http.first_answering(&addresses).await;
            let login = BrowserLogin::start(&address).await?;
            Ok::<_, AppError>((address, login))
        };
        // Bis ein Server antwortet, kann es dauern. Nach einem Abbruch soll sich kein
        // Browser mehr öffnen.
        let (address, login) = tokio::select! {
            biased;
            _ = &mut cancelled => return Ok(false),
            started = starting => started?,
        };
        open(login.url()).map_err(AppError::Browser)?;
        let returned = tokio::select! {
            returned = login.returned() => returned?,
            _ = &mut cancelled => return Ok(false),
            () = tokio::time::sleep(BROWSER_LOGIN_LIMIT) => return Err(AppError::BrowserTimeout),
        };
        let result = self
            .redeem(&addresses, address, &returned.code, login.secret())
            .await;
        returned.show(matches!(result, Ok(true))).await;
        result
    }

    /// Hört auf, auf den Browser zu warten. Wer sich dort noch anmeldet, bleibt in
    /// der App abgemeldet.
    pub fn cancel_browser_login(&self) {
        self.replace_browser_login(None);
    }

    fn replace_browser_login(&self, new: Option<oneshot::Sender<()>>) {
        let waiting = &self.0.browser_login;
        *waiting.lock().unwrap_or_else(PoisonError::into_inner) = new;
    }

    /// Die Adressen des gewählten Servers, solange dort niemand angemeldet ist.
    async fn signed_out_servers(&self) -> Option<Vec<String>> {
        let current = self.0.current.read().await;
        match &current.saved {
            Saved::Server { login: None, .. } => Some(current.saved.addresses()),
            _ => None,
        }
    }

    /// Tauscht den Einmalcode gegen eine Sitzung und wechselt zu ihrem Konto.
    async fn redeem(
        &self,
        expected: &[String],
        address: String,
        code: &str,
        secret: &str,
    ) -> Result<bool, AppError> {
        // Während die Person im Browser war, kann sich hier etwas geändert haben.
        if self.signed_out_servers().await.as_deref() != Some(expected) {
            return Ok(false);
        }
        let body = serde_json::json!({ "code": code, "secret": secret });
        let request = ServerRequest {
            method: "POST".to_owned(),
            path: "api/oidc/app-session".to_owned(),
            body: Some(body.to_string()),
        };
        let reply = self.0.http.send(&address, None, request).await?;
        let session = reply.session.ok_or(AppError::BrowserLoginFailed)?;
        self.sign_in(address, session, None).await?;
        Ok(true)
    }

    /// Wechselt zum Konto von `session`, sobald es kein temporäres Passwort mehr
    /// hat. `address` ist die Adresse, bei der sich die Person angemeldet hat. Mit
    /// `unfinished` nur, wenn diese Anmeldung noch offen ist.
    pub(super) async fn sign_in(
        &self,
        address: String,
        session: String,
        unfinished: Option<&str>,
    ) -> Result<(), AppError> {
        let account = self.0.http.account(&address, &session).await?;
        let mut current = self.0.current.write().await;
        if unfinished.is_some() && current.unfinished.as_deref() != unfinished {
            return Ok(());
        }
        current.stop_offline_files().await;
        let Some(account) = account else {
            if unfinished.is_none() {
                let saved = current.signed_out();
                self.0.replace(&mut current, saved, None)?;
                current.unfinished = Some(session);
                delete_copies_except(&self.0.folder, None).await;
            }
            return Ok(());
        };
        let login = Login { session, account };
        // Der alte Abgleich endet, bevor der neue dieselbe Datei öffnet. Klappt danach
        // etwas nicht, ist die App richtig abgemeldet und nicht nur halb.
        let saved = current.signed_out();
        self.0.replace(&mut current, saved, None)?;
        delete_copies_except(&self.0.folder, login.account.id()).await;
        // Damit geht dann auch ein neuer Versuch.
        current.unfinished = unfinished.map(str::to_owned);
        let mut addresses = current.saved.addresses();
        addresses.retain(|known| *known != address);
        addresses.insert(0, address);
        let online = self.0.go_online(addresses, &login, None).await?;
        let mut saved = current.signed_out();
        if let Saved::Server { login: new, .. } = &mut saved {
            *new = Some(Box::new(login));
        }
        self.0.replace(&mut current, saved, Some(online))
    }
}
