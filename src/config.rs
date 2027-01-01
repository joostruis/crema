//! Configuration: /etc/crema/crema.toml, with environment overrides for development.
//!
//! Precedence: environment variable > config file > built-in default.
//! A broken config never blocks login: it is logged and defaults are used.

use crate::power::PowerAction;
use log::LevelFilter;
use serde::Deserialize;
use std::{
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    str::FromStr,
};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/crema/crema.toml";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub greeter: GreeterConfig,
    pub sessions: SessionsConfig,
    pub users: UsersConfig,
    pub state: StateConfig,
    pub power: PowerConfig,
    pub logging: LoggingConfig,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GreeterConfig {
    pub theme: Option<PathBuf>,
    /// Under greetd: if no window has been drawn after this many seconds, the greeter exits so the
    /// fallback greeter can take over. 0 disables the watchdog.
    pub startup_timeout_secs: u64,
    /// Maximum seconds to wait for a single greetd IPC read (CreateSession, PostAuthMessageResponse,
    /// StartSession). 0 disables the read timeout.
    pub greetd_timeout_secs: u64,
    /// Language of the greeter ("nl", "nl_NL.UTF-8", ...). Default: detected from the system.
    pub locale: Option<String>,
    /// Extra UI translations: one `<lang>.json` per language.
    pub locale_dir: PathBuf,
}

impl Default for GreeterConfig {
    fn default() -> Self {
        Self {
            theme: None,
            startup_timeout_secs: 20,
            greetd_timeout_secs: 30,
            locale: None,
            locale_dir: PathBuf::from("/usr/share/crema/locales"),
        }
    }
}

