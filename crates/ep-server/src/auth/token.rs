use std::fmt::Write;

use axum::http::{HeaderMap, HeaderValue, header::COOKIE};
use ep_core::Id;
use ep_store::TokenHash;
use sha2::{Digest, Sha256};

/// `__Host-` verlangt vom Browser: nur verschlüsselt, nur dieser Server, alle Pfade.
const COOKIE_NAME: &str = "__Host-ep_session";
/// Ohne leicht verwechselbare Zeichen: kein I, O, 0 und 1. Genau 32, damit jedes
/// Zeichen gleich wahrscheinlich ist.
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_GROUP: usize = 5;

/// Einmalcode für die Ersteinrichtung.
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
    let input: Vec<u8> = input
        .bytes()
        .filter(|byte| *byte != b'-' && !byte.is_ascii_whitespace())
        .map(|byte| byte.to_ascii_uppercase())
        .collect();
    Sha256::digest(input).into()
}

/// Geheimer Ausweis einer Sitzung. Liegt nur im Cookie des Geräts.
///
/// Hat bewusst weder `Debug` noch `Display`, damit er in keinem Protokoll landet.
pub struct SessionToken(String);

impl SessionToken {
    pub fn generate() -> Self {
        let mut text = String::new();
        for byte in random_bytes::<32>() {
            write!(text, "{byte:02x}").expect("Schreiben in einen String gelingt immer");
        }
        Self(text)
    }

    /// Das ist der einzige Teil, den der Server speichert.
    pub fn hash(&self) -> TokenHash {
        hash(&self.0)
    }

    pub fn cookie(&self) -> HeaderValue {
        // Ob die Sitzung noch gilt, entscheidet der Server. Das Cookie lebt so
        // lange, wie Browser es höchstens erlauben, und muss nie erneuert werden.
        cookie(&self.0, 400 * 24 * 60 * 60)
    }
}

/// Löscht das Cookie im Browser.
pub fn removal_cookie() -> HeaderValue {
    cookie("", 0)
}

fn cookie(value: &str, max_age: u32) -> HeaderValue {
    let text = format!(
        "{COOKIE_NAME}={value}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite=Strict"
    );
    let mut header = HeaderValue::try_from(text).expect("das Cookie besteht nur aus ASCII");
    // Dann zeigen auch HTTP-Bibliotheken den Wert nicht in ihrem Protokoll.
    header.set_sensitive(true);
    header
}

/// Prüfsumme des Tokens, das die Anfrage mitschickt.
pub fn hash_from_request(headers: &HeaderMap) -> Option<TokenHash> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .find_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == COOKIE_NAME).then(|| hash(value))
        })
}

pub fn random_id() -> Id {
    Id::from_u128(u128::from_ne_bytes(random_bytes()))
}

fn hash(token: &str) -> TokenHash {
    Sha256::digest(token).into()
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
