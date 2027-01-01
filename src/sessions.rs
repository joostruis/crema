//! Wayland and X11 session discovery from freedesktop .desktop files.
//! `Exec` is split into words by Crema itself (never by a shell). greetd later runs the words through the user's
//! shell, which is why the greetd adapter quotes each one (see `shell`).

use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub id: String,
    pub name: String,
    pub cmd: Vec<String>,
    pub env: Vec<String>,
}

/// Id prefix of X11 sessions. Wayland sessions keep their plain id, so state remembered by older versions
/// still matches, and a Wayland and an X11 session may share a file name (`gnome.desktop`).
pub const X11_PREFIX: &str = "x11:";

/// The program that starts an X server for an X11 session (greetd has no X support of its own).
pub const X11_WRAPPER_NAME: &str = "crema-x11-session";

impl SessionEntry {
    pub fn is_x11(&self) -> bool {
        self.id.starts_with(X11_PREFIX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Wayland,
    X11,
}

/// Where the X11 wrapper is: the configured path, else next to the running executable, else by name (found
/// through PATH when the session starts).
pub fn x11_wrapper(
    configured: Option<&Path>,
    exe_dir: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> String {
    if let Some(path) = configured {
        return path.to_string_lossy().into_owned();
    }
    if let Some(dir) = exe_dir {
        let beside = dir.join(X11_WRAPPER_NAME);
        if exists(&beside) {
            return beside.to_string_lossy().into_owned();
        }
    }
    X11_WRAPPER_NAME.to_string()
}

pub struct Sources<'a> {
    pub wayland_dirs: &'a [PathBuf],
    pub x11_dirs: &'a [PathBuf],
    /// From `Locale::name_keys`, most specific first.
    pub name_keys: &'a [String],
    pub x11_wrapper: &'a str,
}

/// The sessions found, plus aliases: sessions that are the same as another one, such as a `default.desktop`
/// symlink, are folded into it and remembered here as `(alias id, kept id)`.
#[derive(Clone, Debug, Default)]
pub struct Discovery {
    pub sessions: Vec<SessionEntry>,
    pub aliases: Vec<(String, String)>,
}

fn is_alias_name(id: &str) -> bool {
    id.strip_prefix(X11_PREFIX).unwrap_or(id) == "default"
}

/// When a Wayland and an X11 session have the same name, say which is which ("GNOME (Wayland)", "GNOME (X11)").
fn disambiguate_names(sessions: &mut [SessionEntry]) {
    let mut kinds: std::collections::HashMap<String, (bool, bool)> = Default::default();
    for s in sessions.iter() {
        let entry = kinds.entry(s.name.to_lowercase()).or_default();
        if s.is_x11() {
            entry.1 = true;
        } else {
            entry.0 = true;
        }
    }
    for s in sessions.iter_mut() {
        if kinds.get(&s.name.to_lowercase()) == Some(&(true, true)) {
            s.name = format!("{} ({})", s.name, if s.is_x11() { "X11" } else { "Wayland" });
        }
    }
}

impl Discovery {
    /// Sorted by name; a real session sorts before its alias, and identical sessions are folded together.
    pub fn from_entries(mut all: Vec<SessionEntry>) -> Discovery {
        all.sort_by_key(|s| (s.name.to_lowercase(), is_alias_name(&s.id), s.id.clone()));
        let mut sessions: Vec<SessionEntry> = vec![];
        let mut aliases = vec![];
        for s in all {
            match sessions.iter().find(|k| k.name == s.name && k.cmd == s.cmd && k.env == s.env) {
                Some(kept) => aliases.push((s.id, kept.id.clone())),
                None => sessions.push(s),
            }
        }
        disambiguate_names(&mut sessions);
        Discovery { sessions, aliases }
    }

    /// The id exactly as stored (an alias counts): what remembered state holds.
    pub fn find_exact(&self, id: &str) -> Option<usize> {
        let by_id = |id: &str| self.sessions.iter().position(|s| s.id == id);
        by_id(id).or_else(|| {
            self.aliases.iter().find(|(alias, _)| alias == id).and_then(|(_, kept)| by_id(kept))
        })
    }

    /// An id as a person or a script writes it: `xfce` finds the X11 session `x11:xfce` when there is no Wayland
    /// `xfce`, and `default` finds whatever a `default.desktop` alias points to.
    pub fn find(&self, wanted: &str) -> Option<usize> {
        self.find_exact(wanted).or_else(|| self.find_exact(&format!("{X11_PREFIX}{wanted}"))).or_else(|| {
            let by_id = |id: &str| self.sessions.iter().position(|s| s.id == id);
            self.aliases
                .iter()
                .find(|(alias, _)| alias.strip_prefix(X11_PREFIX) == Some(wanted))
                .and_then(|(_, kept)| by_id(kept))
        })
    }

    /// The session to preselect: the remembered one (exact id), else the configured default (as written by a
    /// person), else the first.
    pub fn initial_index(&self, remembered: Option<&str>, default: Option<&str>) -> usize {
        remembered
            .and_then(|r| self.find_exact(r))
            .or_else(|| default.and_then(|d| self.find(d)))
            .unwrap_or(0)
    }
}

fn scan(
    dirs: &[PathBuf],
    kind: Kind,
    name_keys: &[String],
    x11_wrapper: &str,
    out: &mut Vec<SessionEntry>,
) {
    for dir in dirs {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(raw) = path.file_stem().and_then(|s| s.to_str()).map(String::from) else {
                continue;
            };
            let id = match kind {
                Kind::Wayland => raw.clone(),
                Kind::X11 => format!("{X11_PREFIX}{raw}"),
            };
            // Earlier directories win for the same id.
            if out.iter().any(|s| s.id == id) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            match parse_kind(&raw, &text, name_keys, kind, x11_wrapper) {
                Some(s) => out.push(s),
                None => log::debug!("skipping session {}", path.display()),
            }
        }
    }
}

pub fn discover_all(src: &Sources) -> Discovery {
    let mut all = vec![];
    scan(src.wayland_dirs, Kind::Wayland, src.name_keys, "", &mut all);
    scan(src.x11_dirs, Kind::X11, src.name_keys, src.x11_wrapper, &mut all);
    Discovery::from_entries(all)
}

/// Wayland sessions only. Earlier directories win for the same id. Sorted by name, case-insensitively.
pub fn discover_in(dirs: &[PathBuf]) -> Vec<SessionEntry> {
    discover_in_localized(dirs, &[])
}

/// Like `discover_in`, preferring `Name[xx]` entries. `name_keys` come from `Locale::name_keys`.
pub fn discover_in_localized(dirs: &[PathBuf], name_keys: &[String]) -> Vec<SessionEntry> {
    let mut out = vec![];
    scan(dirs, Kind::Wayland, name_keys, "", &mut out);
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// Plain-name parsing; only the tests need this shortcut.
#[cfg(test)]
fn parse(id: &str, text: &str) -> Option<SessionEntry> {
    parse_localized(id, text, &[])
}

fn parse_localized(id: &str, text: &str, name_keys: &[String]) -> Option<SessionEntry> {
    parse_kind(id, text, name_keys, Kind::Wayland, "")
}

/// `raw_id` is the file name without `.desktop`; X11 sessions get the `x11:` prefix and the wrapper in front
/// of their command.
fn parse_kind(
    raw_id: &str,
    text: &str,
    name_keys: &[String],
    kind: Kind,
    x11_wrapper: &str,
) -> Option<SessionEntry> {
    let (mut in_entry, mut hidden) = (false, false);
    let (mut name, mut exec, mut try_exec, mut desktop_names) = (None, None, None, None);
    let mut localized: Vec<(String, String)> = vec![];

    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "Name" => name = Some(v.to_string()),
            key if key.starts_with("Name[") && key.ends_with(']') => {
                localized.push((key[5..key.len() - 1].to_string(), v.to_string()));
            }
            "Exec" => exec = Some(v.to_string()),
            "TryExec" => try_exec = Some(v.to_string()),
            "DesktopNames" => desktop_names = Some(v.to_string()),
            "Hidden" | "NoDisplay" if v == "true" => hidden = true,
            _ => {}
        }
    }

