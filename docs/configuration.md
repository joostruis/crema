# Configuration

Crema reads `/etc/crema/crema.toml` (override the path with `CREMA_CONFIG`). Every key is optional.
[`config/crema.toml.example`](../config/crema.toml.example) lists all keys with their defaults, and a test
keeps it exactly equal to the built-in defaults.

| Key | Default | Meaning |
|---|---|---|
| `greeter.theme` | `/etc/crema/theme.json` if present | JSON theme, merged over the built-in one ([theming](theming.md)) |
| `greeter.startup_timeout_secs` | `20` | Under greetd: exit if nothing was drawn by then, so the fallback greeter takes over (0 disables) |
| `greeter.greetd_timeout_secs` | `30` | Maximum seconds to wait for a greetd IPC reply (0 disables) |
| `greeter.locale` | detected | Language, for example `nl_NL.UTF-8`; see [localization](localization.md) |
| `greeter.locale_dir` | `/usr/share/crema/locales` | Extra UI translations, one `<lang>.json` per language |
| `sessions.dirs` | `/usr/local/share/wayland-sessions`, `/usr/share/wayland-sessions` | Where `.desktop` sessions are found; earlier entries win |
| `sessions.x11_dirs` | `/usr/local/share/xsessions`, `/usr/share/xsessions` | Where X11 `.desktop` sessions are found; their ids start with `x11:` |
| `sessions.x11_wrapper` | `crema-x11-session` next to the greeter | Program that starts an X server for an X11 session |
| `sessions.default` | first session | Session id (file name without `.desktop`) preselected when nothing is remembered |
| `users.hide` | `[]` | Usernames never shown |
| `state.dir` | `/var/cache/crema` | Remembers last user and session; must be writable by the greeter user. Without greetd (development) and with the default, `$XDG_STATE_HOME/crema` or `~/.local/state/crema` is used instead |
| `power.sleep` / `restart` / `shutdown` | `systemctl …` on systemd; elsewhere `loginctl …`, then `systemctl …` (and plain `reboot`/`poweroff` for restart/shutdown) | argv arrays that replace the defaults (never run through a shell) |
| `logging.level` | `info` | Crema's own messages: `off`, `error`, `warn`, `info`, `debug`, `trace` |
| `logging.file` | `greeter.log` in `state.dir` under greetd, none otherwise | Log file (previous run kept as `.1`); `""` switches it off |
| `logging.dependencies` | `warn` | Same levels, for GPUI, zbus, wgpu and other dependencies (chatty at info) |

## Precedence

environment variable > config file > built-in default

Environment overrides are meant for development: `CREMA_CONFIG`, `CREMA_THEME`, `CREMA_LOCALE`, `CREMA_SESSIONS_DIR` and
`CREMA_XSESSIONS_DIR` (both colon-separated), `CREMA_STATE_DIR`, `CREMA_LOG`. In mock mode (without `GREETD_SOCK`),
`CREMA_MOCK_FLOW` picks the conversation to act out (`password`, `otp`, `notice`, `expired`), see
[development](development.md).

## When something is wrong

A login screen must come up regardless, so problems are logged and defaults are used:

- Missing config file: defaults (a warning only if you named it with `CREMA_CONFIG`).
- Invalid TOML, a wrong type, an unknown key, a bad log level, an empty `sessions.dirs` or empty power
  command: the **whole file** is rejected with an error in the log, and defaults are used. Unknown keys are
  rejected on purpose, so a typo like `[greter]` is noticed instead of silently ignored.
- Unreadable or invalid theme: the built-in theme.

## Logging

Logs go to stderr, and under greetd also to a file (`logging.file`): the greeter's stderr does not reach the journal there. When stderr is the systemd journal the lines carry priority prefixes (detected by comparing `JOURNAL_STREAM` with stderr itself, so a terminal started from a service is not misdetected), so `journalctl -u greetd -p warning`
works; elsewhere they are plain `LEVEL target: message` lines in greetd's output. Control characters in
messages are replaced, so PAM messages cannot forge log lines. Passwords are never logged.
