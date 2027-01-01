# Running Crema as a service

Crema runs as the greeter of [greetd](https://sr.ht/~kennylevinsen/greetd/). There are two ways to start it.

1. **Edit greetd's own configuration** (`/etc/greetd/config.toml`): change `[default_session]` to
   `command = "/usr/local/bin/crema-greeter-session"`. Simple, but it changes the system-wide greetd setup.
2. **A service of its own**, as cosmic-greeter does it. `crema.service` (systemd) or `crema` (OpenRC) runs
   `greetd --config /etc/crema/greetd.toml`. The system's `/etc/greetd/config.toml` is never touched, and
   switching between Crema and another greetd greeter is one enable/disable.

## Installing the service

    cargo build --release --locked
    sudo contrib/dev-install.sh --with-service --with-polkit

This installs the binaries, the greetd configuration `/etc/crema/greetd.toml`, and the service file for the init
system it detects (set `INIT=systemd` or `INIT=openrc` to choose). It enables nothing and starts nothing; it
prints the commands. An existing `/etc/crema/greetd.toml` or `/etc/conf.d/crema` is never overwritten.

### systemd

    sudo systemctl disable greetd          # if it was your display manager
    sudo systemctl enable crema            # crema.service becomes display-manager.service
    sudo systemctl start crema             # stops greetd.service (Conflicts=) and takes over

`enable` refuses when `display-manager.service` already points elsewhere: disable the other one first, or add
`--force`. Starting the service ends the running graphical session, as any display manager switch does.

Go back: `sudo systemctl disable crema && sudo systemctl enable greetd && sudo systemctl start greetd`.

### OpenRC

    sudo rc-update del greetd default      # if it was your display manager
    sudo rc-update add crema default
    sudo rc-service greetd stop; sudo rc-service crema start

Settings are in `/etc/conf.d/crema` (`greetd_bin`, `crema_config`, `crema_log`). The script uses
`supervise-daemon` and respawns after one second, giving up after five failures within 30 seconds, like the
systemd unit. Gentoo ships no OpenRC script for greetd itself, so this one stands alone.

## The files

| File | Installed as | What it is |
|---|---|---|
| `contrib/systemd/crema.service` | `/etc/systemd/system/crema.service` (packages: `/usr/lib/systemd/system/`) | Runs greetd with Crema's config; conflicts with `greetd.service` and the getty on the greeter's VT; `Alias=display-manager.service` |
| `contrib/openrc/crema.initd`, `crema.confd` | `/etc/init.d/crema`, `/etc/conf.d/crema` | The OpenRC equivalent |
| `contrib/greetd/crema-greetd.toml.in` | `/etc/crema/greetd.toml` | greetd's configuration for Crema: its own runfile, the VT (7) and the greeter command and user. `crema-autologin` adds its `[initial_session]` block here ([autologin](#autologin)) |

The VT is set in `/etc/crema/greetd.toml`. The systemd unit conflicts with `getty@tty7.service`, so if you change the
VT, change that line too (a test checks that the two agree in the repository).

## Autologin

greetd's `[initial_session]` logs a named user straight into a session **without asking for a password**,
instead of starting the greeter. It is a **one-shot per boot, not autologin on every login**: greetd creates
its runfile (`/run/crema-greetd.run` in Crema's config) when it starts that session, so after logout — or a
greetd restart — `[default_session]` runs and the greeter appears. That is deliberate: otherwise logging out
would immediately log you back in, and a failing session could put greetd in a loop. Rebooting clears `/run`,
so the session autologins again on the next boot.

The typical use is a **live ISO**: the live user is created at boot and should land directly in the desktop,
while logging out still brings back the greeter (to choose another user or session, or change language and
keyboard layout) and rebooting starts the live desktop again. Use this only where passwordless login is
intended.

`crema-autologin` manages the `[initial_session]` block in `/etc/crema/greetd.toml` (between marker lines)
and builds the command with the X11 wrapper and session environment when needed:

    sudo crema-autologin status                              # exit 0 when on, 1 when off
    sudo crema-autologin enable --user NAME [--session ID]   # enable for NAME
    sudo crema-autologin disable                             # remove Crema's block

`--session` takes an id as the greeter lists it (`plasma`, `x11:xfce`, `default`); without it,
`sessions.default` from `/etc/crema/crema.toml` or the first session is used. Every word of the command is
shell-quoted, since greetd runs session commands through the user's shell. Autologin as root is refused, and
an `[initial_session]` somebody wrote by hand is never replaced.

The change takes effect the next time greetd starts, and only while the runfile is absent. If the service is
already running when you enable autologin, apply it with
`sudo rm -f /run/crema-greetd.run && sudo systemctl restart crema`. Removing that runfile and restarting the
service is also how you trigger autologin again later in the same boot.

## Environment variables for the greeter

greetd does not hand its own environment (or the service's) to the greeter. To set one for Crema, put it in the
command in `/etc/crema/greetd.toml`:

    command = "env CREMA_CAGE_LOG= LIBSEAT_BACKEND=seatd /usr/local/bin/crema-greeter-session"

## Logs

- systemd: `journalctl -u crema -b` (greetd and PAM)
- OpenRC: `/var/log/crema-greetd.log`
- both: `/var/cache/crema/greeter.log` (Crema) and `/var/cache/crema/cage.log` (Cage and the graphics stack)

## Notes for packagers

- Install the unit under `/usr/lib/systemd/system/` and leave enabling to the administrator or the distribution's
  presets, as cosmic-greeter does. Fill in `@BINDIR@` and `@GREETER_USER@` in the greetd config template.
- The greeter user needs a home directory and, for the power buttons, the polkit rule from
  `contrib/50-crema-greeter.rules.in`. cosmic-greeter creates its user and directories with `sysusers.d` and
  `tmpfiles.d` files; the same works here if Crema should get a user of its own instead of sharing `greetd`'s.
- Fonts and a cursor theme are distribution dependencies, not part of Crema.

When something does not start: [troubleshooting](troubleshooting.md).
