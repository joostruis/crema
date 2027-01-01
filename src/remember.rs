//! Remembers the last user and each user's last session.
//! Best effort: if the state dir is not writable we just don't remember.

use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

#[derive(Default, Serialize, Deserialize)]
pub struct Remembered {
    pub last_user: Option<String>,
    #[serde(default)]
    pub sessions: HashMap<String, String>,
}

impl Remembered {
    pub fn load_from(dir: &Path) -> Self {
        fs::read_to_string(dir.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Best effort: failure is logged, never fatal.
    pub fn save(&self, dir: &Path) {
        if let Err(e) = self.save_to(dir) {
            log::warn!("could not save state in {}: {e}", dir.display());
        }
    }

    /// Writes atomically (temp file + rename).
    pub fn save_to(&self, dir: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join("state.json.tmp");
        // The file names accounts, so keep it private to the greeter user.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        fs::rename(tmp, dir.join("state.json"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn round_trip() {
        let d = TempDir::new("remember");
        let mut r = Remembered::default();
        r.last_user = Some("joost".into());
        r.sessions.insert("joost".into(), "plasma".into());
        r.sessions.insert("anna".into(), "sway".into());
        r.save_to(d.path()).unwrap();

        let loaded = Remembered::load_from(d.path());
        assert_eq!(loaded.last_user.as_deref(), Some("joost"));
        assert_eq!(loaded.sessions.get("joost").map(String::as_str), Some("plasma"));
        assert_eq!(loaded.sessions.get("anna").map(String::as_str), Some("sway"));
    }

    #[test]
    fn missing_or_corrupt_state_gives_defaults() {
        let d = TempDir::new("remember-bad");
        assert!(Remembered::load_from(d.path()).last_user.is_none());
        d.write("state.json", "{ this is not json");
        let r = Remembered::load_from(d.path());
        assert!(r.last_user.is_none() && r.sessions.is_empty());
    }

    #[test]
    fn old_state_without_sessions_key_still_loads() {
        let d = TempDir::new("remember-old");
        d.write("state.json", r#"{"last_user":"joost"}"#);
        let r = Remembered::load_from(d.path());
        assert_eq!(r.last_user.as_deref(), Some("joost"));
        assert!(r.sessions.is_empty());
    }

    #[test]
    fn save_creates_directory_and_leaves_no_temp_file() {
        let d = TempDir::new("remember-mkdir");
        let nested = d.path().join("a/b");
        Remembered::default().save_to(&nested).unwrap();
        assert!(nested.join("state.json").is_file());
        assert!(!nested.join("state.json.tmp").exists());
    }

    #[test]
    fn the_state_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new("remember-mode");
        Remembered::default().save_to(d.path()).unwrap();
        let mode = fs::metadata(d.path().join("state.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn save_overwrites_previous_state() {
        let d = TempDir::new("remember-overwrite");
        let mut r = Remembered::default();
        r.last_user = Some("first".into());
        r.save_to(d.path()).unwrap();
        r.last_user = Some("second".into());
        r.save_to(d.path()).unwrap();
        assert_eq!(Remembered::load_from(d.path()).last_user.as_deref(), Some("second"));
    }

    #[test]
    fn unwritable_location_is_an_error_not_a_panic() {
        let d = TempDir::new("remember-fail");
        let file = d.write("not-a-dir", "x");
        assert!(Remembered::default().save_to(&file.join("sub")).is_err());
    }
}
