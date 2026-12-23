//! Eine Auswahl von Emojis. Alle anderen gibt es über die Tastatur des Systems.

/// Überschrift und dazu jedes Emoji mit seinem Namen.
type Group = (&'static str, &'static [(&'static str, &'static str)]);

pub const EMOJIS: &[Group] = &[
    (
        "Zustimmen",
        &[
            ("👍", "Daumen hoch"),
            ("👎", "Daumen runter"),
            ("👌", "Passt"),
            ("🙏", "Danke"),
            ("👏", "Applaus"),
            ("💪", "Stark"),
            ("👋", "Hallo"),
            ("🤝", "Abgemacht"),
            ("✌️", "Frieden"),
            ("🤞", "Daumen drücken"),
            ("👀", "Augen"),
            ("🙌", "Jubel"),
        ],
    ),
    (
        "Gesichter",
        &[
            ("😀", "Lachen"),
            ("😄", "Freude"),
            ("😅", "Puh"),
            ("😂", "Tränen lachen"),
            ("🙂", "Lächeln"),
            ("😉", "Zwinkern"),
            ("😊", "Froh"),
            ("😍", "Verliebt"),
            ("😎", "Cool"),
            ("🤔", "Nachdenken"),
            ("🤨", "Skeptisch"),
            ("😐", "Neutral"),
            ("🙄", "Augen rollen"),
            ("😴", "Müde"),
            ("😬", "Oh je"),
            ("😢", "Traurig"),
            ("😭", "Weinen"),
            ("😡", "Wütend"),
            ("😱", "Schock"),
            ("🤯", "Unglaublich"),
            ("🥳", "Feiern"),
            ("🤷", "Keine Ahnung"),
            ("🤦", "Fassungslos"),
            ("🫡", "Wird gemacht"),
        ],
    ),
    (
        "Zeichen",
        &[
            ("✅", "Erledigt"),
            ("❌", "Nein"),
            ("❗", "Wichtig"),
            ("❓", "Frage"),
            ("⚠️", "Achtung"),
            ("🚨", "Alarm"),
            ("🛑", "Stopp"),
            ("🔥", "Feuer"),
            ("⭐", "Stern"),
            ("❤️", "Herz"),
            ("💯", "Hundert"),
            ("🎉", "Party"),
            ("⏰", "Wecker"),
            ("⏳", "Dauert noch"),
            ("📌", "Merken"),
            ("📷", "Foto"),
            ("📞", "Anrufen"),
            ("📍", "Ort"),
            ("📅", "Termin"),
            ("✏️", "Notiz"),
        ],
    ),
    (
        "Technik",
        &[
            ("💡", "Licht"),
            ("🔦", "Taschenlampe"),
            ("🔌", "Stecker"),
            ("⚡", "Strom"),
            ("🔋", "Akku"),
            ("🎤", "Mikrofon"),
            ("🎧", "Kopfhörer"),
            ("🔊", "Laut"),
            ("🔇", "Stumm"),
            ("🎚️", "Regler"),
            ("🎛️", "Pult"),
            ("🎸", "Gitarre"),
            ("🥁", "Schlagzeug"),
            ("🎹", "Tasten"),
            ("🎬", "Klappe"),
            ("🎥", "Kamera"),
            ("📺", "Bildschirm"),
            ("💻", "Rechner"),
            ("📡", "Funk"),
            ("🎭", "Bühne"),
        ],
    ),
    (
        "Aufbau",
        &[
            ("🔧", "Schraubenschlüssel"),
            ("🔨", "Hammer"),
            ("🧰", "Werkzeug"),
            ("🪛", "Schraubendreher"),
            ("🪜", "Leiter"),
            ("📦", "Kiste"),
            ("🚚", "Transporter"),
            ("🚛", "Lastwagen"),
            ("🅿️", "Parkplatz"),
            ("🏨", "Hotel"),
            ("🎪", "Zelt"),
            ("🏟️", "Stadion"),
            ("☕", "Kaffee"),
            ("🍕", "Pizza"),
            ("🍺", "Bier"),
            ("🥪", "Essen"),
            ("☀️", "Sonne"),
            ("🌧️", "Regen"),
            ("⛈️", "Gewitter"),
            ("💨", "Wind"),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn nothing_appears_twice() {
        let all = || EMOJIS.iter().flat_map(|(_, emojis)| emojis.iter());
        assert_eq!(
            all().map(|(emoji, _)| emoji).collect::<BTreeSet<_>>().len(),
            all().count()
        );
        assert_eq!(
            all().map(|(_, name)| name).collect::<BTreeSet<_>>().len(),
            all().count()
        );
    }
}
