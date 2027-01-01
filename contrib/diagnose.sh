#!/bin/sh
# Collects what is needed to understand a greeter problem (a stall, a black screen) into one report.
#
#   sudo sh contrib/diagnose.sh        # prints the report and saves it as /tmp/crema-diagnose.txt (mode 0600)
#
# Run it while the problem is happening: a stalled greeter is the interesting case, so switch the start-up
# watchdog off first (startup_timeout_secs = 0 in /etc/crema/crema.toml). Nothing secret is collected:
# passwords are never logged, and only a few environment variables of the greeter are shown.

set -u
out=${OUT:-/tmp/crema-diagnose.txt}

if [ "$(id -u)" -ne 0 ] && [ -z "${CREMA_DIAGNOSE_NONROOT:-}" ]; then
    echo "run this as root (sudo)" >&2
    exit 1
fi

section() { printf '\n===== %s =====\n' "$1"; }
uncomment() { sed -e '/^[[:space:]]*#/d' -e '/^[[:space:]]*$/d' "$1" 2>/dev/null; }

report() {
    section "system"
    date
    uname -srm
    grep -E '^(PRETTY_NAME|NAME|VERSION)=' /etc/os-release 2>/dev/null
    printf 'init: '; if [ -d /run/systemd/system ]; then systemctl --version 2>/dev/null | head -n 1; else echo "not systemd"; fi
    printf 'uptime: '; uptime 2>/dev/null
    printf 'load/cpus: %s / %s\n' "$(cut -d' ' -f1-3 /proc/loadavg 2>/dev/null)" "$(grep -c '^processor' /proc/cpuinfo 2>/dev/null)"

    section "processes"
    ps -eo pid,ppid,user,stat,pcpu,etime,wchan:22,args 2>/dev/null | grep -E 'PID|greetd|cage|crema|agreety' | grep -v 'grep -E'

    for pid in $(pgrep -x crema-greeter 2>/dev/null); do
        section "crema-greeter (pid $pid)"
        grep -E '^(State|Threads|VmRSS|Uid)' "/proc/$pid/status" 2>/dev/null
        echo "-- threads: count name state wait-channel"
        for t in /proc/$pid/task/*; do
            printf '%s %s %s\n' "$(cat "$t/comm" 2>/dev/null)" "$(awk '/^State/{print $2}' "$t/status" 2>/dev/null)" "$(cat "$t/wchan" 2>/dev/null)"
        done | sort | uniq -c | sort -rn | head -20
        echo "-- kernel stack of the main thread"
        head -n 12 "/proc/$pid/stack" 2>/dev/null || echo "(not available)"
        echo "-- current syscall: $(cat "/proc/$pid/syscall" 2>/dev/null)"
        echo "-- environment (selected)"
        tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null |
            grep -E '^(XDG_|WAYLAND_|DBUS_|LIBSEAT|WLR_|XCURSOR|MESA|VK_|LIBGL|EGL|LANG|LC_|HOME=|USER=|PATH=)'
        echo "-- open files by kind"
        ls -l "/proc/$pid/fd" 2>/dev/null | awk 'NR>1{print $NF}' | sed 's/[0-9][0-9][0-9]*/N/g' | sort | uniq -c | sort -rn | head -15
        if command -v strace >/dev/null 2>&1; then
            echo "-- strace, 3 seconds (last 50 lines)"
            timeout 3 strace -f -tt -p "$pid" 2>&1 | tail -n 50
        else
            echo "-- strace is not installed; with it this report shows exactly where the greeter waits"
        fi
    done

    for pid in $(pgrep -x cage 2>/dev/null); do
        section "cage (pid $pid)"
        ps -o pid,stat,pcpu,etime,wchan:22 -p "$pid" 2>/dev/null
    done

    section "login sessions"
    loginctl list-sessions --no-legend 2>/dev/null
    ls -ld /run/user/* /run/greetd* 2>/dev/null

    section "services"
    if [ -d /run/systemd/system ]; then
        systemctl status crema greetd --no-pager 2>&1 | head -n 30
        journalctl -u crema -u greetd -b --no-pager 2>/dev/null | tail -n 30
    else
        rc-status 2>/dev/null | grep -E 'crema|greetd|elogind|seatd|dbus'
        tail -n 30 /var/log/crema-greetd.log 2>/dev/null
    fi

    section "configuration"
    echo "-- /etc/crema/crema.toml"; uncomment /etc/crema/crema.toml
    echo "-- /etc/crema/greetd.toml"; uncomment /etc/crema/greetd.toml

    section "greeter.log (last 60 lines)"
    tail -n 60 /var/cache/crema/greeter.log 2>/dev/null
    section "cage.log (last 60 lines, without the mode list)"
    grep -v 'drm.c:1670' /var/cache/crema/cage.log 2>/dev/null | tail -n 60

    section "graphics, fonts, cursor"
    ls -l /dev/dri 2>/dev/null
    printf 'vulkan ICDs: '; ls /usr/share/vulkan/icd.d /etc/vulkan/icd.d 2>/dev/null | tr '\n' ' '; echo
    printf 'font families: '; fc-list : family 2>/dev/null | sort -u | wc -l
    printf 'cursor themes: '; ls -d /usr/share/icons/*/cursors 2>/dev/null | tr '\n' ' '; echo
}

report 2>&1 | tee "$out"
chmod 600 "$out" 2>/dev/null
echo
echo "Saved as $out"
