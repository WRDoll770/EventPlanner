use std::fmt::Write;

use axum::http::{HeaderMap, HeaderValue, header::COOKIE};
use ep_core::Id;
use ep_store::TokenHash;
use sha2::{Digest, Sha256};

/// `__Host-` verlangt vom Browser: nur verschlüsselt, nur dieser Server, alle Pfade.
const COOKIE_NAME: &str = "__Host-ep_session";
const ATTEMPT_COOKIE_NAME: &str = "__Host-ep_login";
/// Ohne leicht verwechselbare Zeichen: kein I, O, 0 und 1. Genau 32, damit jedes
/// Zeichen gleich wahrscheinlich ist.
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_GROUP: usize = 5;

/// Einmalcode für die Ersteinrichtung oder zum Verbinden als zweiter Hauptserver.
///
/// 20 Zeichen aus 32 sind 100 Bit. Durchprobieren ist damit aussichtslos, auch
/// ohne Wartezeit.
pub struct SetupCode([u8; 20]);

impl SetupCode {
    pub fn generate() -> Self {
        Self(random_characters())
    }

    /// Form zum Abtippen, zum Beispiel `ABCDE-FGHJK-LMNPQ-RSTUV`.
    pub fn to_readable(&self) -> String {
        in_groups(&self.0)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Striche, Leerzeichen und Kleinschreibung sind egal.
    pub fn matches(&self, input: &str) -> bool {
        // Vergleicht Prüfsummen. So verrät die Dauer nicht, wie viele Zeichen
        // schon stimmen.
        hash_typed(input) == TokenHash::from(Sha256::digest(self.0))
    }
}

/// Zufällige Zeichen, die sich beim Abtippen nicht verwechseln lassen.
pub fn random_characters<const N: usize>() -> [u8; N] {
    random_bytes().map(|byte| CODE_ALPHABET[usize::from(byte) % CODE_ALPHABET.len()])
}

pub fn in_groups(characters: &[u8]) -> String {
    let groups: Vec<_> = characters
        .chunks(CODE_GROUP)
        .map(String::from_utf8_lossy)
        .collect();
    groups.join("-")
}

/// Prüfsumme eines abgetippten Codes. Striche, Leerzeichen und Kleinschreibung
/// sind egal.
///
/// Das genügt nur für zufällige Codes. Passwörter, die sich jemand ausdenkt,
/// brauchen Argon2.
pub fn hash_typed(input: &str) -> TokenHash {
    Sha256::digest(normalize_code(input)).into()
}

/// Bringt einen abgetippten Code in die Form von [`SetupCode::as_bytes`].
pub fn normalize_code(input: &str) -> Vec<u8> {
    input
        .bytes()
        .filter(|byte| *byte != b'-' && !byte.is_ascii_whitespace())
        .map(|byte| byte.to_ascii_uppercase())
        .collect()
}

/// Geheimer Ausweis einer Sitzung. Liegt nur im Cookie des Geräts.
///
/// Hat bewusst weder `Debug` noch `Display`, damit er in keinem Protokoll landet.
pub struct SessionToken(String);

impl SessionToken {
    pub fn generate() -> Self {
        Self(hex(&random_bytes::<32>()))
    }

    pub fn from_request(headers: &HeaderMap) -> Option<Self> {
        cookie_value(headers, COOKIE_NAME).map(|value| Self(value.to_owned()))
    }

    /// Das ist der einzige Teil, den der Server speichert.
    pub fn hash(&self) -> TokenHash {
        hash(&self.0)
    }

    pub fn cookie(&self) -> HeaderValue {
        // Ob die Sitzung noch gilt, entscheidet der Server. Das Cookie lebt so
        // lange, wie Browser es höchstens erlauben, und muss nie erneuert werden.
        cookie(COOKIE_NAME, &self.0, 400 * 24 * 60 * 60, "Strict")
    }
}

/// Geheimnis eines Anmeldeversuchs beim OIDC-Anbieter. Liegt nur im Cookie des
/// Browsers, der ihn begonnen hat.
///
/// Alle Werte für den Anbieter sind daraus berechnet. Der Server muss sich so
/// nichts merken, und niemand kann seinen Speicher mit Versuchen füllen.
pub struct LoginAttempt(String);

impl LoginAttempt {
    pub fn generate() -> Self {
        Self(hex(&random_bytes::<32>()))
    }

