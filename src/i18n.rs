//! Localization: locale detection, UI string catalogs, and localized date names.
//!
//! The greeter runs as the `greeter` user under Cage, so it usually has no `LANG` of its own.
//! The locale is therefore looked up, in order, from: an explicit setting (`CREMA_LOCALE` or
//! `greeter.locale`), `LC_ALL` / `LC_MESSAGES` / `LANG`, `/etc/locale.conf`, and Gentoo's
//! `/etc/env.d/02locale`; otherwise English.

use std::{collections::HashMap, fs, path::Path};

// ---------------------------------------------------------------------------------------------
// Locale
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locale {
    /// Lower-case language code: "en", "nl", "de", ...
    pub lang: String,
    /// Upper-case region: "NL", "BE", ...
    pub region: Option<String>,
    /// The part after `@` ("euro", "latin", ...).
    pub modifier: Option<String>,
}

impl Locale {
    pub fn english() -> Self {
        Self { lang: "en".into(), region: None, modifier: None }
    }

    /// Parses "nl_NL.UTF-8@euro", "nl-NL", "nl", "C", "POSIX". `None` for empty or unrecognisable input.
    pub fn parse(input: &str) -> Option<Locale> {
        let s = input.trim();
        if s.is_empty() {
            return None;
        }
        let (rest, modifier) = match s.split_once('@') {
            Some((a, m)) => (a, Some(m)),
            None => (s, None),
        };
        let base = rest.split('.').next().unwrap_or("");
        if base == "C" || base == "POSIX" {
            return Some(Locale::english());
        }
        let (lang, region) = match base.split_once(|c: char| c == '_' || c == '-') {
            Some((l, r)) => (l, Some(r)),
            None => (base, None),
        };
        let lang = lang.to_ascii_lowercase();
        if !(2..=3).contains(&lang.len()) || !lang.chars().all(|c| c.is_ascii_lowercase()) {
            return None;
        }
        let region = match region {
            Some(r) if r.len() == 2 && r.chars().all(|c| c.is_ascii_alphabetic()) => {
                Some(r.to_ascii_uppercase())
            }
            Some(_) => return None,
            None => None,
        };
        let modifier = modifier
            .filter(|m| {
                !m.is_empty() && m.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .map(String::from);
        Some(Locale { lang, region, modifier })
    }

    /// "nl_NL", or just "nl" without a region.
    pub fn tag(&self) -> String {
        match &self.region {
            Some(r) => format!("{}_{r}", self.lang),
            None => self.lang.clone(),
        }
    }

    /// Keys for localized `.desktop` entries (`Name[nl_NL]`), most specific first, as the
    /// Desktop Entry specification orders them: lang_COUNTRY@MODIFIER, lang_COUNTRY, lang@MODIFIER, lang.
    pub fn name_keys(&self) -> Vec<String> {
        let mut keys = vec![];
        if let Some(r) = &self.region {
            if let Some(m) = &self.modifier {
                keys.push(format!("{}_{r}@{m}", self.lang));
            }
            keys.push(format!("{}_{r}", self.lang));
        }
        if let Some(m) = &self.modifier {
            keys.push(format!("{}@{m}", self.lang));
        }
        keys.push(self.lang.clone());
        keys
    }
}

/// Finds the value of `KEY=value` in shell-style env text (`export` allowed, quotes stripped, last one wins).
fn find_assignment(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        if let Some(rest) = line.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
            found = Some(rest.trim().trim_matches(|c| c == '"' || c == '\'').to_string());
        }
    }
    found
}

/// Works out the locale. `env` looks up an environment variable, `read` reads a file; both are
/// injected so this can be tested without touching the system.
pub fn detect(
    configured: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
    read: impl Fn(&str) -> Option<String>,
) -> Locale {
    if let Some(l) = configured.and_then(Locale::parse) {
        return l;
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(l) = env(var).and_then(|v| Locale::parse(&v)) {
            return l;
        }
    }
    for path in ["/etc/locale.conf", "/etc/env.d/02locale"] {
        if let Some(l) = read(path)
            .and_then(|text| find_assignment(&text, "LANG"))
            .and_then(|v| Locale::parse(&v))
        {
            return l;
        }
    }
    Locale::english()
}

// ---------------------------------------------------------------------------------------------
// UI string catalogs
// ---------------------------------------------------------------------------------------------

const EN: &str = include_str!("../locales/en.json");
const NL: &str = include_str!("../locales/nl.json");

fn embedded(lang: &str) -> Option<&'static str> {
    match lang {
        "en" => Some(EN),
        "nl" => Some(NL),
        _ => None,
    }
}