    // The most specific localized name wins (name_keys is ordered most specific first).
    let name = name_keys
        .iter()
        .find_map(|k| localized.iter().find(|(lk, _)| lk == k).map(|(_, v)| v.clone()))
        .or(name);

    if hidden {
        return None;
    }
    if let Some(t) = try_exec {
        if !exists(&t) {
            return None;
        }
    }
    let cmd = split_exec(&exec?);
    if cmd.is_empty() {
        return None;
    }

    let (id, cmd, session_type) = match kind {
        Kind::Wayland => (raw_id.to_string(), cmd, "wayland"),
        Kind::X11 => {
            let mut full = vec![x11_wrapper.to_string()];
            full.extend(cmd);
            (format!("{X11_PREFIX}{raw_id}"), full, "x11")
        }
    };
    let mut env = vec![format!("XDG_SESSION_TYPE={session_type}")];
    if let Some(d) = desktop_names {
        let joined: Vec<&str> = d.split(';').filter(|s| !s.is_empty()).collect();
        if !joined.is_empty() {
            env.push(format!("XDG_CURRENT_DESKTOP={}", joined.join(":")));
        }
    }

    Some(SessionEntry { id, name: name.unwrap_or_else(|| raw_id.to_string()), cmd, env })
}

fn exists(prog: &str) -> bool {
    if prog.contains('/') {
        return Path::new(prog).exists();
    }
    env::var_os("PATH")
        .map(|p| env::split_paths(&p).any(|d| d.join(prog).exists()))
        .unwrap_or(false)
}

