//! Quoting for the shell that greetd runs session commands through.
//!
//! greetd starts a session with `$SHELL -c "exec <command words joined by spaces>"` and does no quoting of
//! its own (checked in its source). So every word has to be quoted by us, or a path with a space, or anything
//! containing shell syntax, would be taken apart.

/// `word` as exactly one shell word.
pub fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// The words as one command line: every word quoted, joined by spaces.
pub fn join<S: AsRef<str>>(words: &[S]) -> String {
    words.iter().map(|w| quote(w.as_ref())).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn plain_words_are_left_alone() {
        for w in ["startplasma-wayland", "/usr/bin/sway", "XDG_SESSION_TYPE=wayland", "a:b,c@d+e%f"] {
            assert_eq!(quote(w), w);
        }
    }

    #[test]
    fn everything_else_is_single_quoted() {
        assert_eq!(quote(""), "''");
        assert_eq!(quote("my app"), "'my app'");
        assert_eq!(quote("$(id)"), "'$(id)'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("~"), "'~'");
        assert_eq!(quote("a;b"), "'a;b'");
    }

    #[test]
    fn join_quotes_each_word() {
        assert_eq!(join(&["env", "A=b", "/opt/My App/run", "x y"]), "env A=b '/opt/My App/run' 'x y'");
        assert_eq!(join::<&str>(&[]), "");
    }

    /// The real test: hand the quoted line to an actual shell and get the original words back.
    #[test]
    fn a_real_shell_gives_back_exactly_the_original_words() {
        let words = [
            "plain", "/opt/My App/run", "it's", "$(touch /tmp/crema-should-not-exist)", "a;b", "*", "~", "",
            "tab\there", "new\nline", "back\\slash", "\"dq\"", "#hash", "`id`", "a&b", "-x", "ünï", "'", "''",
        ];
        let script = format!("exec printf '%s\\0' {}", join(&words));
        let out = Command::new("/bin/sh").arg("-c").arg(&script).output().expect("cannot run /bin/sh");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let got: Vec<String> = out
            .stdout
            .split(|b| *b == 0)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        // printf ends with a NUL, so the split leaves one empty tail element
        assert_eq!(&got[..got.len() - 1], &words[..]);
        assert!(!std::path::Path::new("/tmp/crema-should-not-exist").exists(), "the injection ran");
    }
}
