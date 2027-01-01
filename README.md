# Crema

A display manager for MocaccinoOS, written in Rust with GPUI: a Wayland-native greeter on top of
[greetd](https://sr.ht/~kennylevinsen/greetd/), for Wayland and X11 sessions, independent of any desktop.

**Status: early, but working.** It has not been hardened or reviewed for production: don't make it your only login
path, and try it in a VM first. If the graphical greeter fails it hands over to greetd's text greeter, so a
failure does not lock you out ([docs/troubleshooting.md#the-fallback-greeter](docs/troubleshooting.md#the-fallback-greeter)).

## Verified so far

Beyond the automated tests (a fake greetd, fake Cage, agreety and X tools), these have been checked on a real
greetd + PAM + Cage setup in a VM: login and session start, a wrong password followed by a retry, the remembered
user and session, Sleep and Shut down (with the polkit rule), the Caps Lock warning, font fallback, the log file,
the fallback to the text greeter when the graphical one fails, running as a systemd service of its own, and X11
sessions.

Not verified yet: autologin (new), the start-up stall seen once after a cold boot, expired-password and
second-factor logins, the keyboard layout indicator, non-English languages, several users, HiDPI, OpenRC.

## What works

- Sign-in through greetd, asynchronous so the UI never freezes. Full PAM conversations: second factors, notices
  and changing an expired password, all as further prompts in the same card (tested against a fake greetd; try
  it with your own PAM stack)
- Wayland and X11 sessions, with the last user and session remembered. X11 sessions start through `crema-x11-session`,
  a small wrapper that runs an X server on the session's VT
- Autologin for live images, through greetd's `[initial_session]`, managed by `crema-autologin`
  ([docs/service.md#autologin](docs/service.md#autologin))
- JSON themes: colours, shapes, fonts, clock formats and a wallpaper with tint ([docs/theming.md](docs/theming.md))
- Keyboard-driven pickers (F2 sessions, F3 accounts, arrow keys), a Caps Lock warning and a keyboard layout
  indicator ([docs/keyboard.md](docs/keyboard.md))
- Runs as a service of its own, systemd or OpenRC, with Crema's own greetd configuration instead of editing the
  system's ([docs/service.md](docs/service.md))
- Localized UI: English and Dutch built in, more languages through JSON files; dates in six languages; localized
  session names ([docs/localization.md](docs/localization.md))
- Real clock, and Sleep, Restart and Shut down (with confirmation) through the init system
- Configuration in `/etc/crema/crema.toml` ([docs/configuration.md](docs/configuration.md)), and a log file for the
  greeter, which under greetd has no other place to write ([docs/troubleshooting.md](docs/troubleshooting.md))
- Mock mode for development: without greetd it uses a fake backend, so the UI can be tried without root
  ([docs/development.md](docs/development.md))

## Not yet

- Fingerprint and U2F-style "wait for the device" prompts
- More built-in languages, and mirrored layout for right-to-left languages
- Screen-reader support and Tab focus traversal (GPUI has no accessibility tree yet)
- A global UI scale, for HiDPI screens
- Packaging

## Documentation

| | |
|---|---|
| [docs/service.md](docs/service.md) | Running Crema as a systemd or OpenRC service, and autologin |
| [docs/configuration.md](docs/configuration.md) | `/etc/crema/crema.toml`, environment overrides, logging |
| [docs/theming.md](docs/theming.md), [docs/localization.md](docs/localization.md), [docs/keyboard.md](docs/keyboard.md) | Look, languages, keys |
| [docs/troubleshooting.md](docs/troubleshooting.md) | Logs, the fallback greeter and exit statuses, common failures, harmless messages |
| [docs/development.md](docs/development.md) | Building, testing, mock mode, trying it in a VM |
| [docs/architecture.md](docs/architecture.md) | Components, security requirements, how a login works |

## Layout

- `crema-greeter`: the GPUI frontend (`src/main.rs`; themes in `src/theme.rs`)
- `crema-autologin`: turns autologin on and off (`src/bin/crema-autologin.rs`)
- `crema_core`: the GUI-free library: the auth backend and its greetd adapter, session and user discovery, state,
  configuration, power, clock, localization, shell quoting, autologin blocks
- `contrib/`: the session wrappers (`crema-greeter-session`, `crema-x11-session`), the systemd unit and OpenRC
  script, the greetd configuration template, the polkit rule, an installer for VMs, and a diagnostic script

## Build dependencies

Rust 1.100 or newer (pinned in `rust-toolchain.toml`). On Linux, GPUI's Wayland backend requires the native Wayland
development libraries, xkbcommon, Fontconfig, and a working Vulkan or OpenGL driver. See the
[GPUI Linux documentation](https://gpui.rs/docs/platforms/linux/) for distribution-specific packages. X11 sessions
additionally need `xinit`, `xauth` and `mcookie` at run time. Fonts and a cursor theme come from the distribution.

## Build, run, test

```bash
cargo run      # mock mode, from an existing Wayland session, no root needed
cargo test
```

More in [docs/development.md](docs/development.md), including how to try it in a VM.

## License

GPL-3.0-or-later. GPUI itself is Apache-2.0; its license and notices remain those of its upstream project.