/// Desktop Entry Exec splitting: whitespace-separated, double quotes group and
/// allow backslash escapes, `%%` is a literal percent, other `%x` field codes are dropped.
fn split_exec(exec: &str) -> Vec<String> {
    let mut args = vec![];
    let mut cur = String::new();
    let (mut in_quote, mut has_token) = (false, false);
    let mut chars = exec.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                in_quote = !in_quote;
                has_token = true;
            }
            '\\' if in_quote => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '%' => match chars.next() {
                Some('%') => {
                    cur.push('%');
                    has_token = true;
                }
                _ => {} // field code, dropped
            },
            c if c.is_whitespace() && !in_quote => {
                if has_token && !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
                cur.clear();
                has_token = false;
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const PLASMA: &str =
        "[Desktop Entry]\nName=Plasma (Wayland)\nExec=startplasma-wayland\nDesktopNames=KDE\n";

    // ---- Exec splitting ----

    #[test]
    fn exec_plain_and_arguments() {
        assert_eq!(split_exec("/usr/bin/startplasma-wayland"), ["/usr/bin/startplasma-wayland"]);
        assert_eq!(split_exec("env FOO=bar niri-session"), ["env", "FOO=bar", "niri-session"]);
    }

    #[test]
    fn exec_quotes_group_whitespace() {
        assert_eq!(
            split_exec(r#""/opt/My App/run" --flag "a b""#),
            ["/opt/My App/run", "--flag", "a b"]
        );
    }

    #[test]
    fn exec_backslash_escape_inside_quotes() {
        assert_eq!(split_exec(r#""a\"b" c"#), [r#"a"b"#, "c"]);
    }

    #[test]
    fn exec_percent_literal_and_field_codes() {
        assert_eq!(split_exec("prog 100%%"), ["prog", "100%"]);
        assert_eq!(split_exec("prog %U %f --x=%k"), ["prog", "--x="]);
    }

    #[test]
    fn exec_empty_input() {
        assert!(split_exec("").is_empty());
        assert!(split_exec("   \t ").is_empty());
    }

    #[test]
    fn exec_never_interprets_shell_syntax() {
        assert_eq!(split_exec("sh -c $(rm -rf ~); x"), ["sh", "-c", "$(rm", "-rf", "~);", "x"]);
    }

    // ---- .desktop parsing ----

    #[test]
    fn parse_basic_session() {
        let s = parse("plasma", PLASMA).unwrap();
        assert_eq!(s.id, "plasma");
        assert_eq!(s.name, "Plasma (Wayland)");
        assert_eq!(s.cmd, ["startplasma-wayland"]);
        assert_eq!(s.env, ["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=KDE"]);
    }

    #[test]
    fn parse_desktop_names_joined_with_colons() {
        let t = "[Desktop Entry]\nName=X\nExec=x\nDesktopNames=KDE;Plasma;\n";
        assert_eq!(parse("x", t).unwrap().env[1], "XDG_CURRENT_DESKTOP=KDE:Plasma");
    }

    #[test]
    fn parse_without_desktop_names_only_sets_session_type() {
        let t = "[Desktop Entry]\nName=Sway\nExec=sway\n";
        assert_eq!(parse("sway", t).unwrap().env, ["XDG_SESSION_TYPE=wayland"]);
    }

    #[test]
    fn parse_hidden_and_nodisplay_are_skipped() {
        assert!(parse("a", "[Desktop Entry]\nName=A\nExec=a\nHidden=true\n").is_none());
        assert!(parse("a", "[Desktop Entry]\nName=A\nExec=a\nNoDisplay=true\n").is_none());
        assert!(parse("a", "[Desktop Entry]\nName=A\nExec=a\nNoDisplay=false\n").is_some());
    }

    #[test]
    fn parse_requires_exec() {
        assert!(parse("a", "[Desktop Entry]\nName=A\n").is_none());
        assert!(parse("a", "[Desktop Entry]\nName=A\nExec=\n").is_none());
    }

    #[test]
    fn parse_ignores_localized_names_in_any_order() {
        let a = "[Desktop Entry]\nName=Sway\nName[nl]=Zwaai\nExec=sway\n";
        let b = "[Desktop Entry]\nName[nl]=Zwaai\nName=Sway\nExec=sway\n";
        assert_eq!(parse("sway", a).unwrap().name, "Sway");
        assert_eq!(parse("sway", b).unwrap().name, "Sway");
    }

    #[test]
    fn parse_name_falls_back_to_id() {
        assert_eq!(parse("myid", "[Desktop Entry]\nExec=x\n").unwrap().name, "myid");
    }

    #[test]
    fn parse_only_reads_the_desktop_entry_group() {
        let t = "[Desktop Entry]\nName=A\nExec=a\n[Desktop Action x]\nName=Evil\nExec=evil\n";
        let s = parse("a", t).unwrap();
        assert_eq!((s.name.as_str(), s.cmd.as_slice()), ("A", ["a".to_string()].as_slice()));
    }

    #[test]
    fn parse_skips_comments_and_blank_lines() {
        let t = "# top\n\n[Desktop Entry]\n# c\n\nName=A\nExec=a\n";
        assert!(parse("a", t).is_some());
    }

    #[test]
    fn parse_try_exec_missing_is_skipped_present_is_kept() {
        let missing = "[Desktop Entry]\nName=A\nExec=a\nTryExec=/nonexistent/crema-test-binary\n";
        assert!(parse("a", missing).is_none());

        let d = TempDir::new("tryexec");
        let bin = d.write("fakebin", "");
        let present = format!("[Desktop Entry]\nName=A\nExec=a\nTryExec={}\n", bin.display());
        assert!(parse("a", &present).is_some());
    }

    // ---- directory discovery ----

    #[test]
    fn discover_filters_and_sorts_case_insensitively() {
        let d = TempDir::new("sess");
        d.write("zeta.desktop", "[Desktop Entry]\nName=Zeta\nExec=zeta\n");
        d.write("alpha.desktop", "[Desktop Entry]\nName=alpha\nExec=alpha\n");
        d.write("notes.txt", "[Desktop Entry]\nName=Nope\nExec=nope\n");
        d.write("broken.desktop", "[Desktop Entry]\nName=NoExec\n");
        let found = discover_in(&[d.path().to_path_buf()]);
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Zeta"]);
    }

    #[test]
    fn discover_earlier_directory_wins_for_same_id() {
        let a = TempDir::new("sess-a");
        let b = TempDir::new("sess-b");
        a.write("x.desktop", "[Desktop Entry]\nName=First\nExec=a\n");
        b.write("x.desktop", "[Desktop Entry]\nName=Second\nExec=b\n");
        b.write("y.desktop", "[Desktop Entry]\nName=Other\nExec=c\n");
        let found = discover_in(&[a.path().to_path_buf(), b.path().to_path_buf()]);
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["First", "Other"]);
    }

    #[test]
    fn discover_ignores_missing_directories() {
        assert!(discover_in(&[PathBuf::from("/nonexistent/crema-sessions")]).is_empty());
    }
}

/// Which session to preselect: the remembered one, else the configured default, else the first.
pub fn initial_index(
    sessions: &[SessionEntry],
    remembered: Option<&str>,
    default: Option<&str>,
) -> usize {
    Discovery { sessions: sessions.to_vec(), aliases: vec![] }.initial_index(remembered, default)
}

#[cfg(test)]
mod initial_index_tests {
    use super::*;

    fn list(ids: &[&str]) -> Vec<SessionEntry> {
        ids.iter()
            .map(|id| SessionEntry { id: id.to_string(), name: id.to_string(), cmd: vec!["x".into()], env: vec![] })
            .collect()
    }

    #[test]
    fn remembered_beats_default() {
        assert_eq!(initial_index(&list(&["a", "b", "c"]), Some("c"), Some("b")), 2);
    }

    #[test]
    fn default_used_when_nothing_remembered_or_remembered_is_gone() {
        assert_eq!(initial_index(&list(&["a", "b", "c"]), None, Some("b")), 1);
        assert_eq!(initial_index(&list(&["a", "b", "c"]), Some("removed"), Some("b")), 1);
    }

    #[test]
    fn falls_back_to_first() {
        assert_eq!(initial_index(&list(&["a", "b"]), None, None), 0);
        assert_eq!(initial_index(&list(&["a", "b"]), Some("x"), Some("y")), 0);
        assert_eq!(initial_index(&[], Some("x"), Some("y")), 0);
    }
}

#[cfg(test)]
mod localized_name_tests {
    use super::*;
    use crate::i18n::Locale;

    const SWAY: &str = "[Desktop Entry]\nName=Sway\nName[nl]=Zwaai\nName[nl_BE]=Zwaai (BE)\nName[de]=Schwenk\nExec=sway\n";

    fn keys(locale: &str) -> Vec<String> {
        Locale::parse(locale).unwrap().name_keys()
    }

    fn name(locale: &str) -> String {
        parse_localized("sway", SWAY, &keys(locale)).unwrap().name
    }

    #[test]
    fn language_match() {
        assert_eq!(name("nl_NL"), "Zwaai");
        assert_eq!(name("de_DE"), "Schwenk");
    }

    #[test]
    fn region_match_beats_language_match() {
        assert_eq!(name("nl_BE"), "Zwaai (BE)");
    }

    #[test]
    fn no_match_keeps_the_plain_name() {
        assert_eq!(name("fr_FR"), "Sway");
        assert_eq!(name("en"), "Sway");
    }

    #[test]
    fn without_keys_the_plain_name_is_used() {
        assert_eq!(parse("sway", SWAY).unwrap().name, "Sway");
    }

    #[test]
    fn a_localized_name_without_a_plain_name_still_works() {
        let t = "[Desktop Entry]\nName[nl]=Zwaai\nExec=sway\n";
        assert_eq!(parse_localized("sway", t, &keys("nl")).unwrap().name, "Zwaai");
        assert_eq!(parse_localized("sway", t, &keys("fr")).unwrap().name, "sway"); // falls back to the id
    }

    #[test]
    fn localized_names_in_other_groups_are_ignored() {
        let t = "[Desktop Entry]\nName=A\nExec=a\n[Desktop Action x]\nName[nl]=Boos\n";
        assert_eq!(parse_localized("a", t, &keys("nl")).unwrap().name, "A");
    }

    #[test]
    fn discovery_uses_localized_names() {
        let d = crate::testutil::TempDir::new("sess-l10n");
        d.write("sway.desktop", SWAY);
        let found = discover_in_localized(&[d.path().to_path_buf()], &keys("nl_NL"));
        assert_eq!(found[0].name, "Zwaai");
    }
}

#[cfg(test)]
mod x11_tests {
    use super::*;
    use crate::testutil::TempDir;

    const WRAPPER: &str = "/usr/local/bin/crema-x11-session";

    fn desktop(name: &str, exec: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nName={name}\nExec={exec}\n{extra}")
    }

    fn discover(wayland: &[&TempDir], x11: &[&TempDir]) -> Discovery {
        let wayland: Vec<PathBuf> = wayland.iter().map(|d| d.path().to_path_buf()).collect();
        let x11: Vec<PathBuf> = x11.iter().map(|d| d.path().to_path_buf()).collect();
        discover_all(&Sources { wayland_dirs: &wayland, x11_dirs: &x11, name_keys: &[], x11_wrapper: WRAPPER })
    }

    fn ids(d: &Discovery) -> Vec<&str> {
        d.sessions.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn an_x11_session_gets_a_prefixed_id_the_x11_type_and_the_wrapper_in_front() {
        let x = TempDir::new("x11-basic");
        x.write("xfce.desktop", &desktop("Xfce Session", "startxfce4", "DesktopNames=XFCE\n"));
        let d = discover(&[], &[&x]);
        let s = &d.sessions[0];
        assert_eq!(s.id, "x11:xfce");
        assert!(s.is_x11());
        assert_eq!(s.name, "Xfce Session");
        assert_eq!(s.cmd, [WRAPPER, "startxfce4"]);
        assert_eq!(s.env, ["XDG_SESSION_TYPE=x11", "XDG_CURRENT_DESKTOP=XFCE"]);
    }

    #[test]
    fn wayland_sessions_are_unchanged() {
        let w = TempDir::new("x11-wayland");
        w.write("plasma.desktop", &desktop("Plasma", "startplasma-wayland", ""));
        let s = &discover(&[&w], &[]).sessions[0];
        assert_eq!((s.id.as_str(), s.is_x11()), ("plasma", false));
        assert_eq!(s.cmd, ["startplasma-wayland"]);
        assert_eq!(s.env[0], "XDG_SESSION_TYPE=wayland");
    }

    #[test]
    fn the_same_file_name_in_both_kinds_does_not_collide() {
        let w = TempDir::new("x11-both-w");
        let x = TempDir::new("x11-both-x");
        w.write("gnome.desktop", &desktop("GNOME", "gnome-session", ""));
        x.write("gnome.desktop", &desktop("GNOME", "gnome-session-xorg", ""));
        let d = discover(&[&w], &[&x]);
        assert_eq!(ids(&d), ["gnome", "x11:gnome"]);
    }

    #[test]
    fn names_are_disambiguated_only_when_they_clash() {
        let w = TempDir::new("x11-names-w");
        let x = TempDir::new("x11-names-x");
        w.write("gnome.desktop", &desktop("GNOME", "gnome-session", ""));
        x.write("gnome.desktop", &desktop("GNOME", "gnome-session-xorg", ""));
        x.write("xfce.desktop", &desktop("Xfce Session", "startxfce4", ""));
        let d = discover(&[&w], &[&x]);
        let names: Vec<&str> = d.sessions.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["GNOME (Wayland)", "GNOME (X11)", "Xfce Session"]);
    }

    #[test]
    fn two_x11_sessions_with_one_name_are_left_alone() {
        let x = TempDir::new("x11-same-kind");
        x.write("a.desktop", &desktop("Same", "one", ""));
        x.write("b.desktop", &desktop("Same", "two", ""));
        let d = discover(&[], &[&x]);
        assert!(d.sessions.iter().all(|s| s.name == "Same"));
    }

    #[test]
    fn a_default_alias_is_folded_into_the_session_it_points_to() {
        let x = TempDir::new("x11-alias");
        let real = x.write("xfce.desktop", &desktop("Xfce Session", "startxfce4", ""));
        std::os::unix::fs::symlink(&real, x.path().join("default.desktop")).unwrap();
        let d = discover(&[], &[&x]);
        assert_eq!(ids(&d), ["x11:xfce"], "the alias must not be listed as a second session");
        assert_eq!(d.aliases, [("x11:default".to_string(), "x11:xfce".to_string())]);
        assert_eq!(d.find("default"), Some(0));
        assert_eq!(d.find("x11:default"), Some(0));
    }

    #[test]
    fn the_real_session_is_kept_even_if_the_alias_sorts_first() {
        let x = TempDir::new("x11-alias-order");
        let real = x.write("zzz-last.desktop", &desktop("Aaa", "client", ""));
        std::os::unix::fs::symlink(&real, x.path().join("default.desktop")).unwrap();
        assert_eq!(ids(&discover(&[], &[&x])), ["x11:zzz-last"]);
    }

    #[test]
    fn find_accepts_exact_plain_and_prefixed_ids() {
        let w = TempDir::new("x11-find-w");
        let x = TempDir::new("x11-find-x");
        w.write("gnome.desktop", &desktop("GNOME", "gnome-session", ""));
        x.write("gnome.desktop", &desktop("GNOME", "gnome-session-xorg", ""));
        x.write("xfce.desktop", &desktop("Xfce Session", "startxfce4", ""));
        let d = discover(&[&w], &[&x]);
        let id_at = |i: Option<usize>| i.map(|i| d.sessions[i].id.clone());
        assert_eq!(id_at(d.find("gnome")).as_deref(), Some("gnome"), "an exact match wins");
        assert_eq!(id_at(d.find("x11:gnome")).as_deref(), Some("x11:gnome"));
        assert_eq!(id_at(d.find("xfce")).as_deref(), Some("x11:xfce"), "no Wayland xfce: the X11 one");
        assert_eq!(d.find("nothing"), None);
    }

    #[test]
    fn remembered_ids_are_matched_exactly_but_a_written_default_may_be_loose() {
        let w = TempDir::new("x11-initial-w");
        let x = TempDir::new("x11-initial-x");
        w.write("aaa.desktop", &desktop("Aaa", "a", ""));
        x.write("gnome.desktop", &desktop("GNOME", "g", ""));
        let d = discover(&[&w], &[&x]);
        assert_eq!(d.initial_index(Some("gnome"), None), 0, "a remembered id never matches loosely");
        assert_eq!(d.initial_index(Some("x11:gnome"), None), 1);
        assert_eq!(d.initial_index(None, Some("gnome")), 1, "the configured default may omit the prefix");
        assert_eq!(d.initial_index(Some("gone"), Some("x11:gnome")), 1);
    }

    #[test]
    fn missing_x11_directories_are_fine() {
        let d = discover_all(&Sources {
            wayland_dirs: &[],
            x11_dirs: &[PathBuf::from("/nonexistent/xsessions")],
            name_keys: &[],
            x11_wrapper: WRAPPER,
        });
        assert!(d.sessions.is_empty());
    }

    #[test]
    fn x11_sessions_obey_try_exec_and_hidden_like_wayland_ones() {
        let x = TempDir::new("x11-hidden");
        x.write("a.desktop", &desktop("A", "a", "Hidden=true\n"));
        x.write("b.desktop", &desktop("B", "b", "TryExec=/nonexistent/crema-test-binary\n"));
        x.write("c.desktop", &desktop("C", "c", ""));
        assert_eq!(ids(&discover(&[], &[&x])), ["x11:c"]);
    }

    #[test]
    fn the_wrapper_is_found_where_it_was_configured_or_installed() {
        let configured = Path::new("/opt/x/wrap");
        let exe_dir = Path::new("/usr/local/bin");
        assert_eq!(x11_wrapper(Some(configured), Some(exe_dir), |_| true), "/opt/x/wrap");
        assert_eq!(x11_wrapper(None, Some(exe_dir), |p| p == Path::new(WRAPPER)), WRAPPER);
        assert_eq!(x11_wrapper(None, Some(exe_dir), |_| false), "crema-x11-session");
        assert_eq!(x11_wrapper(None, None, |_| true), "crema-x11-session");
    }
}
