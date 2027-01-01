//! Autologin through greetd's `[initial_session]`.
//!
//! greetd starts the initial session once per boot (a runfile records that it did), as the named user and
//! WITHOUT authentication, instead of the greeter. When that session ends, the greeter appears. Crema keeps its
//! block between two marker lines in /etc/crema/greetd.toml, so it can be replaced or removed without touching
//! anything else in the file.
//!
//! greetd hands the `command` string to the user's shell, so it is built with proper quoting (see `shell`). An
//! initial session cannot be given environment variables any other way, so the session's own environment
//! (`XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP`) travels in front of the command through `env`.

use crate::{sessions::SessionEntry, shell};
use std::fmt;

pub const BEGIN: &str = "# BEGIN crema autologin (managed by crema-autologin, do not edit)";
pub const END: &str = "# END crema autologin";

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// An `[initial_session]` that Crema did not write is already in the file.
    ForeignInitialSession,
    /// A BEGIN marker without an END marker, or the other way round.
    BrokenBlock,
    /// The text is not valid TOML.
    InvalidToml(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ForeignInitialSession => write!(
                f,
                "the file already has an [initial_session] that crema-autologin did not write: remove it by hand first"
            ),
            Error::BrokenBlock => write!(
                f,
                "the crema autologin markers are unbalanced (one of BEGIN/END is missing): fix or remove them by hand"
            ),
            Error::InvalidToml(why) => write!(f, "the file is not valid TOML: {why}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Disabled,
    /// Written by crema-autologin.
    Enabled { user: String, command: String },
    /// An `[initial_session]` somebody wrote by hand.
    Foreign { user: String, command: String },
}

/// The shell command greetd runs for `session`: its environment, then its command, every word quoted.
pub fn session_command(session: &SessionEntry) -> String {
    let mut words: Vec<&str> = vec![];
    if !session.env.is_empty() {
        words.push("env");
        words.extend(session.env.iter().map(String::as_str));
    }
    words.extend(session.cmd.iter().map(String::as_str));
    shell::join(&words)
}

/// A TOML basic string.
fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn block(user: &str, command: &str) -> String {
    format!(
        "{BEGIN}\n[initial_session]\ncommand = {}\nuser = {}\n{END}\n",
        toml_string(command),
        toml_string(user)
    )
}

/// The text without Crema's block, and whether there was one.
fn strip_block(text: &str) -> Result<(String, bool), Error> {
    let mut kept: Vec<&str> = vec![];
    let (mut inside, mut found) = (false, false);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == BEGIN {
            if inside {
                return Err(Error::BrokenBlock);
            }
            inside = true;
            found = true;
        } else if trimmed == END {
            if !inside {
                return Err(Error::BrokenBlock);
            }
            inside = false;
        } else if !inside {
            kept.push(line);
        }
    }
    if inside {
        return Err(Error::BrokenBlock);
    }
    Ok((kept.join("\n"), found))
}

/// Trailing whitespace trimmed, one final newline (or nothing for an empty text).
fn tidy(text: &str) -> String {
    let t = text.trim_end();
    if t.is_empty() { String::new() } else { format!("{t}\n") }
}

fn parse(text: &str) -> Result<toml::Value, Error> {
    toml::from_str::<toml::Value>(text).map_err(|e| Error::InvalidToml(e.to_string()))
}

/// The file with autologin enabled for `user`, running `command`. Replaces Crema's own earlier block; refuses
/// to touch an `[initial_session]` somebody else wrote.
pub fn enable(text: &str, user: &str, command: &str) -> Result<String, Error> {
    let (rest, _) = strip_block(text)?;
    if parse(&rest)?.get("initial_session").is_some() {
        return Err(Error::ForeignInitialSession);
    }
    let mut out = tidy(&rest);
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&block(user, command));
    Ok(out)
}

/// The file without Crema's block (unchanged when there was none), and whether a block was removed.
pub fn disable(text: &str) -> Result<(String, bool), Error> {
    let (rest, found) = strip_block(text)?;
    Ok((if found { tidy(&rest) } else { text.to_string() }, found))
}

