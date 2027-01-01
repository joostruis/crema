#!/bin/sh
# Tests crema-greeter-session with fake `cage` and `agreety` programs. No root, no display.
set -u
here=$(cd "$(dirname "$0")" && pwd)
wrapper="$here/crema-greeter-session"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fails=0

ok()   { echo "ok   - $1"; }
fail() { echo "FAIL - $1"; fails=$((fails + 1)); }
check() { if [ "$2" = "$3" ]; then ok "$1"; else fail "$1 (expected '$2', got '$3')"; fi; }
exists() { if [ -e "$2" ]; then ok "$1"; else fail "$1 (missing $2)"; fi; }
absent() { if [ ! -e "$2" ]; then ok "$1"; else fail "$1 (unexpected $2)"; fi; }

# $1 = case dir; creates fake binaries in $1/bin and logs in $1/log
setup() {
    mkdir -p "$1/bin" "$1/log"
    cat > "$1/bin/cage" <<'FAKE'
#!/bin/sh
echo "$@" > "$FAKE_LOG_DIR/cage.args"
echo "cage-says-out"
echo "cage-says-err" >&2
echo "${LIBSEAT_BACKEND-unset}" > "$FAKE_LOG_DIR/cage.libseat"
if [ -n "${FAKE_CAGE_SLEEP:-}" ]; then
    sleep "$FAKE_CAGE_SLEEP" &
    spid=$!
    trap 'echo term > "$FAKE_LOG_DIR/cage.term"; kill "$spid" 2>/dev/null; exit 143' TERM
    wait "$spid"
fi
exit "${FAKE_CAGE_STATUS:-0}"
FAKE
    cat > "$1/bin/agreety" <<'FAKE'
#!/bin/sh
echo "$@" > "$FAKE_LOG_DIR/agreety.args"
exit "${FAKE_AGREETY_STATUS:-0}"
FAKE
    chmod +x "$1/bin/cage" "$1/bin/agreety"
}

run() { # $1 = case dir; remaining args are VAR=value pairs for the wrapper's environment
    d=$1; shift
    env -u LIBSEAT_BACKEND "CREMA_CAGE_LOG=" "PATH=$d/bin:/usr/bin:/bin" "FAKE_LOG_DIR=$d/log" "$@" /bin/sh "$wrapper" >"$d/out" 2>"$d/err"
}

# 1. Cage exits 0: the greeter logged in; no fallback.
c=$tmp/success; setup "$c"
run "$c" FAKE_CAGE_STATUS=0; check "success: wrapper exits 0" 0 $?
check "success: cage runs the greeter with VT switching" "-s -- crema-greeter" "$(cat "$c/log/cage.args")"
absent "success: no fallback greeter" "$c/log/agreety.args"

# 2. Cage exits non-zero: fall back to the text greeter.
c=$tmp/failure; setup "$c"
run "$c" FAKE_CAGE_STATUS=1; check "failure: wrapper exits via the fallback" 0 $?
check "failure: fallback gets the default session command" "--cmd /bin/sh" "$(cat "$c/log/agreety.args")"
grep -q "graphical greeter failed (status 1)" "$c/err" && ok "failure: reason is logged" || fail "failure: reason is logged"

# 3. Greeter killed by a signal (Cage reports 128+N): also a failure.
c=$tmp/crash; setup "$c"
run "$c" FAKE_CAGE_STATUS=139
exists "crash (139): fallback started" "$c/log/agreety.args"

# 4. Cage not installed at all: status 127, fall back.
c=$tmp/nocage; setup "$c"; rm "$c/bin/cage"
env "CREMA_CAGE_LOG=" "PATH=$c/bin" "FAKE_LOG_DIR=$c/log" /bin/sh "$wrapper" >"$c/out" 2>"$c/err"
exists "no cage binary: fallback started" "$c/log/agreety.args"

# 5. The fallback's own exit status is the wrapper's.
c=$tmp/fbstatus; setup "$c"
run "$c" FAKE_CAGE_STATUS=2 FAKE_AGREETY_STATUS=7; check "fallback status is passed on" 7 $?

# 6. Environment overrides.
c=$tmp/env; setup "$c"
run "$c" FAKE_CAGE_STATUS=3 CREMA_GREETER=/opt/x/greeter "CREMA_CAGE_ARGS=-s -m last" CREMA_FALLBACK_CMD=/bin/bash
check "env: greeter and cage arguments" "-s -m last -- /opt/x/greeter" "$(cat "$c/log/cage.args")"
check "env: fallback command" "--cmd /bin/bash" "$(cat "$c/log/agreety.args")"