    /// Ein Versuch der Desktop-App. Wohin es danach geht, steht mit im Cookie.
    ///
    /// Weil [`derive`](Self::derive) alles davon einrechnet, passt nach einer
    /// Änderung kein Wert mehr zu dem, was der Anbieter zurückschickt.
    pub fn for_app(app: &AppReturn) -> Self {
        let Self(secret) = Self::generate();
        let (state, challenge) = (hex(&app.state), hex(&app.challenge));
        Self(format!("{secret}.{}.{state}.{challenge}", app.port))
    }

    /// `None` bei einer Anmeldung auf der Website.
    pub fn app(&self) -> Option<AppReturn> {
        let mut parts = self.0.split('.').skip(1);
        Some(AppReturn {
            port: parts.next()?.parse().ok()?,
            state: parse_hex(parts.next()?)?,
            challenge: parse_hex(parts.next()?)?,
        })
    }

    pub fn from_request(headers: &HeaderMap) -> Option<Self> {
        cookie_value(headers, ATTEMPT_COOKIE_NAME).map(|value| Self(value.to_owned()))
    }

    /// Ein eigener Wert für jeden `purpose`. Aus einem lassen sich weder die
    /// anderen noch das Geheimnis berechnen.
    pub fn derive(&self, purpose: &str) -> String {
        hex(&Sha256::digest(format!("{purpose}:{}", self.0)))
    }

    /// `Lax`, weil der Browser vom Anbieter zurückkommt, also von einer fremden
    /// Website. Bei `Strict` fehlte das Cookie dann.
    pub fn cookie(&self) -> HeaderValue {
        cookie(ATTEMPT_COOKIE_NAME, &self.0, 10 * 60, "Lax")
    }

    pub fn removal_cookie() -> HeaderValue {
        cookie(ATTEMPT_COOKIE_NAME, "", 0, "Lax")
    }
}

/// Wo die Desktop-App auf das Ende einer Anmeldung im Browser wartet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppReturn {
    /// Anschluss auf dem Rechner der Person.
    pub port: u16,
    /// Bekommt die App unverändert zurück.
    pub state: [u8; 32],
    /// Prüfsumme des Geheimnisses, das nur die App kennt.
    pub challenge: TokenHash,
}

/// Löscht das Cookie im Browser.
pub fn removal_cookie() -> HeaderValue {
    cookie(COOKIE_NAME, "", 0, "Strict")
}

fn cookie(name: &str, value: &str, max_age: u32, same_site: &str) -> HeaderValue {
    let text = format!(
        "{name}={value}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite={same_site}"
    );
    let mut header = HeaderValue::try_from(text).expect("das Cookie besteht nur aus ASCII");
    // Dann zeigen auch HTTP-Bibliotheken den Wert nicht in ihrem Protokoll.
    header.set_sensitive(true);
    header
}

/// Prüfsumme des Tokens, das die Anfrage mitschickt.
pub fn hash_from_request(headers: &HeaderMap) -> Option<TokenHash> {
    cookie_value(headers, COOKIE_NAME).map(hash)
}

pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .find_map(|pair| {
            let (found, value) = pair.trim().split_once('=')?;
            (found == name).then_some(value)
        })
}

pub fn random_id() -> Id {
    Id::from_u128(u128::from_ne_bytes(random_bytes()))
}

fn hash(token: &str) -> TokenHash {
    Sha256::digest(token).into()
}

pub fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        write!(text, "{byte:02x}").expect("Schreiben in einen String gelingt immer");
    }
    text
}