pub fn status(text: &str) -> Result<Status, Error> {
    let (_, found) = strip_block(text)?;
    let value = parse(text)?;
    let Some(initial) = value.get("initial_session") else {
        return Ok(Status::Disabled);
    };
    let field = |key: &str| initial.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (user, command) = (field("user"), field("command"));
    Ok(if found { Status::Enabled { user, command } } else { Status::Foreign { user, command } })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREETD: &str = "\
[terminal]
vt = 7

[default_session]
command = \"/usr/local/bin/crema-greeter-session\"
user = \"greetd\"
";

    fn session(cmd: &[&str], env: &[&str]) -> SessionEntry {
        SessionEntry {
            id: "x".into(),
            name: "X".into(),
            cmd: cmd.iter().map(|s| s.to_string()).collect(),
            env: env.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn value(text: &str) -> toml::Value {
        toml::from_str(text).expect("valid TOML")
    }

    #[test]
    fn a_wayland_session_command_carries_its_environment() {
        let s = session(&["cosmic-session"], &["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=COSMIC"]);
        assert_eq!(
            session_command(&s),
            "env XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=COSMIC cosmic-session"
        );
    }

    #[test]
    fn an_x11_session_command_runs_through_the_wrapper() {
        let s = session(&["/usr/local/bin/crema-x11-session", "startxfce4"], &["XDG_SESSION_TYPE=x11"]);
        assert_eq!(
            session_command(&s),
            "env XDG_SESSION_TYPE=x11 /usr/local/bin/crema-x11-session startxfce4"
        );
    }

    #[test]
    fn words_that_need_quoting_are_quoted() {
        let s = session(&["/opt/My App/run", "--name", "it's"], &["A=b c"]);
        assert_eq!(session_command(&s), r"env 'A=b c' '/opt/My App/run' --name 'it'\''s'");
    }

    #[test]
    fn without_an_environment_there_is_no_env() {
        assert_eq!(session_command(&session(&["sway"], &[])), "sway");
    }

    #[test]
    fn enabling_adds_a_valid_block_and_keeps_everything_else() {
        let out = enable(GREETD, "mocaccino", "env XDG_SESSION_TYPE=x11 wrap xfce").unwrap();
        let v = value(&out);
        assert_eq!(v["initial_session"]["user"].as_str(), Some("mocaccino"));
        assert_eq!(v["initial_session"]["command"].as_str(), Some("env XDG_SESSION_TYPE=x11 wrap xfce"));
        assert_eq!(v["terminal"]["vt"].as_integer(), Some(7));
        assert_eq!(v["default_session"]["user"].as_str(), Some("greetd"));
        assert!(out.starts_with(GREETD), "the original text is untouched, the block is appended");
        assert!(out.contains(BEGIN) && out.contains(END));
    }

    #[test]
    fn enabling_twice_replaces_the_block_and_is_idempotent() {
        let once = enable(GREETD, "a", "cmd-a").unwrap();
        assert_eq!(enable(&once, "a", "cmd-a").unwrap(), once);
        let twice = enable(&once, "b", "cmd-b").unwrap();
        assert_eq!(twice.matches(BEGIN).count(), 1);
        assert_eq!(twice, enable(GREETD, "b", "cmd-b").unwrap());
    }

    #[test]
    fn disabling_restores_the_original_text_exactly() {
        let enabled = enable(GREETD, "mocaccino", "cmd").unwrap();
        assert_eq!(disable(&enabled).unwrap(), (GREETD.to_string(), true));
    }

    #[test]
    fn disabling_without_a_block_changes_nothing() {
        assert_eq!(disable(GREETD).unwrap(), (GREETD.to_string(), false));
    }

    #[test]
    fn a_hand_written_initial_session_is_never_touched() {
        let foreign = format!("{GREETD}\n[initial_session]\ncommand = \"sway\"\nuser = \"me\"\n");
        assert_eq!(enable(&foreign, "x", "y"), Err(Error::ForeignInitialSession));
        assert_eq!(disable(&foreign).unwrap(), (foreign.clone(), false));
        assert_eq!(
            status(&foreign).unwrap(),
            Status::Foreign { user: "me".into(), command: "sway".into() }
        );
    }

    #[test]
    fn status_reports_off_and_on() {
        assert_eq!(status(GREETD).unwrap(), Status::Disabled);
        let on = enable(GREETD, "mocaccino", "cmd").unwrap();
        assert_eq!(
            status(&on).unwrap(),
            Status::Enabled { user: "mocaccino".into(), command: "cmd".into() }
        );
    }

    #[test]
    fn unbalanced_markers_are_refused() {
        let broken = format!("{GREETD}\n{BEGIN}\n[initial_session]\n");
        assert_eq!(enable(&broken, "x", "y"), Err(Error::BrokenBlock));
        assert_eq!(disable(&broken), Err(Error::BrokenBlock));
        assert_eq!(disable(&format!("{GREETD}\n{END}\n")), Err(Error::BrokenBlock));
    }

    #[test]
    fn invalid_toml_is_reported_not_overwritten() {
        assert!(matches!(enable("this is [not toml", "x", "y"), Err(Error::InvalidToml(_))));
    }

    #[test]
    fn awkward_characters_survive_the_trip_through_toml() {
        let command = "env A=\"q\" 'it'\\''s' back\\slash\ttab ünï";
        let out = enable(GREETD, "us\"er", command).unwrap();
        let v = value(&out);
        assert_eq!(v["initial_session"]["command"].as_str(), Some(command));
        assert_eq!(v["initial_session"]["user"].as_str(), Some("us\"er"));
    }

    #[test]
    fn an_empty_file_gets_just_the_block() {
        let out = enable("", "u", "c").unwrap();
        assert!(out.starts_with(BEGIN));
        assert_eq!(value(&out)["initial_session"]["user"].as_str(), Some("u"));
        assert_eq!(disable(&out).unwrap().0, "");
    }
}
