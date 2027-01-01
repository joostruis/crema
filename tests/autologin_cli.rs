//! Runs the real crema-autologin binary against temporary files.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("crema-autologin-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        Dir(p)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GREETD: &str = "\
[general]
runfile = \"/run/crema-greetd.run\"

[terminal]
vt = 7

[default_session]
command = \"/usr/local/bin/crema-greeter-session\"
user = \"greetd\"
";

const WRAPPER: &str = "/usr/local/bin/crema-x11-session";

/// A temporary world: session directories, a crema.toml, and a greetd.toml to edit.
struct World {
    dir: Dir,
    greetd: PathBuf,
    config: PathBuf,
}

impl World {
    fn new(tag: &str) -> World {
        Self::with_config(tag, "")
    }

    fn with_config(tag: &str, sessions_extra: &str) -> World {
        let dir = Dir::new(tag);
        dir.write("wayland/cosmic.desktop", "[Desktop Entry]\nName=COSMIC\nExec=cosmic-session\nDesktopNames=COSMIC\n");
        dir.write("wayland/plasma.desktop", "[Desktop Entry]\nName=Plasma\nExec=startplasma-wayland\nDesktopNames=KDE\n");
        dir.write("x11/xfce.desktop", "[Desktop Entry]\nName=Xfce Session\nExec=startxfce4\nDesktopNames=XFCE\n");
        dir.write("x11/odd.desktop", "[Desktop Entry]\nName=Odd\nExec=\"/opt/My App/run\" --x\n");
        let config = dir.write(
            "crema.toml",
            &format!("[sessions]\nx11_wrapper = \"{WRAPPER}\"\n{sessions_extra}"),
        );
        let greetd = dir.write("greetd.toml", GREETD);
        World { dir, greetd, config }
    }

    fn file(&self) -> &str {
        self.greetd.to_str().unwrap()
    }

    fn text(&self) -> String {
        fs::read_to_string(&self.greetd).unwrap()
    }

    /// Runs `crema-autologin <args>`; returns (exit code, stdout, stderr).
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_crema-autologin"))
            .args(args)
            .env("CREMA_CONFIG", &self.config)
            .env("CREMA_SESSIONS_DIR", self.dir.0.join("wayland"))
            .env("CREMA_XSESSIONS_DIR", self.dir.0.join("x11"))
            .output()
            .expect("cannot run crema-autologin");
        (
            out.status.code().expect("killed by a signal"),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn enable(&self, user: &str, session: &str) -> (i32, String, String) {
        self.run(&["enable", "--user", user, "--session", session, "--file", self.file(), "--no-check"])
    }
}

fn parsed(text: &str) -> toml::Value {
    toml::from_str(text).expect("the file stays valid TOML")
}

#[test]
fn enabling_a_wayland_session_writes_a_valid_block() {
    let w = World::new("wayland");
    let (code, stdout, stderr) = w.enable("mocaccino", "cosmic");
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("autologin enabled") && stdout.contains("user mocaccino"), "{stdout}");

    let v = parsed(&w.text());
    assert_eq!(v["initial_session"]["user"].as_str(), Some("mocaccino"));
    assert_eq!(
        v["initial_session"]["command"].as_str(),
        Some("env XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=COSMIC cosmic-session")
    );
    assert_eq!(v["default_session"]["user"].as_str(), Some("greetd"), "the rest of the file is untouched");
    assert_eq!(v["general"]["runfile"].as_str(), Some("/run/crema-greetd.run"));
}

#[test]
fn enabling_an_x11_session_runs_it_through_the_wrapper() {
    let w = World::new("x11");
    let (code, _, stderr) = w.enable("mocaccino", "xfce");
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        parsed(&w.text())["initial_session"]["command"].as_str(),
        Some(format!("env XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=XFCE {WRAPPER} startxfce4").as_str())
    );
}

#[test]
fn an_x11_id_works_with_or_without_its_prefix() {
    let w = World::new("prefix");
    assert_eq!(w.enable("u", "x11:xfce").0, 0);
    let with = w.text();
    assert_eq!(w.enable("u", "xfce").0, 0);
    assert_eq!(w.text(), with);
}

#[test]
fn quoting_keeps_awkward_session_commands_in_one_piece() {
    let w = World::new("quote");
    assert_eq!(w.enable("u", "odd").0, 0);
    assert_eq!(
        parsed(&w.text())["initial_session"]["command"].as_str(),
        Some(format!("env XDG_SESSION_TYPE=x11 {WRAPPER} '/opt/My App/run' --x").as_str())
    );
}

#[test]
fn enabling_twice_leaves_exactly_one_block() {
    let w = World::new("twice");
    w.enable("a", "cosmic");
    w.enable("b", "plasma");
    let text = w.text();
    assert_eq!(text.matches("[initial_session]").count(), 1);
    assert_eq!(parsed(&text)["initial_session"]["user"].as_str(), Some("b"));
}