impl GreeterConfig {
    pub fn greetd_timeout(&self) -> Option<std::time::Duration> {
        (self.greetd_timeout_secs > 0).then(|| std::time::Duration::from_secs(self.greetd_timeout_secs))
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionsConfig {
    /// Wayland sessions.
    pub dirs: Vec<PathBuf>,
    /// X11 sessions (ids get the prefix `x11:`).
    pub x11_dirs: Vec<PathBuf>,
    /// Program that starts an X server for an X11 session. Default: `crema-x11-session` next to the greeter.
    pub x11_wrapper: Option<PathBuf>,
    pub default: Option<String>,
}

impl Default for SessionsConfig {
    fn default() -> Self {
        Self {
            dirs: vec![
                PathBuf::from("/usr/local/share/wayland-sessions"),
                PathBuf::from("/usr/share/wayland-sessions"),
            ],
            x11_dirs: vec![
                PathBuf::from("/usr/local/share/xsessions"),
                PathBuf::from("/usr/share/xsessions"),
            ],
            x11_wrapper: None,
            default: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsersConfig {
    pub hide: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StateConfig {
    pub dir: PathBuf,
}

impl Default for StateConfig {
    fn default() -> Self {
        Self { dir: PathBuf::from("/var/cache/crema") }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PowerConfig {
    pub sleep: Option<Vec<String>>,
    pub restart: Option<Vec<String>>,
    pub shutdown: Option<Vec<String>>,
}

impl PowerConfig {
    pub fn for_action(&self, action: PowerAction) -> Option<&[String]> {
        match action {
            PowerAction::Sleep => self.sleep.as_deref(),
            PowerAction::Restart => self.restart.as_deref(),
            PowerAction::Shutdown => self.shutdown.as_deref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    /// Level for Crema's own messages.
    pub level: String,
    /// Level for dependencies (GPUI, zbus, wgpu, ...), which are very chatty at info.
    pub dependencies: String,
    /// Log file. Unset: `greeter.log` in the state directory under greetd, none otherwise.
    /// An empty path switches the file off.
    pub file: Option<PathBuf>,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self { level: "info".into(), dependencies: "warn".into(), file: None }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), String> {
        for (key, value) in [
            ("logging.level", &self.logging.level),
            ("logging.dependencies", &self.logging.dependencies),
        ] {
            LevelFilter::from_str(value).map_err(|_| {
                format!("{key} {value:?} is not one of off, error, warn, info, debug, trace")
            })?;
        }
        if self.sessions.dirs.is_empty() && self.sessions.x11_dirs.is_empty() {
            return Err("sessions.dirs and sessions.x11_dirs must not both be empty".into());
        }
        if let Some(l) = &self.greeter.locale {
            if crate::i18n::Locale::parse(l).is_none() {
                return Err(format!("greeter.locale {l:?} is not a locale such as nl_NL.UTF-8"));
            }
        }
        for (name, cmd) in [
            ("sleep", &self.power.sleep),
            ("restart", &self.power.restart),
            ("shutdown", &self.power.shutdown),
        ] {
            if let Some(argv) = cmd {
                if argv.is_empty() || argv[0].trim().is_empty() {
                    return Err(format!("power.{name} must be a non-empty command array"));
                }
            }
        }
        Ok(())
    }

    pub fn log_level(&self) -> LevelFilter {
        LevelFilter::from_str(&self.logging.level).unwrap_or(LevelFilter::Info)
    }

    /// Where to write the log file, if anywhere.
    pub fn log_file(&self, under_greetd: bool, state_dir: &Path) -> Option<PathBuf> {
        match &self.logging.file {
            Some(p) if p.as_os_str().is_empty() => None,
            Some(p) => Some(p.clone()),
            None if under_greetd => Some(state_dir.join("greeter.log")),
            None => None,
        }
    }

    pub fn deps_log_level(&self) -> LevelFilter {
        LevelFilter::from_str(&self.logging.dependencies).unwrap_or(LevelFilter::Warn)
    }

    /// Config file (CREMA_CONFIG or the default path), then environment overrides.
    pub fn load() -> Config {
        let explicit = std::env::var_os("CREMA_CONFIG").map(PathBuf::from);
        let path = explicit.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));
        let mut cfg = Self::load_from(&path, explicit.is_some());
        cfg.apply_env(|k| std::env::var_os(k));
        cfg
    }

    /// `explicit`: the path was asked for by the user, so a missing file deserves a warning.
    pub fn load_from(path: &Path, explicit: bool) -> Config {
        match fs::read_to_string(path) {
            Ok(text) => match Config::parse(&text) {
                Ok(cfg) => {
                    log::info!("config: {}", path.display());
                    cfg
                }
                Err(e) => {
                    log::error!("config {} rejected, using defaults: {e}", path.display());
                    Config::default()
                }
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if explicit {
                    log::warn!("config {} not found, using defaults", path.display());
                } else {
                    log::debug!("no config at {}, using defaults", path.display());
                }
                Config::default()
            }
            Err(e) => {
                log::error!("cannot read config {}: {e}; using defaults", path.display());
                Config::default()
            }
        }
    }

    /// Where to remember the last user and session. Under greetd it is `state.dir`. When developing
    /// (no greetd) and `state.dir` is still the system default, which a normal user cannot write,
    /// the per-user state directory is used instead, so a dev run neither warns nor forgets.
    pub fn resolve_state_dir(&self, under_greetd: bool, get: impl Fn(&str) -> Option<OsString>) -> PathBuf {
        if under_greetd || self.state.dir != StateConfig::default().dir {
            return self.state.dir.clone();
        }
        dev_state_dir(get).unwrap_or_else(|| self.state.dir.clone())
    }

    /// Development overrides. `get` looks up an environment variable.
    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<OsString>) {
        if let Some(v) = get("CREMA_THEME") {
            self.greeter.theme = Some(PathBuf::from(v));
        }
        if let Some(v) = get("CREMA_LOCALE") {
            match v.to_str().filter(|s| crate::i18n::Locale::parse(s).is_some()) {
                Some(l) => self.greeter.locale = Some(l.to_string()),
                None => log::warn!("CREMA_LOCALE {v:?} is not a locale, ignoring"),
            }
        }
        if let Some(v) = get("CREMA_SESSIONS_DIR") {
            let dirs: Vec<PathBuf> =
                std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect();
            if !dirs.is_empty() {
                self.sessions.dirs = dirs;
            }
        }
        if let Some(v) = get("CREMA_XSESSIONS_DIR") {
            let dirs: Vec<PathBuf> =
                std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect();
            if !dirs.is_empty() {
                self.sessions.x11_dirs = dirs;
            }
        }
        if let Some(v) = get("CREMA_STATE_DIR") {
            self.state.dir = PathBuf::from(v);
        }
        if let Some(v) = get("CREMA_LOG") {
            match v.to_str().filter(|s| LevelFilter::from_str(s).is_ok()) {
                Some(level) => self.logging.level = level.to_string(),
                None => log::warn!("CREMA_LOG {v:?} is not a log level, ignoring"),
            }
        }
    }
}

/// `$XDG_STATE_HOME/crema`, else `~/.local/state/crema`.
pub fn dev_state_dir(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(dir) = get("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("crema"));
    }
    get("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".local/state/crema"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::collections::HashMap;

    const EXAMPLE: &str = include_str!("../config/crema.toml.example");

    #[test]
    fn defaults_are_sensible() {
        let c = Config::default();
        assert_eq!(c.logging.level, "info");
        assert_eq!(c.log_level(), LevelFilter::Info);
        assert_eq!(c.state.dir, PathBuf::from("/var/cache/crema"));
        assert_eq!(c.sessions.dirs.len(), 2);
        assert!(c.greeter.theme.is_none() && c.sessions.default.is_none() && c.users.hide.is_empty());
    }

    #[test]
    fn example_config_documents_exactly_the_defaults() {
        assert_eq!(Config::parse(EXAMPLE).unwrap(), Config::default());
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c = Config::parse("[logging]\nlevel = \"debug\"\n").unwrap();
        assert_eq!(c.log_level(), LevelFilter::Debug);
        assert_eq!(c.sessions, SessionsConfig::default());
        assert_eq!(c.state, StateConfig::default());
    }

    #[test]
    fn empty_file_is_the_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn full_config_parses() {
        let c = Config::parse(
            r#"
            [greeter]
            theme = "/usr/share/crema/themes/latte.json"
            [sessions]
            dirs = ["/a", "/b"]
            default = "plasma"
            [users]
            hide = ["admin", "backup"]
            [state]
            dir = "/tmp/crema"
            [power]
            sleep = ["systemctl", "suspend"]
            shutdown = ["poweroff", "-f"]
            [logging]
            level = "trace"
            "#,
        )
        .unwrap();
        assert_eq!(c.greeter.theme, Some(PathBuf::from("/usr/share/crema/themes/latte.json")));
        assert_eq!(c.sessions.dirs, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(c.sessions.default.as_deref(), Some("plasma"));
        assert_eq!(c.users.hide, ["admin", "backup"]);
        assert_eq!(c.state.dir, PathBuf::from("/tmp/crema"));
        assert_eq!(c.log_level(), LevelFilter::Trace);
        assert_eq!(c.power.for_action(PowerAction::Sleep), Some(["systemctl".to_string(), "suspend".to_string()].as_slice()));
        assert_eq!(c.power.for_action(PowerAction::Restart), None);
    }

    #[test]
    fn unknown_keys_are_rejected_at_every_level() {
        assert!(Config::parse("[greter]\ntheme = \"x\"\n").is_err());
        assert!(Config::parse("[sessions]\ndirz = []\n").is_err());
        assert!(Config::parse("surprise = 1\n").is_err());
    }

    #[test]
    fn wrong_types_are_rejected() {
        assert!(Config::parse("[sessions]\ndirs = \"/x\"\n").is_err());
        assert!(Config::parse("[users]\nhide = [1, 2]\n").is_err());
        assert!(Config::parse("this is not toml").is_err());
    }

    #[test]
    fn log_levels() {
        for ok in ["off", "error", "warn", "info", "debug", "trace", "DEBUG"] {
            assert!(Config::parse(&format!("[logging]\nlevel = \"{ok}\"\n")).is_ok(), "{ok}");
        }
        assert!(Config::parse("[logging]\nlevel = \"loud\"\n").is_err());
    }

    #[test]
    fn dependency_log_level_defaults_to_warn_and_is_validated() {
        let c = Config::default();
        assert_eq!(c.deps_log_level(), LevelFilter::Warn);
        let c = Config::parse("[logging]\ndependencies = \"debug\"\n").unwrap();
        assert_eq!(c.deps_log_level(), LevelFilter::Debug);
        assert_eq!(c.log_level(), LevelFilter::Info);
        assert!(Config::parse("[logging]\ndependencies = \"chatty\"\n").is_err());
    }

    #[test]
    fn startup_timeout_defaults_and_can_be_changed_or_disabled() {
        assert_eq!(Config::default().greeter.startup_timeout_secs, 20);
        let c = Config::parse("[greeter]\nstartup_timeout_secs = 45\n").unwrap();
        assert_eq!(c.greeter.startup_timeout_secs, 45);
        assert_eq!(c.greeter.theme, None);
        let c = Config::parse("[greeter]\nstartup_timeout_secs = 0\n").unwrap();
        assert_eq!(c.greeter.startup_timeout_secs, 0);
        assert!(Config::parse("[greeter]\nstartup_timeout_secs = -1\n").is_err());
        assert!(Config::parse("[greeter]\nstartup_timeout_secs = \"soon\"\n").is_err());
    }

    #[test]
    fn locale_settings() {
        let c = Config::default();
        assert_eq!(c.greeter.locale, None);
        assert_eq!(c.greeter.locale_dir, PathBuf::from("/usr/share/crema/locales"));
        let c = Config::parse("[greeter]\nlocale = \"nl_NL.UTF-8\"\nlocale_dir = \"/tmp/l\"\n").unwrap();
        assert_eq!(c.greeter.locale.as_deref(), Some("nl_NL.UTF-8"));
        assert_eq!(c.greeter.locale_dir, PathBuf::from("/tmp/l"));
        assert!(Config::parse("[greeter]\nlocale = \"not a locale!\"\n").is_err());
        assert!(Config::parse("[greeter]\nlocale = \"\"\n").is_err());
    }

    #[test]
    fn locale_from_the_environment() {
        let mut c = Config::default();
        let env: HashMap<&str, OsString> = HashMap::from([("CREMA_LOCALE", "de_DE".into())]);
        c.apply_env(|k| env.get(k).cloned());
        assert_eq!(c.greeter.locale.as_deref(), Some("de_DE"));

        let mut c = Config::default();
        let env: HashMap<&str, OsString> = HashMap::from([("CREMA_LOCALE", "???".into())]);
        c.apply_env(|k| env.get(k).cloned());
        assert_eq!(c.greeter.locale, None);
    }

    fn env_map(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        let m: HashMap<&str, OsString> = pairs.iter().map(|(k, v)| (*k, OsString::from(*v))).collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn dev_state_dir_prefers_xdg_then_home() {
        let both = env_map(&[("XDG_STATE_HOME", "/x/state"), ("HOME", "/home/j")]);
        assert_eq!(dev_state_dir(both), Some(PathBuf::from("/x/state/crema")));
        assert_eq!(dev_state_dir(env_map(&[("HOME", "/home/j")])), Some(PathBuf::from("/home/j/.local/state/crema")));
        assert_eq!(dev_state_dir(env_map(&[("XDG_STATE_HOME", ""), ("HOME", "/home/j")])), Some(PathBuf::from("/home/j/.local/state/crema")));
        assert_eq!(dev_state_dir(env_map(&[])), None);
        assert_eq!(dev_state_dir(env_map(&[("HOME", "")])), None);
    }

    #[test]
    fn under_greetd_the_configured_state_dir_is_always_used() {
        let c = Config::default();
        let env = env_map(&[("HOME", "/home/j")]);
        assert_eq!(c.resolve_state_dir(true, env), PathBuf::from("/var/cache/crema"));
    }

    #[test]
    fn outside_greetd_the_default_state_dir_becomes_per_user() {
        let c = Config::default();
        let env = env_map(&[("HOME", "/home/j")]);
        assert_eq!(c.resolve_state_dir(false, env), PathBuf::from("/home/j/.local/state/crema"));
    }

    #[test]
    fn an_explicit_state_dir_is_respected_outside_greetd_too() {
        let c = Config::parse("[state]\ndir = \"/tmp/mine\"\n").unwrap();
        let env = env_map(&[("HOME", "/home/j")]);
        assert_eq!(c.resolve_state_dir(false, env), PathBuf::from("/tmp/mine"));
    }

    #[test]
    fn without_any_home_the_default_is_kept() {
        assert_eq!(Config::default().resolve_state_dir(false, env_map(&[])), PathBuf::from("/var/cache/crema"));
    }

    #[test]
    fn log_file_defaults_to_the_state_dir_under_greetd_only() {
        let c = Config::default();
        let state = Path::new("/var/cache/crema");
        assert_eq!(c.log_file(true, state), Some(PathBuf::from("/var/cache/crema/greeter.log")));
        assert_eq!(c.log_file(false, state), None);
    }

    #[test]
    fn log_file_can_be_set_or_switched_off() {
        let state = Path::new("/var/cache/crema");
        let c = Config::parse("[logging]\nfile = \"/tmp/crema.log\"\n").unwrap();
        assert_eq!(c.log_file(true, state), Some(PathBuf::from("/tmp/crema.log")));
        assert_eq!(c.log_file(false, state), Some(PathBuf::from("/tmp/crema.log")));
        let c = Config::parse("[logging]\nfile = \"\"\n").unwrap();
        assert_eq!(c.log_file(true, state), None);
    }

    #[test]
    fn session_directories_may_be_empty_for_one_kind_but_not_both() {
        assert!(Config::parse("[sessions]\ndirs = []\n").is_ok(), "an X11-only system");
        assert!(Config::parse("[sessions]\nx11_dirs = []\n").is_ok(), "a Wayland-only system");
        assert!(Config::parse("[sessions]\ndirs = []\nx11_dirs = []\n").is_err());
    }

    #[test]
    fn x11_session_settings() {
        let c = Config::default();
        assert_eq!(c.sessions.x11_dirs.len(), 2);
        assert!(c.sessions.x11_wrapper.is_none());
        let c = Config::parse("[sessions]\nx11_dirs = [\"/a\"]\nx11_wrapper = \"/opt/wrap\"\n").unwrap();
        assert_eq!(c.sessions.x11_dirs, [PathBuf::from("/a")]);
        assert_eq!(c.sessions.x11_wrapper, Some(PathBuf::from("/opt/wrap")));
    }

    #[test]
    fn x11_directories_from_the_environment() {
        let mut c = Config::default();
        let env: HashMap<&str, OsString> = HashMap::from([("CREMA_XSESSIONS_DIR", "/x1::/x2".into())]);
        c.apply_env(|k| env.get(k).cloned());
        assert_eq!(c.sessions.x11_dirs, [PathBuf::from("/x1"), PathBuf::from("/x2")]);
    }

    #[test]
    fn empty_power_commands_are_rejected() {
        assert!(Config::parse("[power]\nsleep = []\n").is_err());
        assert!(Config::parse("[power]\nrestart = [\"\"]\n").is_err());
    }

    #[test]
    fn environment_overrides_the_file() {
        let mut c = Config::parse("[logging]\nlevel = \"warn\"\n[state]\ndir = \"/file\"\n").unwrap();
        let env: HashMap<&str, OsString> = HashMap::from([
            ("CREMA_THEME", "/env/theme.json".into()),
            ("CREMA_SESSIONS_DIR", "/s1::/s2".into()),
            ("CREMA_STATE_DIR", "/env/state".into()),
            ("CREMA_LOG", "debug".into()),
        ]);
        c.apply_env(|k| env.get(k).cloned());
        assert_eq!(c.greeter.theme, Some(PathBuf::from("/env/theme.json")));
        assert_eq!(c.sessions.dirs, [PathBuf::from("/s1"), PathBuf::from("/s2")]);
        assert_eq!(c.state.dir, PathBuf::from("/env/state"));
        assert_eq!(c.log_level(), LevelFilter::Debug);
    }

    #[test]
    fn invalid_environment_values_are_ignored() {
        let mut c = Config::default();
        let env: HashMap<&str, OsString> =
            HashMap::from([("CREMA_LOG", "shouting".into()), ("CREMA_SESSIONS_DIR", "".into())]);
        c.apply_env(|k| env.get(k).cloned());
        assert_eq!(c, Config::default());
    }

    #[test]
    fn no_environment_changes_nothing() {
        let mut c = Config::parse("[users]\nhide = [\"x\"]\n").unwrap();
        let before = c.clone();
        c.apply_env(|_| None);
        assert_eq!(c, before);
    }

    #[test]
    fn load_from_missing_file_gives_defaults() {
        let d = TempDir::new("cfg-missing");
        assert_eq!(Config::load_from(&d.path().join("nope.toml"), false), Config::default());
        assert_eq!(Config::load_from(&d.path().join("nope.toml"), true), Config::default());
    }

    #[test]
    fn load_from_reads_a_valid_file() {
        let d = TempDir::new("cfg-ok");
        let f = d.write("crema.toml", "[users]\nhide = [\"admin\"]\n");
        assert_eq!(Config::load_from(&f, true).users.hide, ["admin"]);
    }

    #[test]
    fn load_from_rejected_file_gives_defaults_not_a_partial_config() {
        let d = TempDir::new("cfg-bad");
        let f = d.write("crema.toml", "[users]\nhide = [\"admin\"]\n[typo]\nx = 1\n");
        assert_eq!(Config::load_from(&f, true), Config::default());
    }

    #[test]
    fn load_from_unreadable_path_gives_defaults() {
        let d = TempDir::new("cfg-dir");
        assert_eq!(Config::load_from(d.path(), true), Config::default()); // a directory, not a file
    }
}
