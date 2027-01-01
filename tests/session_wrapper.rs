//! Runs the shell tests for contrib/crema-greeter-session (fake cage and agreety, no root needed).

use std::{path::Path, process::Command};

#[test]
fn fallback_wrapper_script_behaves() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("contrib/test-session-wrapper.sh");
    let out = Command::new("/bin/sh").arg(&script).output().expect("cannot run /bin/sh");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn x11_wrapper_script_behaves() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("contrib/test-x11-wrapper.sh");
    let out = Command::new("/bin/sh").arg(&script).output().expect("cannot run /bin/sh");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
