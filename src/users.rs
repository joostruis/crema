//! Login user discovery from /etc/passwd (local accounts only for now).

use std::fs;

use crate::auth::sanitize;

#[derive(Clone, Debug)]
pub struct User {
    pub username: String,
    pub display_name: String,
}

/// Local login users, minus the usernames in `hide`.
pub fn discover(hide: &[String]) -> Vec<User> {
    let defs = fs::read_to_string("/etc/login.defs").unwrap_or_default();
    let (min, max) = parse_login_defs(&defs);
    let Ok(passwd) = fs::read_to_string("/etc/passwd") else {
        log::error!("cannot read /etc/passwd");
        return vec![];
    };
    let mut users = parse_passwd(&passwd, min, max);
    hide_users(&mut users, hide);
    users
}

pub fn hide_users(users: &mut Vec<User>, hide: &[String]) {
    users.retain(|u| !hide.contains(&u.username));
}

/// UID_MIN / UID_MAX from login.defs text, with the usual defaults.
pub fn parse_login_defs(text: &str) -> (u32, u32) {
    let (mut min, mut max) = (1000, 60000);
    for line in text.lines() {
        let mut it = line.split_whitespace();
        match (it.next(), it.next().and_then(|v| v.parse::<u32>().ok())) {
            (Some("UID_MIN"), Some(v)) => min = v,
            (Some("UID_MAX"), Some(v)) => max = v,
            _ => {}
        }
    }
    (min, max)
}

/// Whether `name` has an entry in passwd-format text.
pub fn exists_in(passwd: &str, name: &str) -> bool {
    passwd
        .lines()
        .any(|l| !l.starts_with('#') && l.split(':').next() == Some(name))
}

pub fn parse_passwd(text: &str, min: u32, max: u32) -> Vec<User> {
    let mut users: Vec<User> = text
        .lines()
        .filter_map(|l| parse_line(l, min, max))
        .collect();
    users.sort_by_key(|u| u.display_name.to_lowercase());
    users
}

