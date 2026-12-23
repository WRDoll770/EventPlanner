//! Name einer einzelnen Fassung beim Herunterladen.

use ep_core::{FileName, WallTime};
use jiff::{
    Timestamp,
    tz::{TimeZone, TimeZoneDatabase},
};

/// Die Zeitzonen stehen im Programm selbst. `None`, wenn es sie nicht gibt.
pub fn time_zone(name: &str) -> Option<TimeZone> {
    TimeZoneDatabase::bundled().get(name).ok()
}

/// Setzt Person und Zeitpunkt vor die Endung, zum Beispiel
/// `Plan (Kim, 2026-12-22 15.03.09).pdf`. So bleiben zwei Fassungen im selben
/// Ordner unterscheidbar.
///
/// `author` fehlt, wenn es das Konto auf diesem Server nicht gibt.
pub fn version_name(name: &str, author: Option<&str>, time: WallTime, zone: &TimeZone) -> String {
    let author: String = author
        .unwrap_or("Unbekannt")
        .chars()
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .collect();
    let addition = format!(" ({author}, {})", written_time(time, zone));
    // Ein Punkt am Anfang gehört zum Namen und trennt keine Endung ab.
    let (stem, ending) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    // Zu lange Namen kürzt sonst der Browser, und dann fehlt womöglich die Endung.
    let room = FileName::MAX_BYTES.saturating_sub(addition.len());
    let ending = &ending[..ending.floor_char_boundary(room)];
    let stem = &stem[..stem.floor_char_boundary(room - ending.len())];
    format!("{stem}{addition}{ending}")
}

/// Mit Punkten statt Doppelpunkten, die Windows in Namen nicht erlaubt.
fn written_time(time: WallTime, zone: &TimeZone) -> String {
    let timestamp = i64::try_from(time.as_unix_millis())
        .ok()
        .and_then(|millis| Timestamp::from_millisecond(millis).ok());
    let Some(timestamp) = timestamp else {
        // Nur bei einer völlig verstellten Uhr.
        return "Zeit unbekannt".to_owned();
    };
    let time = zone.to_datetime(timestamp);
    let (date, clock) = (time.date(), time.time());
    let written = format!(
        "{date} {:02}.{:02}.{:02}",
        clock.hour(),
        clock.minute(),
        clock.second()
    );
    if *zone == TimeZone::UTC {
        format!("{written} UTC")
    } else {
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 22.12.2026, 14:03:09 UTC
    const TIME: WallTime = WallTime::from_unix_millis(1_797_948_189_000);

    #[test]
    fn person_and_time_stand_before_the_ending() {
        for (name, expected) in [
            ("Plan.pdf", "Plan (Kim, 2026-12-22 14.03.09 UTC).pdf"),
            ("a.tar.gz", "a.tar (Kim, 2026-12-22 14.03.09 UTC).gz"),
            ("Notiz", "Notiz (Kim, 2026-12-22 14.03.09 UTC)"),
            (".profil", ".profil (Kim, 2026-12-22 14.03.09 UTC)"),
            ("", " (Kim, 2026-12-22 14.03.09 UTC)"),
        ] {
            assert_eq!(
                version_name(name, Some("Kim"), TIME, &TimeZone::UTC),
                expected
            );
        }
        let named = |author| version_name("x", author, TIME, &TimeZone::UTC);
        assert!(named(Some("../Kim\\")).starts_with("x (.._Kim_, "));
        assert!(named(None).starts_with("x (Unbekannt, "));
    }

    #[test]
    fn time_follows_the_zone_and_daylight_saving() {
        let berlin = time_zone("Europe/Berlin").unwrap();
        assert_eq!(written_time(TIME, &berlin), "2026-12-22 15.03.09");
        let half_a_year = 182 * 24 * 60 * 60 * 1000;
        let summer = WallTime::from_unix_millis(TIME.as_unix_millis() + half_a_year);
        assert_eq!(written_time(summer, &berlin), "2027-06-22 16.03.09");
        assert!(time_zone("Europe/Nirgendwo").is_none());
        assert!(time_zone("../../etc/passwd").is_none());
        let never = WallTime::from_unix_millis(u64::MAX);
        assert_eq!(written_time(never, &berlin), "Zeit unbekannt");
    }

    #[test]
    fn long_names_stay_short_enough_and_keep_the_ending() {
        let author = "ä".repeat(64);
        for name in [
            format!("{}.pdf", "ü".repeat(125)),
            format!("x.{}", "ü".repeat(126)),
        ] {
            let version = version_name(&name, Some(&author), TIME, &TimeZone::UTC);
            assert!(version.len() <= FileName::MAX_BYTES, "{}", version.len());
            assert!(version.contains("2026-12-22"));
        }
        let version = version_name(
            &format!("{}.pdf", "ü".repeat(125)),
            Some(&author),
            TIME,
            &TimeZone::UTC,
        );
        assert!(version.ends_with("UTC).pdf"));
    }
}
