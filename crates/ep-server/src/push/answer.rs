use reqwest::{Response, StatusCode, Url};

/// Mehr liest der Server von einer Ablehnung nicht.
const MAX_BYTES: usize = 4096;
const MAX_CHARS: usize = 200;
/// Kürzere Teile der Adresse, zum Beispiel `send`, verraten kein Gerät.
const MIN_SECRET: usize = 8;

/// Was der Push-Dienst antwortet, wenn der Server ein Gerät wecken will.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Accepted,
    Refused {
        status: StatusCode,
        /// Der Grund in den Worten des Dienstes, zum Beispiel `BadJwtToken`.
        reason: Option<String>,
    },
    Unreachable,
}

impl Answer {
    /// `url` ist die Adresse des Geräts. Sie ist geheim und darf nicht im Grund stehen.
    pub async fn read(mut response: Response, url: &Url) -> Self {
        let status = response.status();
        if status.is_success() {
            return Self::Accepted;
        }
        let mut body = Vec::new();
        while body.len() < MAX_BYTES
            && let Ok(Some(part)) = response.chunk().await
        {
            body.extend_from_slice(&part);
        }
        body.truncate(MAX_BYTES);
        Self::Refused {
            status,
            reason: reason(&body, url),
        }
    }

    /// Die Person hat es im Browser abgeschaltet oder ihn gelöscht.
    pub fn is_gone(&self) -> bool {
        matches!(
            self,
            Self::Refused {
                status: StatusCode::NOT_FOUND | StatusCode::GONE,
                ..
            }
        )
    }
}

/// Apple nennt den Grund als JSON in `reason`, Mozilla in `message`, Google als Text.
fn reason(body: &[u8], url: &Url) -> Option<String> {
    let text = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(json) => ["reason", "message"]
            .iter()
            .find_map(|name| json[name].as_str())?
            .to_owned(),
        Err(_) => String::from_utf8_lossy(body).into_owned(),
    };
    let text = text.replace(char::is_control, " ");
    let text = text.trim();
    let is_page = text.starts_with('<');
    let is_cut_json = text.starts_with('{');
    let segments = url.path_segments().into_iter().flatten();
    let names_device = segments
        .chain(url.query())
        .any(|part| part.len() >= MIN_SECRET && text.contains(part));
    let is_usable = !text.is_empty() && !is_page && !is_cut_json && !names_device;
    is_usable.then(|| text.chars().take(MAX_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason_of(body: &str) -> Option<String> {
        let url = "https://web.push.apple.com/geheime-adresse?token=auch-geheim";
        reason(body.as_bytes(), &Url::parse(url).unwrap())
    }

    #[test]
    fn every_service_names_its_reason_differently() {
        for (body, expected) in [
            (r#"{"reason":"BadJwtToken"}"#, "BadJwtToken"),
            (r#"{"code":401,"message":"Not valid"}"#, "Not valid"),
            ("wrong key\n", "wrong key"),
            ("wrong\nkey", "wrong key"),
        ] {
            assert_eq!(reason_of(body).as_deref(), Some(expected), "{body}");
        }
        for body in [
            "",
            " \n",
            "<html>",
            "{}",
            "[]",
            "7",
            r#"{"reason":7}"#,
            r#"{"reas"#,
        ] {
            assert_eq!(reason_of(body), None, "{body}");
        }
    }

    #[test]
    fn a_long_reason_is_cut() {
        assert_eq!(reason_of(&"ü".repeat(1000)), Some("ü".repeat(MAX_CHARS)));
    }

    #[test]
    fn the_address_of_the_device_stays_secret() {
        for body in [
            "unknown: geheime-adresse",
            r#"{"reason":"https://web.push.apple.com/geheime-adresse"}"#,
            "token=auch-geheim",
        ] {
            assert_eq!(reason_of(body), None, "{body}");
        }
    }
}