fn parse_line(line: &str, min: u32, max: u32) -> Option<User> {
    if line.starts_with('#') {
        return None;
    }
    let f: Vec<&str> = line.split(':').collect();
    if f.len() < 7 {
        return None;
    }
    let uid: u32 = f[2].parse().ok()?;
    if uid < min || uid > max {
        return None;
    }
    let shell = f[6];
    if shell.ends_with("nologin") || shell.ends_with("/false") {
        return None;
    }
    let username = f[0];
    let safe_username = sanitize(username);

    // Usernames are identifiers. Never rewrite them.
    if safe_username.is_empty() || safe_username != username {
        return None;
    }

    let gecos_name = sanitize(f[4].split(',').next().unwrap_or(""));
    let display_name = if gecos_name.is_empty() {
        username.to_string()
    } else {
        gecos_name
    };

    Some(User {
        username: username.to_string(),
        display_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "\
root:x:0:0:root:/root:/bin/bash
daemon:x:1:1::/usr/sbin:/usr/sbin/nologin
# a comment line
broken:line
svc:x:600:600:Service:/var/svc:/bin/sh
greeter:x:999:999:greetd greeter:/var/lib/greetd:/usr/bin/nologin
joost:x:1000:1000:Joost Ruis,,,:/home/joost:/bin/bash
anna:x:1001:1001::/home/anna:/bin/zsh
bob:x:1002:1002:Bob:/home/bob:/bin/false
nobody:x:65534:65534:nobody:/:/usr/bin/nologin
";

    fn names(users: &[User]) -> Vec<&str> {
        users.iter().map(|u| u.username.as_str()).collect()
    }

    #[test]
    fn default_range_keeps_only_real_login_users() {
        let users = parse_passwd(PASSWD, 1000, 60000);
        assert_eq!(names(&users), ["anna", "joost"]);
    }

    #[test]
    fn display_name_comes_from_gecos_first_field_or_username() {
        let users = parse_passwd(PASSWD, 1000, 60000);
        assert_eq!(users[0].display_name, "anna"); // empty GECOS falls back to username
        assert_eq!(users[1].display_name, "Joost Ruis"); // extra GECOS fields dropped
    }

    #[test]
    fn sorted_case_insensitively_by_display_name() {
        let text =
            "b:x:1000:1:Zed:/h:/bin/sh\na:x:1001:1:alpha:/h:/bin/sh\nc:x:1002:1:Beta:/h:/bin/sh\n";
        let users = parse_passwd(text, 1000, 60000);
        assert_eq!(names(&users), ["a", "c", "b"]);
    }

    #[test]
    fn nologin_and_false_shells_are_hidden() {
        let users = parse_passwd(PASSWD, 0, 70000);
        let n = names(&users);
        assert!(!n.contains(&"daemon") && !n.contains(&"bob") && !n.contains(&"nobody"));
        assert!(n.contains(&"root") && n.contains(&"svc"));
    }

    #[test]
    fn custom_range_is_respected() {
        let users = parse_passwd(PASSWD, 500, 999);
        assert_eq!(names(&users), ["svc"]);
    }

    #[test]
    fn malformed_and_comment_lines_are_ignored() {
        assert!(parse_passwd("# x\nshort:line\n:::\n", 0, 70000).is_empty());
    }

    #[test]
    fn login_defs_parsing() {
        assert_eq!(
            parse_login_defs("# c\nUID_MIN 1000\nUID_MAX 60000\n"),
            (1000, 60000)
        );
        assert_eq!(
            parse_login_defs("UID_MIN\t\t500\nUID_MAX   2000\n"),
            (500, 2000)
        );
        assert_eq!(parse_login_defs("#UID_MIN 5\n"), (1000, 60000));
        assert_eq!(parse_login_defs("UID_MIN abc\n"), (1000, 60000));
        assert_eq!(parse_login_defs(""), (1000, 60000));
    }

    fn one_user(line: &str) -> User {
        parse_line(line, 0, 70000).expect("user should parse")
    }

    #[test]
    fn display_name_strips_control_chars_and_newlines() {
        let u = one_user("joe:x:1000:1000:Jo\ne\r\nSm\tith:/home/joe:/bin/bash");
        assert_eq!(u.display_name, "Jo e  Sm ith");
        assert!(!u.display_name.chars().any(char::is_control));
    }

    #[test]
    fn display_name_strips_ansi_escape_characters() {
        let u = one_user("joe:x:1000:1000:Jo\x1b[31mEvil\x1b[0m:/home/joe:/bin/bash");
        assert_eq!(u.display_name, "Jo [31mEvil [0m");
        assert!(!u.display_name.chars().any(char::is_control));
    }

    #[test]
    fn display_name_strips_bidi_overrides_and_embedding_isolates() {
        let u = one_user(
            "joe:x:1000:1000:abc\u{202E}def\u{202A}ghi\u{202B}j\u{202C}k\u{202D}l\u{2066}m\u{2067}n\u{2068}o\u{2069}p\u{200E}q\u{200F}r\u{061C}s:/home/joe:/bin/bash",
        );
        assert_eq!(u.display_name, "abcdefghijklmnopqrs");
    }

    #[test]
    fn display_name_preserves_legitimate_unicode() {
        let cases = [
            ("arabic:x:1000:1000:محمد علي:/home/a:/bin/bash", "محمد علي"),
            ("hebrew:x:1001:1001:דוד לוי:/home/h:/bin/bash", "דוד לוי"),
            (
                "accented:x:1002:1002:Zoë Łukasz:/home/z:/bin/bash",
                "Zoë Łukasz",
            ),
            ("cjk:x:1003:1003:山田 太郎:/home/c:/bin/bash", "山田 太郎"),
        ];
        for (line, expected) in cases {
            let u = one_user(line);
            assert_eq!(u.display_name, expected);
        }
    }

    #[test]
    fn display_name_preserves_zwj_and_zwnj() {
        let u = one_user("fam:x:1000:1000:A\u{200D}B\u{200C}C:/home/f:/bin/bash");
        assert_eq!(u.display_name, "A\u{200D}B\u{200C}C");
    }

    #[test]
    fn empty_or_fully_sanitized_gecos_falls_back_to_username() {
        let empty = one_user("anna:x:1000:1000::/home/anna:/bin/bash");
        assert_eq!(empty.display_name, "anna");

        let spaces = one_user("bob:x:1001:1001:   :/home/bob:/bin/bash");
        assert_eq!(spaces.display_name, "bob");

        let only_controls = one_user("carol:x:1002:1002:\n\r\t\u{202E}:/home/carol:/bin/bash");
        assert_eq!(only_controls.display_name, "carol");
    }

    #[test]
    fn unsafe_username_is_rejected() {
        assert!(
            parse_line(
                "bad\nname:x:1000:1000:Nice Name:/home/bad:/bin/bash",
                0,
                70000
            )
            .is_none()
        );
        assert!(parse_line(" eve:x:1000:1000:Eve:/home/e:/bin/bash", 0, 70000).is_none());
        assert!(parse_line("\u{202E}eve:x:1000:1000:Eve:/home/e:/bin/bash", 0, 70000).is_none());
    }
}

#[cfg(test)]
mod hide_tests {
    use super::*;

    fn user(name: &str) -> User {
        User {
            username: name.into(),
            display_name: name.into(),
        }
    }

    #[test]
    fn hidden_usernames_are_removed_others_keep_their_order() {
        let mut users = vec![user("anna"), user("admin"), user("joost")];
        hide_users(&mut users, &["admin".to_string()]);
        let names: Vec<&str> = users.iter().map(|u| u.username.as_str()).collect();
        assert_eq!(names, ["anna", "joost"]);
    }

    #[test]
    fn hiding_matches_usernames_not_display_names() {
        let mut users = vec![User {
            username: "jr".into(),
            display_name: "Joost".into(),
        }];
        hide_users(&mut users, &["Joost".to_string()]);
        assert_eq!(users.len(), 1);
    }

    #[test]
    fn empty_hide_list_keeps_everyone() {
        let mut users = vec![user("a"), user("b")];
        hide_users(&mut users, &[]);
        assert_eq!(users.len(), 2);
    }
}

#[cfg(test)]
mod exists_tests {
    use super::*;

    #[test]
    fn finds_exact_user_names_only() {
        let passwd = "root:x:0:0::/root:/bin/sh\nmocaccino:x:1000:1000::/home/mocaccino:/bin/bash\n# ghost:x:5:5::/:/bin/sh\n";
        assert!(exists_in(passwd, "mocaccino"));
        assert!(exists_in(passwd, "root"));
        assert!(!exists_in(passwd, "mocacc"), "no prefix matches");
        assert!(
            !exists_in(passwd, "ghost"),
            "commented-out lines do not count"
        );
        assert!(!exists_in("", "x"));
    }
}
