//! Guards the UI strings: every id the code asks for exists, and every shipped language has it.

use crema_core::power::PowerAction;
use std::{collections::BTreeSet, fs, path::Path};

fn catalog(name: &str) -> BTreeSet<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales").join(name);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let map: std::collections::HashMap<String, String> =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    map.into_keys().collect()
}

/// Ids in `tr("...")` and `trf("...", ...)` calls in the UI source. Whitespace and line breaks
/// between the parenthesis and the string are fine (rustfmt puts long calls on several lines).
fn ids_used_in(source: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for needle in ["tr(", "trf("] {
        let mut from = 0;
        while let Some(pos) = source[from..].find(needle) {
            let start = from + pos;
            let after = start + needle.len();
            from = after;
            // `tr(` must be a call of its own, not the tail of another name (`str(`, `my_tr(`).
            if source[..start].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let rest = source[after..].trim_start();
            if let Some(body) = rest.strip_prefix('"') {
                if let Some(len) = body.find('"') {
                    ids.insert(body[..len].to_string());
                }
            }
        }
    }
    ids
}

#[test]
fn every_message_the_ui_asks_for_exists_in_english() {
    let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    let used = ids_used_in(&source);
    assert!(used.len() > 10, "the scan found suspiciously few ids: {used:?}");
    let en = catalog("en.json");
    let missing: Vec<_> = used.difference(&en).collect();
    assert!(missing.is_empty(), "ids used in main.rs but missing from locales/en.json: {missing:?}");
}

#[test]
fn power_message_ids_exist() {
    let en = catalog("en.json");
    for a in PowerAction::ALL {
        assert!(en.contains(a.key()), "{}", a.key());
        if let Some(k) = a.confirm_key() {
            assert!(en.contains(k), "{k}");
        }
    }
}

#[test]
fn no_catalog_entry_is_unused() {
    let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    let mut used = ids_used_in(&source);
    for a in PowerAction::ALL {
        used.insert(a.key().to_string());
        if let Some(k) = a.confirm_key() {
            used.insert(k.to_string());
        }
    }
    let unused: Vec<_> = catalog("en.json").difference(&used).cloned().collect();
    assert!(unused.is_empty(), "catalog entries nothing asks for: {unused:?}");
}

#[test]
fn every_shipped_language_has_the_same_ids_as_english() {
    let en = catalog("en.json");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".json") {
            assert_eq!(catalog(&name), en, "{name} differs from en.json");
        }
    }
}

#[test]
fn the_scanner_finds_calls_and_ignores_lookalikes() {
    let src = r#"tr("a") + trf("b", &[]) + str("c") + my_tr("d") + .child(tr("e"))"#;
    let ids: Vec<_> = ids_used_in(src).into_iter().collect();
    assert_eq!(ids, ["a", "b", "e"]);
}

#[test]
fn the_scanner_handles_calls_split_over_several_lines() {
    let src = "x = trf(\n        \"split\",\n        &[(\"k\", \"v\")],\n    );\n y = tr( \"spaced\" );";
    let ids: Vec<_> = ids_used_in(src).into_iter().collect();
    assert_eq!(ids, ["spaced", "split"]); // a sorted set, not call order
}

#[test]
fn the_scanner_ignores_calls_with_a_computed_id() {
    // tr(action.key()) has no literal id; those are covered by power_message_ids_exist.
    assert!(ids_used_in("tr(action.key()) + trf(\"ok\", &[])").contains("ok"));
    assert_eq!(ids_used_in("tr(action.key())").len(), 0);
}