#[test]
fn disabling_restores_the_original_file_exactly() {
    let w = World::new("disable");
    w.enable("mocaccino", "cosmic");
    assert_ne!(w.text(), GREETD);
    let (code, stdout, _) = w.run(&["disable", "--file", w.file()]);
    assert_eq!(code, 0);
    assert!(stdout.contains("autologin disabled"), "{stdout}");
    assert_eq!(w.text(), GREETD);
    // and a second time is harmless
    let (code, stdout, _) = w.run(&["disable", "--file", w.file()]);
    assert_eq!(code, 0);
    assert!(stdout.contains("nothing to do"), "{stdout}");
}

#[test]
fn status_exits_1_when_off_and_0_when_on() {
    let w = World::new("status");
    let (code, stdout, _) = w.run(&["status", "--file", w.file()]);
    assert_eq!((code, stdout.contains("off")), (1, true), "{stdout}");
    w.enable("mocaccino", "cosmic");
    let (code, stdout, _) = w.run(&["status", "--file", w.file()]);
    assert_eq!(code, 0);
    assert!(stdout.contains("on, user mocaccino"), "{stdout}");
}

#[test]
fn a_hand_written_initial_session_is_refused_and_left_alone() {
    let w = World::new("foreign");
    let foreign = format!("{GREETD}\n[initial_session]\ncommand = \"sway\"\nuser = \"me\"\n");
    fs::write(&w.greetd, &foreign).unwrap();
    let (code, _, stderr) = w.enable("mocaccino", "cosmic");
    assert_eq!(code, 2);
    assert!(stderr.contains("initial_session"), "{stderr}");
    assert_eq!(w.text(), foreign);

    let (code, stdout, _) = w.run(&["disable", "--file", w.file()]);
    assert_eq!(code, 0);
    assert!(stdout.contains("written by hand"), "{stdout}");
    assert_eq!(w.text(), foreign);
}

#[test]
fn an_unknown_session_lists_what_is_available() {
    let w = World::new("unknown");
    let (code, _, stderr) = w.enable("mocaccino", "nope");
    assert_eq!(code, 2);
    assert!(stderr.contains("available:") && stderr.contains("cosmic") && stderr.contains("x11:xfce"), "{stderr}");
    assert_eq!(w.text(), GREETD);
}

#[test]
fn without_a_session_the_configured_default_is_used() {
    let w = World::with_config("default", "default = \"xfce\"\n");
    let (code, stdout, stderr) = w.run(&["enable", "--user", "u", "--file", w.file(), "--no-check"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("x11:xfce"), "{stdout}");
}

#[test]
fn without_a_session_or_a_default_the_first_session_is_used() {
    let w = World::new("first");
    let (code, stdout, _) = w.run(&["enable", "--user", "u", "--file", w.file(), "--no-check"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("session cosmic"), "{stdout}"); // COSMIC sorts first by name
}

#[test]
fn root_is_refused_even_with_no_check() {
    let w = World::new("root");
    let (code, _, stderr) = w.enable("root", "cosmic");
    assert_eq!(code, 2);
    assert!(stderr.contains("root"), "{stderr}");
    assert_eq!(w.text(), GREETD);
}

#[test]
fn a_user_that_does_not_exist_is_refused_unless_told_otherwise() {
    let w = World::new("nouser");
    let (code, _, stderr) =
        w.run(&["enable", "--user", "no-such-user-crema-test", "--session", "cosmic", "--file", w.file()]);
    assert_eq!(code, 2);
    assert!(stderr.contains("no user"), "{stderr}");
    assert_eq!(w.text(), GREETD);
}

#[test]
fn the_files_permissions_survive_and_no_temp_file_is_left() {
    let w = World::new("mode");
    fs::set_permissions(&w.greetd, fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(w.enable("u", "cosmic").0, 0);
    assert_eq!(fs::metadata(&w.greetd).unwrap().permissions().mode() & 0o777, 0o640);
    let leftovers: Vec<_> = fs::read_dir(w.greetd.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("crema-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn a_missing_file_points_at_the_installer() {
    let w = World::new("nofile");
    let (code, _, stderr) =
        w.run(&["enable", "--user", "u", "--session", "cosmic", "--file", "/nonexistent/greetd.toml", "--no-check"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("cannot read") && stderr.contains("--with-service"), "{stderr}");
}

#[test]
fn the_equals_form_of_options_works() {
    let w = World::new("equals");
    let file = format!("--file={}", w.file());
    let (code, _, stderr) = w.run(&["enable", "--user=mocaccino", "--session=cosmic", &file, "--no-check"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(parsed(&w.text())["initial_session"]["user"].as_str(), Some("mocaccino"));
}

#[test]
fn usage_errors_exit_2_and_help_exits_0() {
    let w = World::new("usage");
    for args in [&[][..], &["frobnicate"], &["enable"], &["enable", "--user"], &["enable", "--bogus"]] {
        let (code, _, stderr) = w.run(args);
        assert_eq!(code, 2, "{args:?}: {stderr}");
    }
    let (code, stdout, _) = w.run(&["--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("usage: crema-autologin"), "{stdout}");
}