fn parse_catalog(text: &str) -> Result<HashMap<String, String>, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

/// Message id -> text. English is always the base, so a missing translation shows English, and a
/// missing id shows the id itself (which makes gaps easy to spot).
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    messages: HashMap<String, String>,
}

impl Catalog {
    /// Layers, lowest priority first: built-in English, built-in `lang`, then `<dir>/<lang>.json`,
    /// then `<dir>/<lang_REGION>.json`. A broken external file is logged and skipped.
    pub fn load(locale: &Locale, dir: &Path) -> Catalog {
        let mut messages = parse_catalog(EN).expect("built-in English catalog is valid");
        if locale.lang != "en" {
            if let Some(text) = embedded(&locale.lang) {
                match parse_catalog(text) {
                    Ok(m) => messages.extend(m),
                    Err(e) => log::warn!("built-in {} catalog: {e}", locale.lang),
                }
            }
        }
        let mut names = vec![locale.lang.clone()];
        if locale.tag() != locale.lang {
            names.push(locale.tag());
        }
        for name in names {
            let path = dir.join(format!("{name}.json"));
            let Ok(text) = fs::read_to_string(&path) else { continue };
            match parse_catalog(&text) {
                Ok(m) => {
                    log::info!("translations: {}", path.display());
                    messages.extend(m);
                }
                Err(e) => log::warn!("translations {} ignored: {e}", path.display()),
            }
        }
        Catalog { messages }
    }

    pub fn get<'a>(&'a self, id: &'a str) -> &'a str {
        self.messages.get(id).map(String::as_str).unwrap_or(id)
    }

