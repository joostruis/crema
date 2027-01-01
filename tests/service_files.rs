//! The service files (systemd unit, OpenRC script, greetd config, installer) must agree with each other.

use std::{fs, path::PathBuf, process::Command};

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every value of `key` inside `[section]` of a systemd unit (keys may repeat).
fn unit_values(text: &str, section: &str, key: &str) -> Vec<String> {
    let header = format!("[{section}]");
    let mut inside = false;
    let mut out = vec![];
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            inside = line == header;
            continue;
        }
        if inside {
            if let Some(value) = line.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
                out.push(value.trim().to_string());
            }
        }
    }
    out
}

fn words(values: &[String]) -> Vec<String> {
    values.iter().flat_map(|v| v.split_whitespace().map(String::from)).collect()
}

fn has_placeholder(text: &str) -> bool {
    let mut rest = text;
    while let Some((_, after_open)) = rest.split_once('@') {
        if let Some((token, _)) = after_open.split_once('@') {
            if !token.is_empty() && token.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
                return true;
            }
        }
        rest = after_open;
    }
    false
}

/// The greetd config as the installer writes it.
fn greetd_config() -> toml::Value {
    let filled = read("contrib/greetd/crema-greetd.toml.in")
        .replace("@BINDIR@", "/usr/local/bin")
        .replace("@GREETER_USER@", "greetd");
    assert!(!has_placeholder(&filled), "an unfilled placeholder is left: {filled}");
    toml::from_str(&filled).expect("the greetd config template is valid TOML")
}

fn shell_syntax_ok(rel: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    let out = Command::new("/bin/sh").arg("-n").arg(&path).output().expect("cannot run /bin/sh");
    assert!(out.status.success(), "{rel}: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn the_greetd_config_names_the_session_wrapper_and_a_vt() {
    let cfg = greetd_config();
    assert!(cfg["terminal"]["vt"].is_integer());
    assert_eq!(cfg["general"]["runfile"].as_str(), Some("/run/crema-greetd.run"));
    assert_eq!(cfg["default_session"]["command"].as_str(), Some("/usr/local/bin/crema-greeter-session"));
    assert_eq!(cfg["default_session"]["user"].as_str(), Some("greetd"));
    let wrapper = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("contrib/crema-greeter-session");
    assert!(wrapper.is_file(), "the command in the config must exist in the repository");
}

#[test]
fn the_systemd_unit_runs_greetd_with_crema_s_config() {
    let unit = read("contrib/systemd/crema.service");
    assert_eq!(unit_values(&unit, "Service", "ExecStart"), ["greetd --config /etc/crema/greetd.toml"]);
    assert_eq!(unit_values(&unit, "Service", "Restart"), ["always"]);
    assert_eq!(unit_values(&unit, "Service", "Type"), ["idle"]);
    assert_eq!(unit_values(&unit, "Install", "Alias"), ["display-manager.service"]);
    assert_eq!(unit_values(&unit, "Unit", "StartLimitBurst"), ["5"]);
}

#[test]
fn the_systemd_unit_gives_way_to_greetd_and_the_getty_on_the_greeters_vt() {
    let unit = read("contrib/systemd/crema.service");
    let vt = greetd_config()["terminal"]["vt"].as_integer().unwrap();
    let getty = format!("getty@tty{vt}.service");
    let conflicts = words(&unit_values(&unit, "Unit", "Conflicts"));
    assert!(conflicts.contains(&"greetd.service".to_string()), "{conflicts:?}");
    assert!(conflicts.contains(&getty), "{conflicts:?}");
    assert!(words(&unit_values(&unit, "Unit", "After")).contains(&getty));
}

#[test]
fn the_openrc_script_is_valid_and_matches_the_unit() {
    shell_syntax_ok("contrib/openrc/crema.initd");
    shell_syntax_ok("contrib/openrc/crema.confd");
    let script = read("contrib/openrc/crema.initd");
    assert!(script.starts_with("#!/sbin/openrc-run\n"));
    assert!(script.contains(r#"crema_config="${crema_config:-/etc/crema/greetd.toml}""#));
    assert!(script.contains(r#"command_args="--config ${crema_config}""#));
    assert!(script.contains("supervisor=supervise-daemon"));
    assert!(script.contains("respawn_max=5") && script.contains("respawn_period=30"));
    assert!(script.contains("depend()") && script.contains("start_pre()"));
}

#[test]
fn the_openrc_settings_file_only_has_commented_defaults() {
    // Shipping active settings would override the script's defaults on every upgrade.
    let confd = read("contrib/openrc/crema.confd");
    let active: Vec<&str> =
        confd.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    assert!(active.is_empty(), "{active:?}");
}

#[test]
fn the_installer_writes_the_files_where_the_services_read_them() {
    shell_syntax_ok("contrib/dev-install.sh");
    let installer = read("contrib/dev-install.sh");
    for needle in [
        "/etc/crema/greetd.toml",
        "etc/systemd/system/crema.service",
        "etc/init.d/crema",
        "etc/conf.d/crema",
        "crema-greetd.toml.in",
        "--with-service",
    ] {
        assert!(installer.contains(needle), "dev-install.sh never mentions {needle}");
    }
}

#[test]
fn every_service_file_points_at_the_same_greetd_config() {
    let path = "/etc/crema/greetd.toml";
    for rel in ["contrib/systemd/crema.service", "contrib/openrc/crema.initd", "contrib/dev-install.sh"] {
        assert!(read(rel).contains(path), "{rel} does not mention {path}");
    }
}
