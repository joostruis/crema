//! Local time and date for the greeter header. Formats are strftime strings from the theme.
//!
//! Weekday and month names come from `i18n` (chrono's own names are English only), substituted into
//! the format before chrono sees it. An invalid format falls back to the default instead of panicking
//! (chrono panics on `to_string()` with a bad specifier, so we write into a String and check the result).

use crate::i18n::{self, Locale};
use chrono::{DateTime, Datelike, Local, Timelike};
use std::{fmt::Write, time::Duration};

const DEFAULT_TIME: &str = "%H:%M";

/// `date_fmt`: `None` uses the language's usual format ("Friday, 18 December", "vrijdag 18 december", ...).
pub fn format_now(time_fmt: &str, date_fmt: Option<&str>, locale: &Locale) -> (String, String) {
    format_at(&Local::now(), time_fmt, date_fmt, locale)
}

pub fn format_at(
    now: &DateTime<Local>,
    time_fmt: &str,
    date_fmt: Option<&str>,
    locale: &Locale,
) -> (String, String) {
    let names = i18n::date_names(&locale.lang);
    let weekday = now.weekday().num_days_from_sunday() as usize;
    let month0 = now.month0() as usize;

    let time = fmt(now, time_fmt, DEFAULT_TIME);
    let wanted = i18n::localize_format(date_fmt.unwrap_or(names.default_date), names, weekday, month0);
    let fallback = i18n::localize_format(names.default_date, names, weekday, month0);
    let date = i18n::capitalize_first(&fmt(now, &wanted, &fallback));
    (time, date)
}

fn fmt(now: &DateTime<Local>, format: &str, fallback: &str) -> String {
    let mut out = String::new();
    if write!(out, "{}", now.format(format)).is_ok() {
        return out;
    }
    out.clear();
    let _ = write!(out, "{}", now.format(fallback));
    out
}

/// Time until just after the next minute boundary.
pub fn until_next_minute() -> Duration {
    let now = Local::now();
    let into_minute_ms =
        now.second() as u64 * 1000 + (now.nanosecond() as u64 / 1_000_000).min(999);
    Duration::from_millis(60_000 - into_minute_ms.min(59_999) + 50)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Friday 18 December 2026, 09:05.
    fn friday() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 18, 9, 5, 0).unwrap()
    }

    fn at(locale: &str, time: &str, date: Option<&str>) -> (String, String) {
        format_at(&friday(), time, date, &Locale::parse(locale).unwrap())
    }

    fn looks_like_hh_mm(s: &str) -> bool {
        s.len() == 5 && s.as_bytes()[2] == b':' && s.chars().filter(|c| c.is_ascii_digit()).count() == 4
    }

    #[test]
    fn default_date_per_language() {
        assert_eq!(at("en", "%H:%M", None), ("09:05".into(), "Friday, 18 December".into()));
        assert_eq!(at("nl_NL", "%H:%M", None).1, "Vrijdag 18 december");
        assert_eq!(at("de_DE", "%H:%M", None).1, "Freitag, 18. Dezember");
        assert_eq!(at("fr_FR", "%H:%M", None).1, "Vendredi 18 décembre");
        assert_eq!(at("es_ES", "%H:%M", None).1, "Viernes, 18 de diciembre");
        assert_eq!(at("it_IT", "%H:%M", None).1, "Venerdì 18 dicembre");
    }

    #[test]
    fn unknown_language_uses_english() {
        assert_eq!(at("xx", "%H:%M", None).1, "Friday, 18 December");
    }

    #[test]
    fn custom_date_formats_are_localized() {
        assert_eq!(at("nl", "%H:%M", Some("%a %-d %b")).1, "Vr 18 dec");
        assert_eq!(at("en", "%H:%M", Some("%b %-d")).1, "Dec 18");
        assert_eq!(at("de", "%H:%M", Some("%d.%m.%Y")).1, "18.12.2026");
        assert_eq!(at("nl", "%H:%M", Some("%A %d-%m-%Y")).1, "Vrijdag 18-12-2026");
    }

    #[test]
    fn literal_percent_signs_survive() {
        assert_eq!(at("en", "%H:%M", Some("100%% %A")).1, "100% Friday");
    }

    #[test]
    fn invalid_formats_fall_back_to_the_default() {
        assert_eq!(at("nl", "%Q", Some("%Q")), ("09:05".into(), "Vrijdag 18 december".into()));
    }

    #[test]
    fn custom_time_format_is_used() {
        assert_eq!(at("en", "%Y", None).0, "2026");
        assert_eq!(at("nl", "%-H.%M", None).0, "9.05");
    }

    #[test]
    fn now_has_the_right_shape() {
        let (time, date) = format_now(DEFAULT_TIME, None, &Locale::english());
        assert!(looks_like_hh_mm(&time), "{time:?}");
        assert!(date.contains(", "), "{date:?}");
    }

    #[test]
    fn next_minute_is_within_a_minute() {
        let d = until_next_minute();
        assert!(d >= Duration::from_millis(50), "{d:?}");
        assert!(d <= Duration::from_millis(60_050), "{d:?}");
    }
}
