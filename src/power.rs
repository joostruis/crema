//! Power actions via the init system: `systemctl` on systemd, `loginctl` on elogind (systemd's own
//! `loginctl` has no power verbs). All commands are fixed argv, never a shell.

use std::process::{Command, ExitStatus, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    Sleep,
    Restart,
    Shutdown,
}

impl PowerAction {
    pub const ALL: [PowerAction; 3] = [PowerAction::Sleep, PowerAction::Restart, PowerAction::Shutdown];

    pub fn label(self) -> &'static str {
        match self {
            PowerAction::Sleep => "Sleep",
            PowerAction::Restart => "Restart",
            PowerAction::Shutdown => "Shut down",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            PowerAction::Sleep => "power-sleep",
            PowerAction::Restart => "power-restart",
            PowerAction::Shutdown => "power-shutdown",
        }
    }

    pub fn needs_confirm(self) -> bool {
        self != PowerAction::Sleep
    }

    /// Message id for the button text in the UI catalog.
    pub fn key(self) -> &'static str {
        match self {
            PowerAction::Sleep => "sleep",
            PowerAction::Restart => "restart",
            PowerAction::Shutdown => "shutdown",
        }
    }

    /// Message id for the confirmation text, for actions that need confirming.
    pub fn confirm_key(self) -> Option<&'static str> {
        match self {
            PowerAction::Sleep => None,
            PowerAction::Restart => Some("restart_confirm"),
            PowerAction::Shutdown => Some("shutdown_confirm"),
        }
    }

    fn verb(self) -> &'static str {
        match self {
            PowerAction::Sleep => "suspend",
            PowerAction::Restart => "reboot",
            PowerAction::Shutdown => "poweroff",
        }
    }

    /// Commands for this action, in the order to try them.
    ///
    /// systemd's `loginctl` has no power verbs ("Unknown command verb"), so on a systemd system only
    /// `systemctl` is tried: a second, misleading failure message would only hide the real reason.
    /// elsewhere (elogind, whose `loginctl` does have them) `loginctl` comes first.
    fn candidates(self, systemd: bool) -> Vec<Vec<&'static str>> {
        let verb = self.verb();
        if systemd {
            return vec![vec!["systemctl", verb]];
        }
        let mut c = vec![vec!["loginctl", verb], vec!["systemctl", verb]];
        if self != PowerAction::Sleep {
            c.push(vec![verb]); // plain `reboot` / `poweroff`
        }
        c
    }
}

/// Commands to try, in order. A configured command replaces the defaults entirely.
pub fn plan(action: PowerAction, custom: Option<&[String]>) -> Vec<Vec<String>> {
    plan_for(action, custom, systemd_running())
}

/// systemd is the running init (the same test as `sd_booted()`).
pub fn systemd_running() -> bool {
    std::path::Path::new("/run/systemd/system").is_dir()
}

pub fn plan_for(action: PowerAction, custom: Option<&[String]>, systemd: bool) -> Vec<Vec<String>> {
    match custom {
        Some(argv) => vec![argv.to_vec()],
        None => action
            .candidates(systemd)
            .into_iter()
            .map(|c| c.into_iter().map(String::from).collect())
            .collect(),
    }
}

/// First non-empty line of a command's stderr, cleaned and shortened for the log and the screen.
pub fn first_line(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .map(crate::auth::sanitize)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    line.chars().take(200).collect()
}

fn describe(program: &str, status: &ExitStatus, stderr: &[u8]) -> String {
    let why = first_line(stderr);
    if why.is_empty() {
        format!("{program} failed ({status})")
    } else {
        format!("{program} failed ({status}): {why}")
    }
}

/// Tries each command in turn; the first that succeeds wins. When none does, the error is the reason the
/// first command that actually ran gave (usually the most telling, such as "Interactive authentication
/// required."). A command that is not installed is skipped.
pub fn run_plan(plan: Vec<Vec<String>>) -> Result<(), String> {
    let mut first_failure: Option<String> = None;
    for argv in plan {
        log::info!("power: running {argv:?}");
        match Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null()).output() {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let why = describe(&argv[0], &out.status, &out.stderr);
                log::warn!("power: {why}");
                first_failure.get_or_insert(why);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                log::debug!("power: {} is not installed", argv[0]);
            }
            Err(e) => {
                let why = format!("{}: {e}", argv[0]);
                log::warn!("power: {why}");
                first_failure.get_or_insert(why);
            }
        }
    }
    Err(first_failure.unwrap_or_else(|| "no power command found".to_string()))
}

