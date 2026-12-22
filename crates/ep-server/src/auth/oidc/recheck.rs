//! Fragt für offene Sitzungen und App-Passwörter beim Anbieter nach, ob Konto und
//! Rollen noch gelten (Entscheidung #109).

use std::{error::Error, sync::Arc, time::Duration};

use ep_core::{Id, WallTime};
use ep_store::{OidcCheck, OidcLogin, RefreshToken, StoreError};
use openidconnect::{
    Nonce, OAuth2TokenResponse, RequestTokenError, TokenResponse, core::CoreErrorResponseType,
};
use tokio::time::{MissedTickBehavior, interval};
use tracing::{error, info, warn};

use super::{Oidc, OidcClient, OidcSettings};
use crate::{auth::now, main_servers::is_second};

/// Nach dieser Zeit braucht ein Konto eine neue Bestätigung des Anbieters.
const CHECK_AFTER: Duration = Duration::from_secs(60 * 60);
/// So oft sucht der Server nach fälligen Konten. Nach einem Ausfall des Anbieters
/// geht es deshalb schnell weiter.
const ROUND_EVERY: Duration = Duration::from_secs(5 * 60);

/// Was der Anbieter über eine Sitzung sagt.
enum Verdict {
    /// Konto und Anmeldung gelten noch.
    Confirmed {
        login: OidcLogin,
        new_token: Option<RefreshToken>,
    },
    /// Das Konto gilt noch, hat aber keine Rolle für den Zugang mehr.
    RoleMissing,
    /// Der Anbieter hat ausdrücklich abgelehnt, zum Beispiel weil das Konto
    /// gesperrt ist.
    Rejected,
    /// Keine brauchbare Antwort. Daraus folgt nichts, alles bleibt, wie es ist.
    Unknown,
}

/// Fragt etwa stündlich nach, bis die Aufgabe abgebrochen wird.
pub async fn watch_oidc_logins(settings: Arc<OidcSettings>) {
    let mut rounds = interval(ROUND_EVERY);
    rounds.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        rounds.tick().await;
        if let Err(error) = settings.check_due_accounts(now()).await {
            error!(
                error = &error as &dyn Error,
                "Die Nachfrage beim Anmeldedienst ist fehlgeschlagen"
            );
        }
    }
}

impl OidcSettings {
    /// Eine Runde nach den gerade geltenden Einstellungen. Fragt nacheinander, damit der Anbieter nie viele Anfragen
    /// gleichzeitig bekommt.
    pub(super) async fn check_due_accounts(&self, now: WallTime) -> Result<(), StoreError> {
        let Some(oidc) = self.active().await else {
            return Ok(());
        };
        // Server 2 bekommt das Ergebnis mit der Kopie. Fragte er selbst nach,
        // würde die nächste Übertragung es überschreiben.
        if is_second(&self.store).await? {
            return Ok(());
        }
        let checked_before = now
            .as_unix_millis()
            .saturating_sub(CHECK_AFTER.as_millis() as u64);
        let due = self
            .store
            .due_oidc_accounts(
                oidc.config.issuer.as_str(),
                WallTime::from_unix_millis(checked_before),
                now,
            )
            .await?;
        if due.is_empty() {
            return Ok(());
        }
        // Den Grund hat `metadata` schon ins Protokoll geschrieben.
        let Ok(metadata) = oidc.metadata().await else {
            return Ok(());
        };
        let client = oidc.client(metadata);
        for account in due {
            self.check_account(&oidc, &client, account, now).await?;
        }
        Ok(())
    }

    /// Eine Bestätigung genügt für alle Sitzungen des Kontos. Lehnt der Anbieter
    /// ab, endet nur diese Sitzung und die nächste ist dran: Er kann auch eine
    /// einzelne Anmeldung beendet haben. Bei einem gesperrten Konto lehnt er alle ab.
    async fn check_account(
        &self,
        oidc: &Arc<Oidc>,
        client: &OidcClient,
        account: Id,
        now: WallTime,
    ) -> Result<(), StoreError> {
        while let Some(check) = self.store.oidc_check(account).await? {
            let verdict = oidc.ask(client, &check).await;
            // Nach einer Änderung der Einstellungen zählt die Antwort nicht mehr.
            let still_active = self.hold(oidc).await;
            if still_active.is_none() {
                return Ok(());
            }
            match verdict {
                Verdict::Confirmed { login, new_token } => {
                    return self
                        .store
                        .confirm_oidc_login(&check, &login, new_token.as_ref(), now)
                        .await;
                }
                Verdict::RoleMissing => return self.store.end_oidc_access(account).await,
                Verdict::Rejected => self.store.reject_oidc_session(&check).await?,
                Verdict::Unknown => return Ok(()),
            }
        }
        Ok(())
    }
}

impl Oidc {
    async fn ask(&self, client: &OidcClient, check: &OidcCheck) -> Verdict {
        let account = check.account;
        let refresh_token = openidconnect::RefreshToken::new(check.refresh_token.0.clone());
        let request = match client.exchange_refresh_token(&refresh_token) {
            Ok(request) => request,
            Err(error) => return unknown(account, &error),
        };
        let response = match request.request_async(&self.http).await {
            Ok(response) => response,
            Err(RequestTokenError::ServerResponse(answer))
                if *answer.error() == CoreErrorResponseType::InvalidGrant =>
            {
                info!(%account, reason = %answer, "Der Anmeldedienst hat eine Sitzung beendet");
                return Verdict::Rejected;
            }
            // Auch andere Ablehnungen sagen nichts über das Konto. Zum Beispiel
            // kann das Geheimnis des Clients falsch eingestellt sein.
            Err(error) => return unknown(account, &error),
        };
        let Some(id_token) = response.id_token() else {
            warn!(%account, "Die Antwort des Anmeldedienstes enthält kein ID-Token");
            return Verdict::Unknown;
        };
        // Die Antwort kommt direkt vom Anbieter und gehört zu keinem
        // Anmeldeversuch. Deshalb gibt es hier keine `nonce` zu vergleichen.
        let any_nonce = |_: Option<&Nonce>| Ok(());
        let claims = match id_token.claims(&client.id_token_verifier(), any_nonce) {
            Ok(claims) => claims,
            Err(error) => return unknown(account, &error),
        };
        // Die Kennung ist aus Anbieter und Person berechnet.
        let Some(login) = self.login(claims).filter(|login| login.id == account) else {
            warn!(%account, "Das neue Token gehört nicht zu diesem Konto");
            return Verdict::Unknown;
        };
        if !self.allows(&login) {
            info!(%account, "Die Rolle für den Zugang fehlt, alle Sitzungen des Kontos enden");
            return Verdict::RoleMissing;
        }
        let new_token = response
            .refresh_token()
            .map(|token| RefreshToken(token.secret().clone()));
        Verdict::Confirmed { login, new_token }
    }
}

fn unknown(account: Id, cause: &(dyn Error + 'static)) -> Verdict {
    warn!(%account, error = cause, "Der Anmeldedienst bestätigt eine Anmeldung nicht");
    Verdict::Unknown
}
