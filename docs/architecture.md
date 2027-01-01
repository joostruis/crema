# Crema architecture (draft)

## Project goal

A desktop-environment-independent, Wayland-first display manager for Linux, initially targeted at MocaccinoOS. The greeter is written in Rust with GPUI. The greeter itself never needs Xorg; X11 is only used to run X11 *sessions*, through an optional wrapper.

## Status

`crema-greeter` runs as a normal Wayland client inside Cage, started by greetd, which handles PAM, the session
and VT switching. The greeter itself never runs as root. Authentication goes through the `AuthBackend` trait
(`crema_core::auth`), implemented by the greetd adapter and by a mock for development.

## Components

- `crema-greeter`: unprivileged GPUI frontend (binary).
- `crema-autologin`: small tool that turns autologin on and off by managing a block in greetd's configuration for Crema.
- `crema_core`: GUI-free library: auth trait and greetd adapter, session and user discovery, remembered state, configuration, power actions, clock, localization, shell quoting, autologin blocks.
- `contrib/`: the glue around greetd: `crema-greeter-session` (Cage plus the fallback to the text greeter), `crema-x11-session`, the service files, the polkit rule, an installer for VMs and a diagnostic script.
- Planned, only if greetd stops being enough: `crema-protocol` (versioned IPC types) and `crema-daemon` (privileged session coordinator: PAM conversations, logind/seat integration, VT switching, session lifecycle).

## Backend migration

Start by using greetd as the session/authentication backend. Implement a small adapter to its Unix-socket IPC protocol. Keep the greeter independent of greetd-specific messages by translating them into Crema's own internal state model. Later, replace the adapter with `crema-daemon` without rewriting the GPUI frontend.

## Security boundaries

- Never run the GPUI greeter as root.
- Never pass passwords in command-line arguments, logs, environment variables, or persistent files.
- Keep privileged operations in a narrowly scoped daemon.
- Use a local Unix socket with explicit ownership and permissions; validate peer credentials.
- Treat session desktop files and their `Exec` values as system configuration. Crema splits `Exec` into words itself and never uses a shell. greetd, however, runs a session's command through the user's shell without quoting anything, so every word is quoted before it is sent (`crema_core::shell`); the same goes for the command of an autologin session.
- Use PAM through a maintained implementation and carefully handle conversation state, cleanup, and failure paths.
- Do not claim production readiness until VT, seat, PAM, logind, crash recovery, and hostile-input tests exist.

## Session discovery

`.desktop` entries are read from the Wayland session directories (`/usr/share/wayland-sessions`) and the X11 ones
(`/usr/share/xsessions`), configurable. Wayland sessions keep their plain id; X11 sessions get the prefix `x11:`, so
the same file name can exist in both. A session that is identical to another one, such as a `default.desktop`
symlink, is folded into it and remembered as an alias. Localized names (`Name[nl]`) are used, and `Hidden`,
`NoDisplay` and a missing `TryExec` hide an entry.

greetd has no X support, so an X11 session's command is started through `crema-x11-session`: a free display, a
private authority cookie, and `xinit <session> -- :N vtM -keeptty` on the session's own VT. X11 is therefore a
compatibility path for sessions, not a dependency of the Wayland greeter.

## Autologin

greetd's `[initial_session]` starts a named user's session once per boot, without authentication, instead of the
greeter; the greeter returns after logout. `crema-autologin` writes that block between marker lines in
`/etc/crema/greetd.toml`, with a correctly quoted command that carries the session's environment, refusing root and
refusing to touch a block somebody wrote by hand ([service](service.md#autologin)).

## Open design questions

1. Whether the greeter should run in Cage or whether Crema should eventually ship a dedicated minimal compositor.
2. Whether the daemon should integrate directly with systemd-logind or support seatd as an alternative.
3. Multi-seat and multi-monitor policy.
4. Lock-screen integration (intentionally out of scope for the first release).

## The login conversation

PAM can ask for several things in a row, so a login is a conversation (`crema_core::auth`), not a single call:

- Pressing Enter with a typed password starts the conversation and answers the first secret prompt immediately. Text
  typed ahead is never sent to a visible prompt. Enter with an empty field also starts it, for setups where PAM asks
  for something other than a password first.
- Every further prompt appears in the same card, labelled with PAM's own wording. Secret prompts show dots, visible
  ones (a one-time code) show the text. PAM's info and error messages appear above the field, and the adapter
  acknowledges them itself.
- A conversation that fails ends with an error and returns to the start. greetd keeps a half-configured session after
  an error until it is cancelled, and has only one such slot, so the adapter cancels after every error, clears the
  slot before each new attempt, and lets a superseded conversation send nothing.
- greetd runs the started session through the user's shell, so every word of its command is quoted by Crema.