/// Blocking; call from a background thread.
pub fn run(action: PowerAction, custom: Option<&[String]>) -> Result<(), String> {
    run_plan(plan(action, custom))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_and_labels_are_unique() {
        let ids: HashSet<_> = PowerAction::ALL.iter().map(|a| a.id()).collect();
        let labels: HashSet<_> = PowerAction::ALL.iter().map(|a| a.label()).collect();
        assert_eq!(ids.len(), PowerAction::ALL.len());
        assert_eq!(labels.len(), PowerAction::ALL.len());
    }

    #[test]
    fn only_sleep_skips_confirmation() {
        assert!(!PowerAction::Sleep.needs_confirm());
        assert!(PowerAction::Restart.needs_confirm());
        assert!(PowerAction::Shutdown.needs_confirm());
        for a in PowerAction::ALL {
            assert_eq!(a.needs_confirm(), a.confirm_key().is_some(), "{a:?}");
        }
    }

    #[test]
    fn candidates_always_end_in_the_actions_own_verb() {
        for systemd in [true, false] {
            for a in PowerAction::ALL {
                let c = a.candidates(systemd);
                assert!(c.iter().all(|argv| *argv.last().unwrap() == a.verb()), "{a:?} {systemd}");
            }
        }
    }

    #[test]
    fn on_systemd_only_systemctl_is_tried() {
        for a in PowerAction::ALL {
            let c = a.candidates(true);
            assert_eq!(c.len(), 1, "{a:?}");
            assert_eq!(c[0][0], "systemctl");
        }
    }

    #[test]
    fn elsewhere_logind_comes_first_with_fallbacks() {
        for a in PowerAction::ALL {
            let c = a.candidates(false);
            assert_eq!(c[0][0], "loginctl", "{a:?}");
            assert_eq!(c[1][0], "systemctl", "{a:?}");
        }
    }

    #[test]
    fn bare_fallback_exists_only_where_a_real_binary_exists() {
        assert_eq!(PowerAction::Sleep.candidates(false).len(), 2); // no bare `suspend`
        assert!(PowerAction::Restart.candidates(false).contains(&vec!["reboot"]));
        assert!(PowerAction::Shutdown.candidates(false).contains(&vec!["poweroff"]));
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    #[test]
    fn configured_command_replaces_all_defaults_on_any_system() {
        let custom = vec!["my-shutdown".to_string(), "--now".to_string()];
        assert_eq!(plan_for(PowerAction::Shutdown, Some(&custom), true), vec![custom.clone()]);
        assert_eq!(plan_for(PowerAction::Shutdown, Some(&custom), false), vec![custom]);
    }

    #[test]
    fn systemd_plan_is_just_systemctl() {
        assert_eq!(plan_for(PowerAction::Restart, None, true), vec![vec!["systemctl", "reboot"]]);
        assert_eq!(plan_for(PowerAction::Sleep, None, true), vec![vec!["systemctl", "suspend"]]);
    }

    #[test]
    fn elogind_plan_tries_loginctl_then_systemctl_then_the_bare_binary() {
        let p = plan_for(PowerAction::Restart, None, false);
        assert_eq!(p[0], ["loginctl", "reboot"]);
        assert_eq!(p[1], ["systemctl", "reboot"]);
        assert_eq!(p[2], ["reboot"]);
        assert_eq!(p.len(), 3);
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;

    fn sh(script: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), script.into()]
    }

    #[test]
    fn a_succeeding_command_is_ok() {
        assert_eq!(run_plan(vec![sh("exit 0")]), Ok(()));
    }

    #[test]
    fn a_failure_carries_the_commands_own_reason() {
        let err = run_plan(vec![sh("echo 'Interactive authentication required.' >&2; exit 1")]).unwrap_err();
        assert!(err.contains("Interactive authentication required."), "{err}");
        assert!(err.contains("exit status: 1"), "{err}");
    }

    #[test]
    fn a_silent_failure_still_reports_the_status() {
        let err = run_plan(vec![sh("exit 3")]).unwrap_err();
        assert!(err.contains("exit status: 3") && !err.contains("):"), "{err}");
    }

    #[test]
    fn the_first_commands_reason_is_the_one_reported() {
        let err = run_plan(vec![sh("echo first >&2; exit 1"), sh("echo second >&2; exit 2")]).unwrap_err();
        assert!(err.contains("first") && !err.contains("second"), "{err}");
    }

    #[test]
    fn a_later_command_can_still_succeed() {
        assert_eq!(run_plan(vec![sh("echo no >&2; exit 1"), sh("exit 0")]), Ok(()));
    }

    #[test]
    fn missing_programs_are_skipped_not_reported() {
        let missing = vec!["/nonexistent/crema-test-power".to_string()];
        assert_eq!(run_plan(vec![missing.clone(), sh("exit 0")]), Ok(()));
        assert_eq!(run_plan(vec![missing]).unwrap_err(), "no power command found");
        assert_eq!(run_plan(vec![]).unwrap_err(), "no power command found");
    }

    #[test]
    fn a_failure_after_a_missing_program_is_reported() {
        let missing = vec!["/nonexistent/crema-test-power".to_string()];
        let err = run_plan(vec![missing, sh("echo denied >&2; exit 1")]).unwrap_err();
        assert!(err.contains("denied"), "{err}");
    }

    #[test]
    fn stderr_lines_are_cleaned_and_bounded() {
        assert_eq!(first_line(b"\n  \nAccess denied\nsecond line\n"), "Access denied");
        assert_eq!(first_line(b""), "");
        assert!(!first_line(b"bad \x1b[31mred\x07\n").chars().any(|c| c.is_control()));
        assert_eq!(first_line(&[b'x'; 500]).chars().count(), 200);
        assert!(!first_line(b"caf\xff\xfe broken utf-8\n").is_empty());
    }
}
