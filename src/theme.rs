//! JSON theming for the Crema greeter.
//!
//! The embedded default theme is the single source of truth. A user theme
//! (`greeter.theme` / CREMA_THEME, else /etc/crema/theme.json) is deep-merged on top of it, so a theme
//! file only needs the keys it wants to change. A broken theme file never
//! prevents login: we log and fall back to the embedded default.

use gpui::{Hsla, Rgba, rgba};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

const DEFAULT_THEME: &str = include_str!("../themes/mocaccino-dark.json");
const SYSTEM_THEME_PATH: &str = "/etc/crema/theme.json";

/// A color written as "#RRGGBB" or "#RRGGBBAA" in JSON.
#[derive(Clone, Copy, Debug)]
pub struct Color(u32); // 0xRRGGBBAA

impl Color {
    pub fn rgba(self) -> Rgba {
        rgba(self.0)
    }
    pub fn hsla(self) -> Hsla {
        self.rgba().into()
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let hex = s.trim().trim_start_matches('#');
        let value = u32::from_str_radix(hex, 16)
            .map_err(|_| serde::de::Error::custom(format!("invalid color {s:?}")))?;
        match hex.len() {
            6 => Ok(Color((value << 8) | 0xff)),
            8 => Ok(Color(value)),
            _ => Err(serde::de::Error::custom(format!(
                "color {s:?} must be #RRGGBB or #RRGGBBAA"
            ))),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Colors {
    pub bg_top: Color,
    pub bg_bottom: Color,
    pub surface: Color,
    pub surface_hover: Color,
    pub border: Color,
    pub text: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_text: Color,
    pub field_bg: Color,
    pub field_focus: Color,
    pub danger: Color,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Shape {
    pub card_radius: f32,
    pub control_radius: f32,
}

/// One family name, or a list of fallbacks: the first installed one is used.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum FontFamily {
    One(String),
    Many(Vec<String>),
}

impl FontFamily {
    pub fn candidates(&self) -> Vec<&str> {
        match self {
            FontFamily::One(name) => vec![name.as_str()],
            FontFamily::Many(names) => names.iter().map(String::as_str).collect(),
        }
    }
}

/// The first candidate that is installed (compared without regard to case), spelled as the system
/// spells it. When none is installed the first candidate is returned, so the toolkit still gets a
/// name to fall back from, and "sans-serif" when the list is empty.
pub fn pick_family(candidates: &[&str], installed: &[String]) -> String {
    for wanted in candidates {
        if let Some(found) = installed.iter().find(|name| name.eq_ignore_ascii_case(wanted)) {
            return found.clone();
        }
    }
    candidates.first().map(|c| c.to_string()).unwrap_or_else(|| "sans-serif".to_string())
}

#[derive(Clone, Debug, Deserialize)]
pub struct Font {
    pub family: FontFamily,
    pub base_size: f32,
    pub clock_size: f32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Layout {
    pub card_width: f32,
    pub avatar_size: f32,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    Cover,
    Contain,
    Fill,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Background {
    /// Absolute path, or relative to the theme file's directory. null = gradient only.
    pub image: Option<String>,
    pub fit: Fit,
    /// Overlay on top of the image for readability (only drawn when an image is shown).
    pub tint: Color,
    /// Name of the background image artist/author (optional, for attribution).
    #[serde(default)]
    pub artist: Option<String>,
    /// URL for the artist/author or image source (optional, for attribution).
    #[serde(default)]
    pub artist_url: Option<String>,
    /// License of the background image (optional, e.g. "CC-BY-4.0", "Pexels License").
    #[serde(default)]
    pub license: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Clock {
    /// strftime format for the big time, e.g. "%H:%M" or "%-I:%M %p"
    pub time_format: String,
    /// strftime format for the date line, e.g. "%A, %-d %B". `null`: the usual format of the
    /// greeter's language ("Friday, 18 December", "vrijdag 18 december", ...).
    pub date_format: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Theme {
    pub name: String,
    /// Optional header brand override. Absent means the built-in default; "" hides the text.
    pub brand: Option<String>,
    pub colors: Colors,
    pub shape: Shape,
    pub font: Font,
    pub layout: Layout,
    pub clock: Clock,
    pub background: Background,
    /// Resolved, readable image path (computed at load, not part of the JSON).
    #[serde(skip)]
    pub background_file: Option<PathBuf>,
}

impl Theme {
    fn resolve_background(&self, base: Option<&Path>) -> Option<PathBuf> {
        let name = self.background.image.as_ref()?;
        let p = Path::new(name);
        let full = if p.is_absolute() { p.to_path_buf() } else { base?.join(p) };
        match fs::File::open(&full) {
            Ok(_) => Some(full),
            Err(e) => {
                log::warn!("background image {} not readable: {e}", full.display());
                None
            }
        }
    }
}

fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                merge(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, o) => *b = o,
    }
}

fn default_theme() -> Theme {
    serde_json::from_str(DEFAULT_THEME).expect("embedded default theme must be valid")
}

fn parse_over_default(text: &str) -> Result<Theme, String> {
    let over: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let mut merged: Value = serde_json::from_str(DEFAULT_THEME).expect("embedded theme");
    merge(&mut merged, over);
    let mut theme: Theme = serde_json::from_value(merged).map_err(|e| e.to_string())?;
    theme.brand = theme.brand.map(|b| crema_core::auth::sanitize(&b));
    Ok(theme)
}

/// `configured`: theme path from the config (or CREMA_THEME). Without it, /etc/crema/theme.json
/// is used if present. Anything wrong falls back to the built-in theme; login is never blocked.
pub fn load(configured: Option<&Path>) -> Theme {
    let path = configured.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(SYSTEM_THEME_PATH));

    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            if configured.is_some() {
                log::warn!("cannot read theme {}: {e}; using the built-in theme", path.display());
            } else {
                log::debug!("no theme at {}, using the built-in theme", path.display());
            }
            return default_theme();
        }
    };

    match parse_over_default(&text) {
        Ok(mut theme) => {
            theme.background_file = theme.resolve_background(path.parent());
            theme
        }
        Err(e) => {
            log::error!("theme {} rejected: {e}", path.display());
            default_theme()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LATTE: &str = include_str!("../themes/mocaccino-latte.json");
    const WALLPAPER: &str = include_str!("../themes/mocaccino-wallpaper.json");

    fn color(json: &str) -> Result<u32, serde_json::Error> {
        serde_json::from_str::<Color>(json).map(|c| c.0)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("crema-theme-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    // ---- merge ----

    #[test]
    fn merge_overrides_leaves_and_keeps_siblings() {
        let mut base = json!({"a": {"b": 1, "c": 2}, "d": 3});
        merge(&mut base, json!({"a": {"b": 9}}));
        assert_eq!(base, json!({"a": {"b": 9, "c": 2}, "d": 3}));
    }

    #[test]
    fn merge_null_and_scalars_replace() {
        let mut base = json!({"image": "x.jpg", "n": {"k": 1}});
        merge(&mut base, json!({"image": null, "n": 5}));
        assert_eq!(base, json!({"image": null, "n": 5}));
    }

    #[test]
    fn merge_adds_new_keys() {
        let mut base = json!({"a": 1});
        merge(&mut base, json!({"b": {"c": 2}}));
        assert_eq!(base, json!({"a": 1, "b": {"c": 2}}));
    }

    // ---- colors ----

    #[test]
    fn color_rrggbb_is_opaque() {
        assert_eq!(color(r##""#C5A078""##).unwrap(), 0xC5A078FF);
    }

    #[test]
    fn color_rrggbbaa_keeps_alpha() {
        assert_eq!(color(r##""#0F0B0966""##).unwrap(), 0x0F0B0966);
    }

    #[test]
    fn color_is_case_insensitive_and_trimmed() {
        assert_eq!(color(r##"" #c5a078 ""##).unwrap(), 0xC5A078FF);
    }

    #[test]
    fn color_rejects_garbage() {
        for bad in [r##""#XYZ""##, r##""#12345""##, r##""""##, r##""#C5A078FFFF""##, "42", "null"] {
            assert!(color(bad).is_err(), "{bad} should be rejected");
        }
    }

    // ---- whole themes ----

    #[test]
    fn embedded_default_is_valid() {
        let t = default_theme();
        assert_eq!(t.name, "Mocaccino Dark");
        assert!(t.background.image.is_none() && t.background_file.is_none());
    }

    #[test]
    fn shipped_themes_merge_into_valid_themes() {
        let dark = default_theme();
        let latte = parse_over_default(LATTE).unwrap();
        assert_eq!(latte.name, "Mocaccino Latte");
        assert_eq!(latte.colors.accent.0, 0x8B5E3CFF);
        // Keys the theme doesn't mention come from the default.
        assert_eq!(latte.shape.card_radius, dark.shape.card_radius);
        assert_eq!(latte.clock.time_format, dark.clock.time_format);

        let wall = parse_over_default(WALLPAPER).unwrap();
        assert_eq!(wall.background.image.as_deref(), Some("wallpapers/crema.jpg"));
    }

    #[test]
    fn brand_is_optional_and_can_override_or_hide_the_default() {
        assert_eq!(default_theme().brand, None);
        assert_eq!(parse_over_default(LATTE).unwrap().brand, None);
        let custom = parse_over_default(r#"{"brand": "My Distro"}"#).unwrap();
        assert_eq!(custom.brand.as_deref(), Some("My Distro"));
        let empty = parse_over_default(r#"{"brand": ""}"#).unwrap();
        assert_eq!(empty.brand.as_deref(), Some(""));
        assert_eq!(parse_over_default(r#"{"brand": null}"#).unwrap().brand, None);
    }

    #[test]
    fn brand_is_sanitized() {
        let t = parse_over_default(r#"{"brand": "My\u202eDistro"}"#).unwrap();
        assert_eq!(t.brand.as_deref(), Some("MyDistro"));
        let t = parse_over_default(r#"{"brand": "\u202e"}"#).unwrap();
        assert_eq!(t.brand.as_deref(), Some(""));
    }

    #[test]
    fn partial_theme_changes_only_what_it_names() {
        let dark = default_theme();
        let t = parse_over_default(r##"{"colors": {"accent": "#4CAF50"}}"##).unwrap();
        assert_eq!(t.colors.accent.0, 0x4CAF50FF);
        assert_eq!(t.colors.text.0, dark.colors.text.0);
        assert_eq!(t.name, dark.name);
    }

    #[test]
    fn bad_themes_are_rejected() {
        assert!(parse_over_default("not json").is_err());
        assert!(parse_over_default(r##"{"colors": {"accent": "#ZZZZZZ"}}"##).is_err());
        assert!(parse_over_default(r#"{"background": {"fit": "stretch"}}"#).is_err());
        assert!(parse_over_default(r#"{"shape": {"card_radius": "big"}}"#).is_err());
    }

    #[test]
    fn date_format_is_language_default_unless_a_theme_sets_it() {
        assert_eq!(default_theme().clock.date_format, None);
        let t = parse_over_default(r#"{"clock": {"date_format": "%d-%m-%Y"}}"#).unwrap();
        assert_eq!(t.clock.date_format.as_deref(), Some("%d-%m-%Y"));
        assert_eq!(t.clock.time_format, default_theme().clock.time_format);
        let back = parse_over_default(r#"{"clock": {"date_format": null}}"#).unwrap();
        assert_eq!(back.clock.date_format, None);
    }

    fn installed(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_first_installed_font_wins() {
        let sys = installed(&["DejaVu Sans", "Noto Sans"]);
        assert_eq!(pick_family(&["Inter", "Noto Sans", "DejaVu Sans"], &sys), "Noto Sans");
        assert_eq!(pick_family(&["Inter", "DejaVu Sans", "Noto Sans"], &sys), "DejaVu Sans");
    }

    #[test]
    fn matching_ignores_case_but_returns_the_systems_spelling() {
        assert_eq!(pick_family(&["inter"], &installed(&["Inter"])), "Inter");
        assert_eq!(pick_family(&["NOTO SANS"], &installed(&["Noto Sans"])), "Noto Sans");
    }

    #[test]
    fn with_nothing_installed_the_first_candidate_is_kept() {
        assert_eq!(pick_family(&["Inter", "Noto Sans"], &installed(&["Something Else"])), "Inter");
        assert_eq!(pick_family(&["Inter"], &[]), "Inter");
    }

    #[test]
    fn an_empty_list_falls_back_to_sans_serif() {
        assert_eq!(pick_family(&[], &installed(&["Inter"])), "sans-serif");
    }

    #[test]
    fn a_theme_may_name_one_family_or_a_list() {
        let one = parse_over_default(r#"{"font": {"family": "Cantarell"}}"#).unwrap();
        assert_eq!(one.font.family.candidates(), ["Cantarell"]);
        let many = parse_over_default(r#"{"font": {"family": ["A", "B"]}}"#).unwrap();
        assert_eq!(many.font.family.candidates(), ["A", "B"]);
        assert!(parse_over_default(r#"{"font": {"family": 5}}"#).is_err());
    }

    #[test]
    fn the_default_theme_lists_several_common_fonts() {
        let c = default_theme().font.family.candidates().len();
        assert!(c >= 3, "{c}");
    }

    #[test]
    fn empty_theme_object_is_the_default() {
        let t = parse_over_default("{}").unwrap();
        assert_eq!(t.name, default_theme().name);
    }

    #[test]
    fn background_attribution_fields_are_optional() {
        let dark = default_theme();
        assert_eq!(dark.background.artist, None);
        assert_eq!(dark.background.artist_url, None);
        assert_eq!(dark.background.license, None);

        let t = parse_over_default(
            r#"{"background": {"artist": "Jane Doe", "artist_url": "https://example.com/jane", "license": "CC-BY-4.0"}}"#,
        )
        .unwrap();
        assert_eq!(t.background.artist.as_deref(), Some("Jane Doe"));
        assert_eq!(t.background.artist_url.as_deref(), Some("https://example.com/jane"));
        assert_eq!(t.background.license.as_deref(), Some("CC-BY-4.0"));
        // existing background fields preserved
        assert_eq!(t.background.image, dark.background.image);

        // omitted fields default to None
        let partial = parse_over_default(r#"{"background": {"license": "Pexels License"}}"#).unwrap();
        assert_eq!(partial.background.license.as_deref(), Some("Pexels License"));
        assert_eq!(partial.background.artist, None);
        assert_eq!(partial.background.artist_url, None);
    }

    // ---- background resolution ----

    #[test]
    fn relative_background_resolves_against_theme_dir() {
        let dir = temp_dir("rel");
        fs::write(dir.join("wall.jpg"), b"x").unwrap();
        let mut t = default_theme();
        t.background.image = Some("wall.jpg".into());
        assert_eq!(t.resolve_background(Some(&dir)), Some(dir.join("wall.jpg")));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_background_file_is_none() {
        let dir = temp_dir("missing");
        let mut t = default_theme();
        t.background.image = Some("nope.jpg".into());
        assert_eq!(t.resolve_background(Some(&dir)), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn absolute_background_ignores_base_dir() {
        let dir = temp_dir("abs");
        let file = dir.join("abs.jpg");
        fs::write(&file, b"x").unwrap();
        let mut t = default_theme();
        t.background.image = Some(file.to_string_lossy().into_owned());
        assert_eq!(t.resolve_background(None), Some(file));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn relative_background_without_base_dir_is_none() {
        let mut t = default_theme();
        t.background.image = Some("wall.jpg".into());
        assert_eq!(t.resolve_background(None), None);
    }

    #[test]
    fn no_image_means_no_background() {
        assert_eq!(default_theme().resolve_background(Some(Path::new("/tmp"))), None);
    }
}