/// Gegenstück zu [`hex`]. `None`, wenn Länge oder Zeichen nicht stimmen.
pub fn parse_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // Ohne sicheren Zufall darf kein Token entstehen.
    getrandom::fill(&mut bytes).expect("das Betriebssystem liefert keinen Zufall");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_code_can_be_typed_loosely() {
        let code = SetupCode(*b"ABCDEFGHJKLMNPQRSTUV");
        assert_eq!(code.to_readable(), "ABCDE-FGHJK-LMNPQ-RSTUV");
        for input in [
            "ABCDE-FGHJK-LMNPQ-RSTUV",
            " abcdefghjklmnpqrstuv\n",
            "abcde fghjk lmnpq rstuv",
        ] {
            assert!(code.matches(input), "{input:?}");
        }
        for input in [
            "",
            "ABCDE-FGHJK-LMNPQ-RSTU",
            "ABCDE-FGHJK-LMNPQ-RSTUW",
            "ABCDE-FGHJK-LMNPQ-RSTUVV",
        ] {
            assert!(!code.matches(input), "{input:?}");
        }
    }

    #[test]
    fn every_code_and_token_is_different() {
        assert_ne!(SetupCode::generate().0, SetupCode::generate().0);
        assert_ne!(SessionToken::generate().0, SessionToken::generate().0);
        assert_eq!(SessionToken::generate().0.len(), 64);
        assert_ne!(random_id(), random_id());
    }

    #[test]
    fn token_is_found_among_other_cookies() {
        let token = SessionToken::generate();
        let mut headers = HeaderMap::new();
        assert_eq!(hash_from_request(&headers), None);
        headers.append(
            COOKIE,
            HeaderValue::from_static("a=b; x__Host-ep_session=y"),
        );
        assert_eq!(hash_from_request(&headers), None);
        let own = format!("theme=dark; {COOKIE_NAME}={}", token.0);
        headers.append(COOKIE, own.parse().unwrap());
        assert_eq!(hash_from_request(&headers), Some(token.hash()));
    }

    #[test]
    fn login_attempt_yields_separate_values_and_survives_the_cookie() {
        let attempt = LoginAttempt::generate();
        let (state, nonce) = (attempt.derive("state"), attempt.derive("nonce"));
        assert_ne!(state, nonce);
        assert_ne!(LoginAttempt::generate().derive("state"), state);

        let cookie = attempt.cookie();
        assert!(cookie.is_sensitive());
        let text = cookie.to_str().unwrap();
        assert!(!text.contains(&state));
        for attribute in ["; Path=/", "; Secure", "; HttpOnly", "; SameSite=Lax"] {
            assert!(text.contains(attribute), "{text}");
        }
        let pair = text.split(';').next().unwrap();
        let mut headers = HeaderMap::new();
        headers.append(COOKIE, pair.parse().unwrap());
        let found = LoginAttempt::from_request(&headers).unwrap();
        assert_eq!(found.derive("state"), state);
        // Ein Anmeldeversuch ist noch keine Sitzung.
        assert_eq!(hash_from_request(&headers), None);
    }

    #[test]
    fn login_attempt_remembers_the_app_and_notices_changes() {
        assert_eq!(LoginAttempt::generate().app(), None);
        let app = AppReturn {
            port: 50123,
            state: random_bytes(),
            challenge: random_bytes(),
        };
        let attempt = LoginAttempt::for_app(&app);
        assert_eq!(attempt.app(), Some(app));
        let changed = LoginAttempt(attempt.0.replace(".50123.", ".50124."));
        assert_ne!(changed.derive("state"), attempt.derive("state"));
    }

    #[test]
    fn hex_is_read_back_only_in_full() {
        let bytes: [u8; 32] = random_bytes();
        let text = hex(&bytes);
        assert_eq!(parse_hex(&text), Some(bytes));
        assert_eq!(parse_hex(&text.to_uppercase()), Some(bytes));
        for wrong in [
            "",
            &text[1..],
            &format!("{text}0"),
            &"+1".repeat(32),
            &"ä".repeat(32),
        ] {
            assert_eq!(parse_hex(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn cookie_is_protected() {
        let token = SessionToken::generate();
        let cookie = token.cookie();
        assert!(cookie.is_sensitive());
        assert!(!format!("{cookie:?}").contains(&token.0));
        let text = cookie.to_str().unwrap();
        for attribute in ["; Path=/", "; Secure", "; HttpOnly", "; SameSite=Strict"] {
            assert!(text.contains(attribute), "{text}");
        }
    }
}
