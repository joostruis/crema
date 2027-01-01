#!/bin/sh
# Installs Crema for a test in a VM. Not packaging: no dependency handling, nothing is enabled.
#
#   cargo build --release --locked
#   sudo contrib/dev-install.sh              # install
#   sudo contrib/dev-install.sh --with-polkit  # also allow the greeter user to power off/reboot/suspend
#   sudo contrib/dev-install.sh --with-service # also install the crema service (systemd or OpenRC) and its greetd config
#   sudo contrib/dev-install.sh --uninstall  # remove what this script installed
#
# Environment: PREFIX (default /usr/local), GREETER_USER (default: greetd or greeter, whichever exists),
# DESTDIR (stage into a directory instead of the real system; skips ownership changes),
# INIT (systemd or openrc; detected when not set).
# It never touches greetd's own configuration, and never enables or starts anything: it prints the commands.

set -eu

prefix=${PREFIX:-/usr/local}
dest=${DESTDIR:-}
root=$(cd "$(dirname "$0")/.." && pwd)

if [ -z "$dest" ] && [ "$(id -u)" -ne 0 ]; then
    echo "run this as root (or set DESTDIR to stage into a directory)" >&2
    exit 1
fi

uninstall=0
polkit=0
service=0
for arg in "$@"; do
    case "$arg" in
        --uninstall) uninstall=1 ;;
        --with-polkit) polkit=1 ;;
        --with-service) service=1 ;;
        *) echo "unknown option: $arg" >&2; exit 1 ;;
    esac
done

rule="$dest/etc/polkit-1/rules.d/50-crema-greeter.rules"

if [ "$uninstall" -eq 1 ]; then
    rm -f "$dest$prefix/bin/crema-greeter" "$dest$prefix/bin/crema-greeter-session" \
        "$dest$prefix/bin/crema-autologin" "$dest$prefix/bin/crema-x11-session" "$rule"
    rm -f "$dest/etc/systemd/system/crema.service" "$dest/etc/init.d/crema"
    rm -rf "$dest/usr/share/crema"
    echo "Removed the binaries, the service files and /usr/share/crema."
    echo "Kept on purpose: /etc/crema (your config, greetd.toml included), /etc/conf.d/crema and /var/cache/crema (state)."
    echo "Disable the service first if it was enabled (systemctl disable crema / rc-update del crema)."
    exit 0
fi

bin=$root/target/release/crema-greeter
autologin_bin=$root/target/release/crema-autologin
if [ ! -x "$bin" ] || [ ! -x "$autologin_bin" ]; then
    echo "build first: cargo build --release --locked" >&2
    exit 1
fi

user=${GREETER_USER:-}
if [ -z "$user" ]; then
    for u in greetd greeter; do
        if id -u "$u" >/dev/null 2>&1; then user=$u; break; fi
    done
fi
if [ -z "$user" ] && [ -z "$dest" ]; then
    echo "no 'greetd' or 'greeter' user found: install greetd first, or set GREETER_USER" >&2
    exit 1
fi
user=${user:-greeter}

install -Dm755 "$bin" "$dest$prefix/bin/crema-greeter"
install -Dm755 "$root/contrib/crema-greeter-session" "$dest$prefix/bin/crema-greeter-session"
install -Dm755 "$autologin_bin" "$dest$prefix/bin/crema-autologin"
install -Dm755 "$root/contrib/crema-x11-session" "$dest$prefix/bin/crema-x11-session"

