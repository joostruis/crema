# Troubleshooting

Where to look first:

| What | Where |
|---|---|
| Crema's own log (the last run is `greeter.log.1`) | `/var/cache/crema/greeter.log`, mode 0600, so `sudo cat` it |
| Cage, wlroots and the graphics stack | `/var/cache/crema/cage.log` |
| greetd and PAM | systemd: `journalctl -u crema -b` (or `-u greetd`); OpenRC: `/var/log/crema-greetd.log` |
| A report to send along | `sudo sh contrib/diagnose.sh` (saved as `/tmp/crema-diagnose.txt`) |

Under greetd the greeter's own output does **not** reach the journal, which is why Crema writes its log file.
The first lines of `greeter.log` name the running binary (`crema-greeter 0.1.0 from /usr/local/bin/crema-greeter
(modified ...)`) and the start-up steps with their timings. `logging.level = "debug"` and
`logging.dependencies = "info"` give more.

## The fallback greeter

Crema is built so that a failure never leaves the screen dead:

    greetd -> contrib/crema-greeter-session -> cage -> crema-greeter
                       |
                       +-- on any failure -> agreety (greetd's text greeter), same VT

`crema-greeter-session` is a small POSIX shell script (greetd's `default_session.command`). Cage passes through the
greeter's exit status (and `128+N` if it died from signal N). Status 0 means a login happened and a session was
started; anything else — including a missing `cage` binary (127) — starts `agreety --cmd /bin/sh` on the same VT. A
stop signal from greetd is passed on to Cage and does not trigger the fallback. Cage runs with `-s`, so Ctrl+Alt+F2
and friends reach another VT even while the greeter is up.

Cage's own output (wlroots, DRM, EGL, libseat) goes to `/var/cache/crema/cage.log` (previous run `.1`, mode 0600),
so the console shows only the failure message and the text greeter. `CREMA_CAGE_LOG=` (empty) leaves it on the
console; an unwritable location is ignored. Wrapper overrides: `CREMA_GREETER`, `CREMA_CAGE_ARGS` (default `-s`),
`CREMA_FALLBACK` (default `agreety`), `CREMA_FALLBACK_CMD` (default `/bin/sh`), and `LIBSEAT_BACKEND`.
`contrib/test-session-wrapper.sh` tests the fallback with fake `cage` and `agreety` programs as part of `cargo test`.

### Exit statuses

Only under greetd (`GREETD_SOCK` set); in mock mode you get an on-screen message instead.

| Status | Meaning |
|---|---|
| 0 | Login succeeded, greetd starts the session |
| 1 | The window could not be created |
| 2 | No login users found (check `users.hide`, `/etc/passwd`, UID range) |
| 3 | No sessions found in `sessions.dirs` or `sessions.x11_dirs` |
| 4 | Nothing was drawn within `greeter.startup_timeout_secs` (default 20; 0 disables) |
| 101 | A panic (also logged) |

Cases 2 and 3 still let the fallback log people in: `agreety` asks for a username, so it also works for accounts
Crema does not list (LDAP, hidden users).

### What Crema does not control

- **Multiple monitors.** Cage decides. By default it extends one layout across all outputs; use
  `CREMA_CAGE_ARGS="-s -m last"` to use only the last connected output.
- **HiDPI.** Cage does not set an output scale, so a 4K screen may show a small greeter. Raise the sizes in your
  theme (`font.base_size`, `font.clock_size`, `layout.card_width`, `layout.avatar_size`); a global `greeter.scale`
  setting is not implemented yet.
- **greetd restarting.** greetd stops the greeter when it restarts, so there is nothing to recover inside the
  greeter. If the connection drops during a login attempt, the UI shows "Login unavailable" and the next attempt
  connects again.

## greetd itself will not start

If the journal shows no `crema` lines at all and greetd fails on its own, the base system is the problem. Prove it
by temporarily using `command = "agreety --cmd /bin/sh"` in the greetd configuration: it fails the same way.

**`pam_acct_mgmt: AUTHINFO_UNAVAIL`**, and `su -s /bin/sh -c id greetd` says "Authentication service cannot retrieve
authentication info". PAM cannot read the greeter user's account data. The usual cause is a system user with a line in
`/etc/passwd` but none in `/etc/shadow` (seen with users created by *entities*, GECOS "Created by entities"):

    sudo awk -F: '$1=="greetd"{print $1,$2,$3}' /etc/shadow   # prints nothing when the entry is missing
    sudo pwconv                                               # adds missing shadow entries
    sudo chage -E -1 greetd                                   # only if the account has expired
    sudo systemctl restart greetd

A successful start shows the greeter on greetd's VT. Over SSH, switch the console to it with `sudo chvt N` (N is
`vt` in the `[terminal]` section of the greetd configuration, 7 for Crema's own service).

After systemd's start limit ("Start request repeated too quickly") a unit can refuse to start until
`sudo systemctl reset-failed <unit>`. That command says "Unit ... not loaded" when systemd has already dropped the
failed unit: then a plain `restart` is enough (do not chain the two with `&&`).

## Login problems

**`Login unavailable: a session is already being configured`** (builds from before the cancel fix). greetd has one
global slot for "the session being configured". An error leaves it occupied until the client sends `CancelSession`,
and a disconnect does not clear it, so after one failed attempt every later attempt failed. Current builds cancel
after every error and clear the slot before each new attempt. `sudo systemctl restart greetd` clears it on an old
build.

**The account gets locked after a few wrong passwords.** Your PAM stack may use `pam_faillock`:
`faillock --user NAME --reset`.

**The Caps Lock warning or the keyboard layout name does not show.** Both come from what the compositor reports. The
layout name stays hidden until the Wayland backend has a keymap.

## The power buttons fail

The card says why ("Shut down failed: systemctl failed (exit status: 1): Interactive authentication required."), and
so does `greeter.log`. That message means polkit refused the greeter user, which cannot answer a password prompt.
Install the rule: `sudo contrib/dev-install.sh --with-polkit`. An open SSH session counts as another session, which
makes logind ask for the stricter `...-multiple-sessions` actions; the rule covers both. To see what polkit says about
the running greeter (exit status 0 means allowed):

    for a in power-off power-off-multiple-sessions reboot suspend; do
        sudo pkcheck --action-id org.freedesktop.login1.$a --process $(pgrep -x crema-greeter); echo "$a -> exit $?"
    done

## The graphical greeter does not appear

If after about 20 seconds the text greeter shows up, that is the start-up watchdog (exit status 4). `greeter.log` says
how far the greeter got and where it was stuck:

    [412 ms] configuration loaded
    [530 ms] starting the toolkit
    [1810 ms] toolkit running, opening the window
    [1950 ms] building the view
    [2300 ms] first frame drawn          (missing here when it hangs)
    ERROR ... no window after 20s (last step: toolkit running, opening the window) ...

To catch it while it is stuck, switch the watchdog off, reproduce, and collect a report:

    sudo sed -i 's/^startup_timeout_secs = .*/startup_timeout_secs = 0/' /etc/crema/crema.toml
    sudo systemctl restart crema        # wait 30 seconds
    sudo sh contrib/diagnose.sh

Then restore `startup_timeout_secs = 20`. Useful to know: does a second start (warm caches) draw the greeter quickly,
and does it only stall right after the machine has booted?

An X11 session that does not start: `~/.xsession-errors` and the Xorg log (`/var/log/Xorg.*.log`, or
`~/.local/share/xorg/`) say why. The wrapper (`crema-x11-session`) needs `xinit`, `xauth` and `mcookie`.

## Messages that are not failures

As long as the greeter appears:

- Console text while greetd starts, `unable to set working directory: No such file or directory (os error 2)`:
  greetd's own message. The greeter user's home directory does not exist (users created by *entities* get a home
  entry but no directory). `sudo install -d -o greetd -g greetd -m 0700 /var/lib/greetd` fixes it; the install
  script does this when the directory is missing.
- `[libseat] Could not connect to socket /run/seatd.sock`, `Backend 'seatd' failed to open seat, skipping`, then
  `Seat opened with backend 'logind'`: Cage's seat library tries seatd before logind. The wrapper sets
  `LIBSEAT_BACKEND=logind` on a systemd system without a seatd socket, which skips the attempt. Set
  `LIBSEAT_BACKEND` yourself (in greetd's `env ...` command) to choose another backend.
- Cage's own messages (DRM modes, `Software rendering detected ... Creating pixman renderer`) are in `cage.log`. The
  EGL and software-rendering lines are normal in a VM without 3D acceleration.
- `wgpu_hal::vulkan::instance: enumerate_adapters: Initialization of an object has failed`: no usable Vulkan driver;
  GPUI falls back to OpenGL.
- `Unable to fallback on default cursor icon 'left_ptr'`: the greeter user has no cursor theme. Install any cursor
  theme package; if it is not found, name it with `env XCURSOR_THEME=<name>` in greetd's command.
- `failed to load font ... "Inter"`: the theme lists fallbacks and picks the first installed family (the log says
  `font <name>`). With none installed GPUI falls back on its own; install a font such as Noto Sans.
- `Failed to load a font face ... malformed font`: a broken font file on the system, not Crema.

## A fix "has no effect"

Make sure the new binary is the one running: the log's `crema-greeter ... (modified ...)` line says which file ran
and when it was built. Compare checksums, which must be identical:

    sha256sum target/release/crema-greeter                       # on the build machine
    sha256sum ~/crema/target/release/crema-greeter /usr/local/bin/crema-greeter   # on the target

Run `cargo build --release --locked` on its own rather than chained after `cargo test`: when a test fails the chain
stops and the old release binary silently stays in place.