    /// Like `get`, replacing `{name}` placeholders.
    pub fn format(&self, id: &str, args: &[(&str, &str)]) -> String {
        let mut text = self.get(id).to_string();
        for (name, value) in args {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }
}

// ---------------------------------------------------------------------------------------------
// Dates
// ---------------------------------------------------------------------------------------------

pub struct DateNames {
    /// Sunday first.
    pub weekdays: [&'static str; 7],
    pub weekdays_abbr: [&'static str; 7],
    pub months: [&'static str; 12],
    pub months_abbr: [&'static str; 12],
    /// strftime format used when the theme does not set one.
    pub default_date: &'static str,
}

static EN_NAMES: DateNames = DateNames {
    weekdays: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"],
    weekdays_abbr: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    months: [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ],
    months_abbr: ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    default_date: "%A, %-d %B",
};

static NL_NAMES: DateNames = DateNames {
    weekdays: ["zondag", "maandag", "dinsdag", "woensdag", "donderdag", "vrijdag", "zaterdag"],
    weekdays_abbr: ["zo", "ma", "di", "wo", "do", "vr", "za"],
    months: [
        "januari", "februari", "maart", "april", "mei", "juni", "juli", "augustus", "september",
        "oktober", "november", "december",
    ],
    months_abbr: ["jan", "feb", "mrt", "apr", "mei", "jun", "jul", "aug", "sep", "okt", "nov", "dec"],
    default_date: "%A %-d %B",
};

static DE_NAMES: DateNames = DateNames {
    weekdays: ["Sonntag", "Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag"],
    weekdays_abbr: ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"],
    months: [
        "Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September",
        "Oktober", "November", "Dezember",
    ],
    months_abbr: ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"],
    default_date: "%A, %-d. %B",
};

static FR_NAMES: DateNames = DateNames {
    weekdays: ["dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi"],
    weekdays_abbr: ["dim", "lun", "mar", "mer", "jeu", "ven", "sam"],
    months: [
        "janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre",
        "octobre", "novembre", "décembre",
    ],
    months_abbr: [
        "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.",
        "déc.",
    ],
    default_date: "%A %-d %B",
};

static ES_NAMES: DateNames = DateNames {
    weekdays: ["domingo", "lunes", "martes", "miércoles", "jueves", "viernes", "sábado"],
    weekdays_abbr: ["dom", "lun", "mar", "mié", "jue", "vie", "sáb"],
    months: [
        "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre",
        "octubre", "noviembre", "diciembre",
    ],
    months_abbr: ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic"],
    default_date: "%A, %-d de %B",
};

static IT_NAMES: DateNames = DateNames {
    weekdays: ["domenica", "lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato"],
    weekdays_abbr: ["dom", "lun", "mar", "mer", "gio", "ven", "sab"],
    months: [
        "gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto",
        "settembre", "ottobre", "novembre", "dicembre",
    ],
    months_abbr: ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"],
    default_date: "%A %-d %B",
};

/// Names for a language; English for languages without a table.
pub fn date_names(lang: &str) -> &'static DateNames {
    match lang {
        "nl" => &NL_NAMES,
        "de" => &DE_NAMES,
        "fr" => &FR_NAMES,
        "es" => &ES_NAMES,
        "it" => &IT_NAMES,
        _ => &EN_NAMES,
    }
}

fn push_literal(out: &mut String, text: &str) {
    for c in text.chars() {
        if c == '%' {
            out.push_str("%%");
        } else {
            out.push(c);
        }
    }
}

/// Replaces `%A %a %B %b %h` in a strftime format with localized text (as literals), and leaves every
/// other specifier for chrono. `weekday`: 0 = Sunday. `month0`: 0 = January.
pub fn localize_format(fmt: &str, names: &DateNames, weekday: usize, month0: usize) -> String {
    let mut out = String::new();
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('A') => push_literal(&mut out, names.weekdays[weekday % 7]),
            Some('a') => push_literal(&mut out, names.weekdays_abbr[weekday % 7]),
            Some('B') => push_literal(&mut out, names.months[month0 % 12]),
            Some('b') | Some('h') => push_literal(&mut out, names.months_abbr[month0 % 12]),
            Some(flag @ ('-' | '_' | '0')) => {
                // `%-d`, `%_d`, `%0d`: keep the flag and the specifier it belongs to.
                out.push('%');
                out.push(flag);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

/// "vrijdag 18 december" -> "Vrijdag 18 december".
pub fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::collections::{BTreeSet, HashMap};

    fn loc(s: &str) -> Locale {
        Locale::parse(s).unwrap()
    }

    // ---- parsing ----

    #[test]
    fn parses_common_locale_spellings() {
        let nl = Locale { lang: "nl".into(), region: Some("NL".into()), modifier: None };
        assert_eq!(loc("nl_NL.UTF-8"), nl);
        assert_eq!(loc("nl-NL"), nl);
        assert_eq!(loc("nl_nl"), nl);
        assert_eq!(loc("NL"), Locale { lang: "nl".into(), region: None, modifier: None });
        assert_eq!(loc("de_DE.UTF-8@euro").modifier.as_deref(), Some("euro"));
        assert_eq!(loc("  en_US  ").tag(), "en_US");
    }

    #[test]
    fn c_and_posix_mean_english() {
        for s in ["C", "POSIX", "C.UTF-8", "POSIX.UTF-8"] {
            assert_eq!(loc(s), Locale::english(), "{s}");
        }
    }

    #[test]
    fn rejects_nonsense() {
        for s in ["", "   ", "x", "12", "nl_NLX", "nl_1", "toolong", "nl_"] {
            assert!(Locale::parse(s).is_none(), "{s:?}");
        }
    }

    #[test]
    fn tags_and_desktop_entry_keys() {
        assert_eq!(loc("nl_NL").tag(), "nl_NL");
        assert_eq!(loc("nl").tag(), "nl");
        assert_eq!(loc("nl_NL").name_keys(), ["nl_NL", "nl"]);
        assert_eq!(loc("nl").name_keys(), ["nl"]);
        assert_eq!(loc("sr_RS@latin").name_keys(), ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]);
    }

    // ---- detection ----

    fn env_of(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<&str, &str> = pairs.iter().copied().collect();
        move |k| map.get(k).map(|v| v.to_string())
    }

    fn files_of(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<&str, &str> = pairs.iter().copied().collect();
        move |p| map.get(p).map(|v| v.to_string())
    }

    #[test]
    fn explicit_setting_wins_over_everything() {
        let l = detect(Some("de_DE"), env_of(&[("LANG", "nl_NL.UTF-8")]), files_of(&[]));
        assert_eq!(l.lang, "de");
    }

    #[test]
    fn invalid_explicit_setting_falls_through() {
        let l = detect(Some("nonsense!"), env_of(&[("LANG", "nl_NL.UTF-8")]), files_of(&[]));
        assert_eq!(l.lang, "nl");
    }

    #[test]
    fn environment_order_is_lc_all_then_lc_messages_then_lang() {
        let env = env_of(&[("LANG", "fr_FR"), ("LC_MESSAGES", "de_DE"), ("LC_ALL", "nl_NL")]);
        assert_eq!(detect(None, env, files_of(&[])).lang, "nl");
        let env = env_of(&[("LANG", "fr_FR"), ("LC_MESSAGES", "de_DE")]);
        assert_eq!(detect(None, env, files_of(&[])).lang, "de");
        let env = env_of(&[("LANG", "fr_FR")]);
        assert_eq!(detect(None, env, files_of(&[])).lang, "fr");
    }

    #[test]
    fn an_explicit_c_locale_in_the_environment_means_english_and_stops_the_search() {
        let l = detect(
            None,
            env_of(&[("LANG", "C")]),
            files_of(&[("/etc/locale.conf", "LANG=nl_NL.UTF-8")]),
        );
        assert_eq!(l, Locale::english());
    }

    #[test]
    fn falls_back_to_system_files_in_order() {
        let files = files_of(&[
            ("/etc/locale.conf", "LANG=nl_NL.UTF-8\n"),
            ("/etc/env.d/02locale", "LANG=\"de_DE.UTF-8\"\n"),
        ]);
        assert_eq!(detect(None, env_of(&[]), files).lang, "nl");

        let files = files_of(&[("/etc/env.d/02locale", "LANG=\"de_DE.UTF-8\"\n")]);
        assert_eq!(detect(None, env_of(&[]), files).lang, "de");
    }

    #[test]
    fn nothing_found_means_english() {
        assert_eq!(detect(None, env_of(&[]), files_of(&[])), Locale::english());
    }

    #[test]
    fn assignment_parsing() {
        assert_eq!(find_assignment("LANG=nl_NL.UTF-8", "LANG").as_deref(), Some("nl_NL.UTF-8"));
        assert_eq!(find_assignment("LANG=\"nl_NL.UTF-8\"", "LANG").as_deref(), Some("nl_NL.UTF-8"));
        assert_eq!(find_assignment("LANG='nl'", "LANG").as_deref(), Some("nl"));
        assert_eq!(find_assignment("export LANG=nl", "LANG").as_deref(), Some("nl"));
        assert_eq!(find_assignment("# LANG=nl\nLANG=de", "LANG").as_deref(), Some("de"));
        assert_eq!(find_assignment("LANG=en\nLANG=nl", "LANG").as_deref(), Some("nl"));
        assert_eq!(find_assignment("LANGUAGE=nl", "LANG"), None);
        assert_eq!(find_assignment("LC_COLLATE=C\n", "LANG"), None);
    }

    // ---- catalogs ----

    fn keys(text: &str) -> BTreeSet<String> {
        parse_catalog(text).unwrap().into_keys().collect()
    }

    fn placeholders(text: &str) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            let Some(len) = rest[start..].find('}') else { break };
            found.insert(rest[start + 1..start + len].to_string());
            rest = &rest[start + len + 1..];
        }
        found
    }

    #[test]
    fn built_in_catalogs_have_exactly_the_same_ids() {
        assert_eq!(keys(EN), keys(NL));
    }

    #[test]
    fn built_in_catalogs_use_the_same_placeholders_and_no_empty_text() {
        let en = parse_catalog(EN).unwrap();
        let nl = parse_catalog(NL).unwrap();
        for (id, text) in &en {
            assert!(!text.trim().is_empty(), "en {id} is empty");
            assert!(!nl[id].trim().is_empty(), "nl {id} is empty");
            assert_eq!(placeholders(text), placeholders(&nl[id]), "placeholders differ for {id}");
        }
    }

    #[test]
    fn english_and_dutch_load_from_the_built_in_catalogs() {
        let none = TempDir::new("i18n-none");
        let en = Catalog::load(&Locale::english(), none.path());
        assert_eq!(en.get("sign_in"), "Sign in");
        let nl = Catalog::load(&loc("nl_NL"), none.path());
        assert_eq!(nl.get("sign_in"), "Inloggen");
    }

    #[test]
    fn an_unknown_language_shows_english() {
        let none = TempDir::new("i18n-unknown");
        let c = Catalog::load(&loc("xx"), none.path());
        assert_eq!(c.get("cancel"), "Cancel");
    }

    #[test]
    fn a_missing_id_shows_the_id() {
        let none = TempDir::new("i18n-missing");
        let c = Catalog::load(&Locale::english(), none.path());
        assert_eq!(c.get("no_such_message"), "no_such_message");
    }

    #[test]
    fn external_catalogs_add_languages_and_override_built_in_ones() {
        let dir = TempDir::new("i18n-ext");
        dir.write("de.json", r#"{"sign_in": "Anmelden", "cancel": "Abbrechen"}"#);
        let de = Catalog::load(&loc("de_DE"), dir.path());
        assert_eq!(de.get("sign_in"), "Anmelden");
        assert_eq!(de.get("cancel"), "Abbrechen");
        assert_eq!(de.get("continue"), "Continue"); // not translated yet: English

        dir.write("nl.json", r#"{"sign_in": "Aanmelden"}"#);
        let nl = Catalog::load(&loc("nl_NL"), dir.path());
        assert_eq!(nl.get("sign_in"), "Aanmelden"); // overrides the built-in Dutch
        assert_eq!(nl.get("cancel"), "Annuleren"); // built-in Dutch still fills the rest
    }

    #[test]
    fn region_specific_catalogs_beat_language_catalogs() {
        let dir = TempDir::new("i18n-region");
        dir.write("nl.json", r#"{"sign_in": "Inloggen (nl)"}"#);
        dir.write("nl_BE.json", r#"{"sign_in": "Aanmelden (be)"}"#);
        assert_eq!(Catalog::load(&loc("nl_BE"), dir.path()).get("sign_in"), "Aanmelden (be)");
        assert_eq!(Catalog::load(&loc("nl_NL"), dir.path()).get("sign_in"), "Inloggen (nl)");
    }

    #[test]
    fn broken_external_catalogs_are_ignored() {
        let dir = TempDir::new("i18n-broken");
        dir.write("nl.json", "{ not json");
        dir.write("de.json", r#"{"sign_in": 42}"#);
        assert_eq!(Catalog::load(&loc("nl"), dir.path()).get("sign_in"), "Inloggen");
        assert_eq!(Catalog::load(&loc("de"), dir.path()).get("sign_in"), "Sign in");
    }

    #[test]
    fn placeholders_are_filled_in() {
        let none = TempDir::new("i18n-fmt");
        let c = Catalog::load(&Locale::english(), none.path());
        assert_eq!(c.format("power_failed", &[("action", "Restart"), ("error", "boom")]), "Restart failed: boom");
        assert_eq!(c.format("confirm_title", &[("action", "Shut down")]), "Shut down?");
        assert_eq!(c.format("login_unavailable", &[]), "Login unavailable: {why}"); // left as is
    }

    // ---- dates ----

    #[test]
    fn localized_formats() {
        let nl = date_names("nl");
        assert_eq!(localize_format("%A %-d %B", nl, 5, 11), "vrijdag %-d december");
        assert_eq!(localize_format("%a %b", nl, 5, 11), "vr dec");
        assert_eq!(localize_format("%h", nl, 0, 2), "mrt");
    }

    #[test]
    fn other_specifiers_and_flags_pass_through() {
        let en = date_names("en");
        assert_eq!(localize_format("%d-%m-%Y %H:%M", en, 1, 1), "%d-%m-%Y %H:%M");
        assert_eq!(localize_format("%-d/%_m/%0e", en, 1, 1), "%-d/%_m/%0e");
        assert_eq!(localize_format("100%% %", en, 1, 1), "100%% %");
    }

    #[test]
    fn names_never_inject_format_specifiers() {
        let mut names = EN_NAMES.weekdays;
        names[0] = "50%";
        let custom = DateNames { weekdays: names, ..clone_en() };
        assert_eq!(localize_format("%A", &custom, 0, 0), "50%%");
    }

    fn clone_en() -> DateNames {
        DateNames {
            weekdays: EN_NAMES.weekdays,
            weekdays_abbr: EN_NAMES.weekdays_abbr,
            months: EN_NAMES.months,
            months_abbr: EN_NAMES.months_abbr,
            default_date: EN_NAMES.default_date,
        }
    }

    #[test]
    fn every_language_has_complete_distinct_names() {
        for lang in ["en", "nl", "de", "fr", "es", "it"] {
            let n = date_names(lang);
            for list in [&n.weekdays[..], &n.weekdays_abbr[..], &n.months[..], &n.months_abbr[..]] {
                assert!(list.iter().all(|s| !s.is_empty() && !s.contains('%')), "{lang}");
            }
            let unique: BTreeSet<_> = n.weekdays.iter().collect();
            assert_eq!(unique.len(), 7, "{lang} weekdays");
            let unique: BTreeSet<_> = n.months.iter().collect();
            assert_eq!(unique.len(), 12, "{lang} months");
            assert!(n.default_date.contains("%A") && n.default_date.contains("%B"), "{lang}");
        }
    }

    #[test]
    fn unknown_languages_use_english_names() {
        assert_eq!(date_names("xx").weekdays[0], "Sunday");
    }

    #[test]
    fn capitalisation() {
        assert_eq!(capitalize_first("vrijdag 18 december"), "Vrijdag 18 december");
        assert_eq!(capitalize_first("élan"), "Élan");
        assert_eq!(capitalize_first(""), "");
        assert_eq!(capitalize_first("Friday"), "Friday");
    }
}
