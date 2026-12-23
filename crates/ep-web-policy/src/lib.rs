//! Woher die Website Skripte, Bilder und Verbindungen laden darf.
//!
//! Gelangt trotz aller Vorsicht fremder Code in die Seite, führt der Browser ihn
//! damit nicht aus. Der Hauptserver und der temporäre Server im lokalen Netz nutzen
//! beide diese Vorgabe. Die Desktop-App hat ihre eigene in `tauri.conf.json`.

use base64::{Engine, prelude::BASE64_STANDARD};
use sha2::{Digest, Sha256};

/// Mit welchen Servern die Seite spricht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Servers {
    /// Nur mit dem, der sie ausliefert.
    Own,
    /// Fällt der eigene Hauptserver aus, auch mit dem anderen.
    ///
    /// Dessen Adresse steht hier nicht, denn die Seite erfährt sie oft erst später: wenn
    /// ein Admin ihn verbindet, während sie offen ist, oder wenn sie ohne Netz aus dem
    /// Speicher des Browsers startet. Könnte sie dann nicht wechseln, hülfe Server 2 beim
    /// Ausfall nicht. Erlaubt ist deshalb jede verschlüsselte Verbindung.
    Main,
    /// Wie [`Self::Main`], aber die Seite läuft zum Ausprobieren auf dem eigenen Rechner.
    /// Dort haben beide Hauptserver kein HTTPS.
    MainOnThisComputer,
}

/// Der Wert für `Content-Security-Policy`.
///
/// `page` ist die ausgelieferte Startseite, für alle anderen Dateien leer. Nur die
/// Skripte, die dort direkt in der Seite stehen, dürfen laufen, erkannt an ihrer
/// Prüfsumme.
pub fn content_security_policy(page: &str, servers: Servers) -> String {
    let scripts: String = inline_scripts(page).map(allow_script).collect();
    let (media, connections) = match servers {
        Servers::Own => ("", ""),
        Servers::Main => (" https:", " https: wss:"),
        Servers::MainOnThisComputer => (
            " https: http://127.0.0.1:*",
            " https: wss: http://127.0.0.1:* ws://127.0.0.1:*",
        ),
    };
    [
        "default-src 'none'".to_owned(),
        // Ohne die Ausnahme für WebAssembly startet die Oberfläche nicht. `eval` bleibt
        // damit verboten.
        format!("script-src 'self' 'wasm-unsafe-eval'{scripts}"),
        "style-src 'self'".to_owned(),
        "font-src 'self'".to_owned(),
        // `data:` für Vorschaubilder und QR-Codes, `blob:` für Geladenes.
        "img-src 'self' data: blob:".to_owned(),
        format!("media-src 'self' blob:{media}"),
        // `data:` für Bilder, die in einem 3D-Modell stecken. Ins Netz geht das nicht.
        format!("connect-src 'self' data: blob:{connections}"),
        // `blob:` für die Hilfsprogramme, die 3D-Modelle auspacken.
        "worker-src 'self' blob:".to_owned(),
        "manifest-src 'self'".to_owned(),
        // Fremde Websites dürfen die Seite nicht einbetten und so Klicks abfangen.
        "frame-ancestors 'none'".to_owned(),
        "base-uri 'none'".to_owned(),
        "form-action 'self'".to_owned(),
    ]
    .join("; ")
}

fn allow_script(text: &str) -> String {
    // Der Browser liest jeden Zeilenumbruch so, bevor er die Prüfsumme bildet.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let hash = BASE64_STANDARD.encode(Sha256::digest(text));
    format!(" 'sha256-{hash}'")
}

/// Der Inhalt jedes `<script>` ohne `src`. Reicht für die Seite, die Trunk baut: Steht in
/// einem Attribut ein `>`, passt die Prüfsumme nicht, und das Skript läuft nicht.
fn inline_scripts(page: &str) -> impl Iterator<Item = &str> {
    page.split("<script").skip(1).filter_map(|rest| {
        let (attributes, rest) = rest.split_once('>')?;
        let (text, _) = rest.split_once("</script")?;
        let has_source = attributes.contains("src=");
        let is_script = attributes.is_empty() || attributes.starts_with(char::is_whitespace);
        (is_script && !has_source).then_some(text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(policy: &str, name: &str) -> String {
        let mut parts = policy.split("; ").filter_map(|part| part.split_once(' '));
        let (_, value) = parts.find(|(found, _)| *found == name).unwrap();
        value.to_owned()
    }

    fn scripts(page: &str) -> Vec<&str> {
        inline_scripts(page).collect()
    }

    #[test]
    fn only_scripts_inside_the_page_are_listed() {
        let page = "<head><script>\n one();\n</script><script type=\"module\">two()</script>\
                    <script src=\"three.js\"></script><scripts>no</scripts></head>";
        assert_eq!(scripts(page), ["\n one();\n", "two()"]);
        for page in ["", "<script", "<script>offen", "Startseite"] {
            assert_eq!(scripts(page), [""; 0], "{page}");
        }
    }

    /// Das Beispiel aus der Vorgabe des W3C.
    #[test]
    fn the_hash_is_the_one_browsers_expect() {
        let page = "<script>alert('Hello, world.');</script>";
        let policy = content_security_policy(page, Servers::Own);
        let expected = "'self' 'wasm-unsafe-eval' \
                        'sha256-qznLcsROx4GACP2dm0UCKCzCG+HiZ1guq6ZZDob/Tng='";
        assert_eq!(part(&policy, "script-src"), expected);
    }

    #[test]
    fn line_breaks_count_as_the_browser_reads_them() {
        let [unix, windows, old] =
            ["\n", "\r\n", "\r"].map(|end| format!("<script>a(){end}b()</script>"));
        let expected = content_security_policy(&unix, Servers::Own);
        assert_eq!(content_security_policy(&windows, Servers::Own), expected);
        assert_eq!(content_security_policy(&old, Servers::Own), expected);
    }

    #[test]
    fn foreign_scripts_are_never_allowed() {
        for servers in [Servers::Own, Servers::Main, Servers::MainOnThisComputer] {
            let policy = content_security_policy("", servers);
            assert_eq!(part(&policy, "default-src"), "'none'");
            assert_eq!(part(&policy, "script-src"), "'self' 'wasm-unsafe-eval'");
            assert!(!policy.contains("'unsafe-"), "{policy}");
        }
    }

    #[test]
    fn only_the_website_of_a_main_server_talks_to_another() {
        let connections = |servers| part(&content_security_policy("", servers), "connect-src");
        assert_eq!(connections(Servers::Own), "'self' data: blob:");
        let main = connections(Servers::Main);
        assert_eq!(main, "'self' data: blob: https: wss:");
        assert!(connections(Servers::MainOnThisComputer).starts_with(&main));
    }
}