# 7. A signal at shutdown is forwarded to cage and does not trigger the fallback.
c=$tmp/signal; setup "$c"
env "CREMA_CAGE_LOG=" "PATH=$c/bin:/usr/bin:/bin" "FAKE_LOG_DIR=$c/log" FAKE_CAGE_SLEEP=30 /bin/sh "$wrapper" >"$c/out" 2>"$c/err" &
wpid=$!
i=0; while [ ! -e "$c/log/cage.args" ] && [ "$i" -lt 50 ]; do sleep 0.1 2>/dev/null || sleep 1; i=$((i + 1)); done
sleep 0.3 2>/dev/null || sleep 1
kill -TERM "$wpid"
wait "$wpid"; check "signal: wrapper exits 143" 143 $?
exists "signal: cage received TERM" "$c/log/cage.term"
absent "signal: no fallback after a stop" "$c/log/agreety.args"

# 8. Seat backend: logind directly on systemd without seatd; never override a choice; leave other systems alone.
c=$tmp/seat1; setup "$c"; mkdir "$c/systemd"
run "$c" "CREMA_SYSTEMD_DIR=$c/systemd" "CREMA_SEATD_SOCK=$c/no-seatd"
check "seat: systemd without seatd uses logind" logind "$(cat "$c/log/cage.libseat")"
c=$tmp/seat2; setup "$c"
run "$c" "CREMA_SYSTEMD_DIR=$c/not-systemd" "CREMA_SEATD_SOCK=$c/no-seatd"
check "seat: no systemd leaves the default alone" unset "$(cat "$c/log/cage.libseat")"
c=$tmp/seat3; setup "$c"; mkdir "$c/systemd"; : > "$c/seatd.sock"
run "$c" "CREMA_SYSTEMD_DIR=$c/systemd" "CREMA_SEATD_SOCK=$c/seatd.sock"
check "seat: a running seatd is respected" unset "$(cat "$c/log/cage.libseat")"
c=$tmp/seat4; setup "$c"; mkdir "$c/systemd"
run "$c" "CREMA_SYSTEMD_DIR=$c/systemd" "CREMA_SEATD_SOCK=$c/no-seatd" LIBSEAT_BACKEND=seatd
check "seat: a backend chosen by the admin wins" seatd "$(cat "$c/log/cage.libseat")"

# 9. Cage's output goes to a file, not the console; the failure message stays visible and says where to look.
c=$tmp/cagelog; setup "$c"
run "$c" FAKE_CAGE_STATUS=1 "CREMA_CAGE_LOG=$c/cage.log"
grep -q cage-says-out "$c/cage.log" && grep -q cage-says-err "$c/cage.log" && ok "cage log: both streams are in the file" || fail "cage log: both streams are in the file"
if grep -q cage-says "$c/out" "$c/err"; then fail "cage log: nothing leaks to the console"; else ok "cage log: nothing leaks to the console"; fi
grep -q "details are in $c/cage.log" "$c/err" && ok "cage log: the failure message names the file" || fail "cage log: the failure message names the file"
check "cage log: the file is private" 600 "$(stat -c %a "$c/cage.log")"

# 10. The previous run is kept; an unwritable location must not stop cage; an empty value leaves output on the console.
run "$c" FAKE_CAGE_STATUS=0 "CREMA_CAGE_LOG=$c/cage.log"
exists "cage log: the previous run is kept as .1" "$c/cage.log.1"
c=$tmp/cagelog2; setup "$c"
run "$c" FAKE_CAGE_STATUS=0 "CREMA_CAGE_LOG=$c/no-such-dir/cage.log"
check "cage log: an unwritable path does not stop cage" 0 $?
grep -q cage-says-err "$c/err" && ok "cage log: ...and its output stays on the console" || fail "cage log: ...and its output stays on the console"
c=$tmp/cagelog3; setup "$c"
run "$c" FAKE_CAGE_STATUS=0 "CREMA_CAGE_LOG="
grep -q cage-says-err "$c/err" && ok "cage log: empty value keeps output on the console" || fail "cage log: empty value keeps output on the console"

if [ "$fails" -eq 0 ]; then echo "all wrapper tests passed"; else echo "$fails wrapper test(s) failed"; fi
[ "$fails" -eq 0 ]