install -dm755 "$dest/usr/share/crema/themes/wallpapers" "$dest/usr/share/crema/locales" "$dest/etc/crema"
install -m644 "$root"/themes/*.json "$dest/usr/share/crema/themes/"
install -m644 "$root"/themes/wallpapers/* "$dest/usr/share/crema/themes/wallpapers/"
install -m644 "$root"/locales/*.json "$dest/usr/share/crema/locales/"
if [ ! -e "$dest/etc/crema/crema.toml" ]; then
    install -m644 "$root/config/crema.toml.example" "$dest/etc/crema/crema.toml"
fi

if [ -z "$dest" ]; then
    # Users made by "entities" get a home entry but no directory; greetd then logs "unable to set working
    # directory" on every start. Only a missing directory under /var/lib is created.
    home=$(getent passwd "$user" | cut -d: -f6)
    case "$home" in
        /var/lib/?*)
            if [ ! -d "$home" ]; then
                install -d -o "$user" -g "$(id -gn "$user")" -m 0700 "$home"
                echo "Created the greeter user's home directory: $home"
            fi
            ;;
    esac
    install -d -o "$user" -g "$(id -gn "$user")" -m 0700 /var/cache/crema
else
    install -dm700 "$dest/var/cache/crema"
fi

if [ "$polkit" -eq 1 ]; then
    install -dm755 "$dest/etc/polkit-1/rules.d"
    sed "s/@GREETER_USER@/$user/" "$root/contrib/50-crema-greeter.rules.in" > "$rule"
    chmod 644 "$rule"
    echo "Installed the polkit rule for '$user': $rule"
fi

init=
if [ "$service" -eq 1 ]; then
    init=${INIT:-}
    if [ -z "$init" ]; then
        if [ -d /run/systemd/system ]; then
            init=systemd
        elif [ -x /sbin/openrc-run ] || [ -x /usr/sbin/openrc-run ]; then
            init=openrc
        fi
    fi
    case "$init" in
        systemd | openrc) ;;
        *) echo "cannot tell which init system this is: set INIT=systemd or INIT=openrc" >&2; exit 1 ;;
    esac

    # greetd's configuration for Crema. An existing one is yours: it is never overwritten.
    if [ ! -e "$dest/etc/crema/greetd.toml" ]; then
        sed -e "s|@BINDIR@|$prefix/bin|g" -e "s|@GREETER_USER@|$user|g" \
            "$root/contrib/greetd/crema-greetd.toml.in" > "$dest/etc/crema/greetd.toml"
        chmod 644 "$dest/etc/crema/greetd.toml"
    fi
    if [ "$init" = systemd ]; then
        install -Dm644 "$root/contrib/systemd/crema.service" "$dest/etc/systemd/system/crema.service"
        if [ -z "$dest" ] && command -v systemctl >/dev/null 2>&1; then
            systemctl daemon-reload || true
        fi
    else
        install -Dm755 "$root/contrib/openrc/crema.initd" "$dest/etc/init.d/crema"
        if [ ! -e "$dest/etc/conf.d/crema" ]; then
            install -Dm644 "$root/contrib/openrc/crema.confd" "$dest/etc/conf.d/crema"
        fi
    fi
    echo "Installed the $init service."
fi

if [ "$service" -eq 1 ] && [ "$init" = systemd ]; then
    cat <<MSG
Installed (greeter user: $user), with the crema service.

Switch the display manager over. This ends the current graphical session, as any display manager switch does:

    sudo systemctl disable greetd        # if it was enabled
    sudo systemctl enable crema          # add --force if display-manager.service already points elsewhere
    sudo systemctl start crema           # Conflicts= stops greetd.service

Go back:  sudo systemctl disable crema && sudo systemctl enable greetd && sudo systemctl start greetd
Logs: journalctl -u crema -b, and /var/cache/crema/greeter.log
MSG
elif [ "$service" -eq 1 ]; then
    cat <<MSG
Installed (greeter user: $user), with the crema service.

Switch the display manager over. This ends the current graphical session, as any display manager switch does:

    sudo rc-update del greetd default    # if it was enabled
    sudo rc-update add crema default
    sudo rc-service greetd stop; sudo rc-service crema start

Go back:  sudo rc-service crema stop; sudo rc-update del crema default; sudo rc-update add greetd default; sudo rc-service greetd start
Logs: /var/log/crema-greetd.log, and /var/cache/crema/greeter.log
MSG
else
    cat <<MSG
Installed (greeter user: $user).

Next, in /etc/greetd/config.toml change only [default_session] (keep the shipped [terminal] section):

    [default_session]
    command = "$prefix/bin/crema-greeter-session"
    user = "$user"

Or run this script again with --with-service to get a service of Crema's own instead.
Logs: journalctl -u greetd -b, and /var/cache/crema/greeter.log. If something does not start: docs/troubleshooting.md
MSG
fi
