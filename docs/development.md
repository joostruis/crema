# Development

## Build and test

    cargo build --release --locked      # builds crema-greeter and crema-autologin
    cargo test                          # everything below

Rust 1.100, pinned in `rust-toolchain.toml`; GPUI is pinned to exact versions (see the README for its native
libraries). No root, display or real greetd is needed to run the tests:

| Tests | What they check |
|---|---|
| unit tests in `src/` | sessions, users, config, themes, locales, clock, power, quoting, autologin blocks |
| `tests/greetd_backend.rs` | the greetd adapter against a fake greetd on a Unix socket, following greetd's real behaviour: cancel after every error, one global session slot, superseded conversations stay silent, quoted commands |
| `tests/autologin_cli.rs` | the real `crema-autologin` binary on temporary files |
| `tests/session_wrapper.rs` | `contrib/test-session-wrapper.sh` and `contrib/test-x11-wrapper.sh`: the wrappers against fake `cage`, `agreety`, `xinit`, `xauth` and `mcookie` |
| `tests/service_files.rs`, `tests/locales.rs` | the systemd unit, the OpenRC script, the greetd config and the installer agree with each other; every UI message exists in every language |

What no test can cover is the real stack: greetd with PAM, Cage, a GPU, Xorg. That needs a machine or VM (below).

## Running without greetd (mock mode)

    cargo run

Without `GREETD_SOCK` Crema uses a fake backend: the password is `mocaccino`, the code of a second factor `123456`,
and the power buttons only log. State goes to `~/.local/state/crema`, so a dev run neither warns nor forgets.

Every kind of PAM conversation can be seen without PAM:

    CREMA_MOCK_FLOW=otp      cargo run   # password, then a visible "Verification code" prompt
    CREMA_MOCK_FLOW=notice   cargo run   # an info message, then the password prompt
    CREMA_MOCK_FLOW=expired  cargo run   # password, "expired" error, then current / new / retype prompts

Esc (with an empty field) or the Cancel link abandons a conversation. Environment overrides, which beat the config
file ([configuration](configuration.md)): `CREMA_CONFIG`, `CREMA_THEME`, `CREMA_LOCALE`, `CREMA_SESSIONS_DIR`,
`CREMA_XSESSIONS_DIR` (both colon-separated), `CREMA_STATE_DIR`, `CREMA_LOG`, `CREMA_MOCK_FLOW`.

To try other sessions without root, point at a directory of your own:

    mkdir -p /tmp/crema-sessions
    printf '[Desktop Entry]\nName=Test Session\nExec=true\n' > /tmp/crema-sessions/test.desktop
    CREMA_SESSIONS_DIR=/tmp/crema-sessions CREMA_STATE_DIR=/tmp/crema cargo run

## Trying it for real, in a VM

Use a VM you can snapshot, and keep an SSH session open: it is your way back if the screen goes wrong. The VM does
**not** need Rust. Build on your normal machine and copy the project; the install script only looks for the finished
binaries, it never calls cargo:

    cargo build --release --locked
    rsync -a --include='/target/' --include='/target/release/' \
          --include='/target/release/crema-greeter' --include='/target/release/crema-autologin' \
          --exclude='/target/**' --exclude='/.git/' ./ vm:crema/

Then on the VM: `cd crema && sudo contrib/dev-install.sh --with-service --with-polkit` and switch over with the
commands it prints ([service](service.md)). The binary links against shared libraries (Wayland, xkbcommon, fontconfig,
the Vulkan loader): that works when the VM is the same distribution with a similar or newer glibc; check with
`ldd /usr/local/bin/crema-greeter | grep 'not found'` (it should print nothing). Otherwise build inside the VM.

Over SSH, `sudo chvt 7` shows the greeter on the VM console. Mock mode cannot show what only the real stack does,
so on the VM look at:

- logging in, a wrong password followed by a right one, the remembered user and session after a logout,
- Sleep, Restart and Shut down (they need the polkit rule),
- the text greeter taking over when the graphical one fails: put `env CREMA_GREETER=/bin/false` in front of the
  command in `/etc/crema/greetd.toml`, or `sudo pkill -SEGV crema-greeter`
  ([the fallback greeter](troubleshooting.md#the-fallback-greeter)),
- an expired password (`sudo chage -d 0 NAME`, then log in), and a second factor if you have an OTP module,
- X11 sessions and autologin ([service](service.md#autologin)),
- the Caps Lock warning and the keyboard layout name, which depend on the compositor.

[Troubleshooting](troubleshooting.md) explains the messages you will meet, and where the logs are.
