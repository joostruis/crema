#!/bin/sh
# Tests crema-x11-session with fake xinit, xauth and mcookie programs. No root, no X server.
set -u
here=$(cd "$(dirname "$0")" && pwd)
wrapper="$here/crema-x11-session"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fails=0

ok()   { echo "ok   - $1"; }
fail() { echo "FAIL - $1"; fails=$((fails + 1)); }
check() { if [ "$2" = "$3" ]; then ok "$1"; else fail "$1 (expected '$2', got '$3')"; fi; }

setup() { # $1 = case dir
    mkdir -p "$1/bin" "$1/log" "$1/run" "$1/socks"
    cat > "$1/bin/xinit" <<'FAKE'
#!/bin/sh
: > "$FAKE_LOG_DIR/xinit.args"
for a in "$@"; do printf '%s\n' "$a" >> "$FAKE_LOG_DIR/xinit.args"; done
echo "$XAUTHORITY" > "$FAKE_LOG_DIR/xinit.xauthority"
stat -c %a "$XAUTHORITY" > "$FAKE_LOG_DIR/xinit.mode" 2>/dev/null || true
exit "${FAKE_XINIT_STATUS:-0}"
FAKE
    cat > "$1/bin/xauth" <<'FAKE'
#!/bin/sh
echo "$@" >> "$FAKE_LOG_DIR/xauth.args"
FAKE
    cat > "$1/bin/mcookie" <<'FAKE'
#!/bin/sh
echo "0123456789abcdef0123456789abcdef"
FAKE
    cat > "$1/bin/my-session" <<'FAKE'
#!/bin/sh
exit 0
FAKE
    chmod +x "$1/bin/xinit" "$1/bin/xauth" "$1/bin/mcookie" "$1/bin/my-session"
}

run() { # $1 = case dir, then VAR=value pairs, then the wrapper arguments after a literal --
    d=$1; shift
    vars=
    while [ "$1" != "--" ]; do vars="$vars $1"; shift; done
    shift
    # shellcheck disable=SC2086
    env -u XDG_VTNR "PATH=$d/bin:/usr/bin:/bin" "FAKE_LOG_DIR=$d/log" "XDG_RUNTIME_DIR=$d/run" \
        "CREMA_X11_SOCKET_DIR=$d/socks" "CREMA_X11_LOCK_PREFIX=$d/socks/lock" $vars \
        /bin/sh "$wrapper" "$@" >"$d/out" 2>"$d/err"
}

args_of() { tr '\n' ' ' < "$1/log/xinit.args" | sed 's/ $//'; }

# 1. A normal start on VT 3: xinit gets the client by path, the display, the VT, keeptty and the cookie file.
c=$tmp/basic; setup "$c"
run "$c" XDG_VTNR=3 -- my-session --flag
check "start: exit status" 0 $?
auth=$(cat "$c/log/xinit.xauthority")
check "start: xinit command line" "$c/bin/my-session --flag -- :0 vt3 -keeptty -auth $auth -nolisten tcp" "$(args_of "$c")"
case "$auth" in "$c"/run/crema-xauth.*) ok "start: the authority file is in the runtime dir" ;; *) fail "start: the authority file is in the runtime dir ($auth)" ;; esac
check "start: the authority file is private" 600 "$(cat "$c/log/xinit.mode")"
check "start: the cookie is registered for the display" "-q -f $auth add :0 . 0123456789abcdef0123456789abcdef" "$(cat "$c/log/xauth.args")"
[ -z "$(ls "$c/run")" ] && ok "start: the authority file is removed on exit" || fail "start: the authority file is removed on exit"

# 2. Without a VT number there is no vt argument.
c=$tmp/novt; setup "$c"
run "$c" -- my-session
auth=$(cat "$c/log/xinit.xauthority")
check "no VT: xinit command line" "$c/bin/my-session -- :0 -auth $auth -nolisten tcp" "$(args_of "$c")"
c=$tmp/badvt; setup "$c"
run "$c" XDG_VTNR=seven -- my-session
auth=$(cat "$c/log/xinit.xauthority")
check "a non-numeric VT is ignored" "$c/bin/my-session -- :0 -auth $auth -nolisten tcp" "$(args_of "$c")"

# 3. Displays that are taken are skipped.
c=$tmp/busy; setup "$c"; : > "$c/socks/X0"; : > "$c/socks/lock1-lock"
run "$c" -- my-session
case "$(args_of "$c")" in *" -- :2 "*) ok "display: :0 (socket) and :1 (lock file) are skipped" ;; *) fail "display: :0 and :1 are skipped ($(args_of "$c"))" ;; esac

# 4. Arguments with spaces stay single arguments.
c=$tmp/spaces; setup "$c"
run "$c" -- my-session "two words" "it's"
check "arguments: spaces and quotes survive" "2" "$(grep -c -x -e 'two words' -e "it's" "$c/log/xinit.args")"

# 5. Errors.
c=$tmp/noarg; setup "$c"
run "$c" --; check "no command: usage error" 2 $?
c=$tmp/nocmd; setup "$c"
run "$c" -- no-such-program-here; check "unknown command: 127" 127 $?
grep -q "command not found" "$c/err" && ok "unknown command: says so" || fail "unknown command: says so"
c=$tmp/option; setup "$c"
run "$c" -- --version; check "a leading option is refused" 2 $?
c=$tmp/noxinit; setup "$c"; rm "$c/bin/xinit"
run "$c" CREMA_XINIT=no-such-xinit -- my-session; check "missing xinit: 127" 127 $?
grep -q "needs xinit, xauth and mcookie" "$c/err" && ok "missing xinit: says what is needed" || fail "missing xinit: says what is needed"
c=$tmp/nocookie; setup "$c"; printf '#!/bin/sh\nexit 1\n' > "$c/bin/mcookie"
run "$c" -- my-session; check "no cookie: refuses to start an unprotected X server" 1 $?
[ -e "$c/log/xinit.args" ] && fail "no cookie: xinit must not run" || ok "no cookie: xinit must not run"
[ -z "$(ls "$c/run")" ] && ok "no cookie: the authority file is removed" || fail "no cookie: the authority file is removed"

# 6. xinit's exit status is the session's, and XAUTHORITY is cleaned up on startup failure.
c=$tmp/status; setup "$c"
run "$c" FAKE_XINIT_STATUS=7 -- my-session; check "exit status of the session is passed on" 7 $?
[ -z "$(ls "$c/run")" ] && ok "failure: the authority file is removed" || fail "failure: the authority file is removed"

# 7. SIGTERM is forwarded to xinit and XAUTHORITY is removed.
c=$tmp/sigterm; setup "$c"
cat > "$c/bin/xinit" <<'FAKE'
#!/bin/sh
trap ': > "$FAKE_LOG_DIR/xinit.termed"; exit 0' TERM
: > "$FAKE_LOG_DIR/xinit.started"
while :; do sleep 1; done
FAKE
chmod +x "$c/bin/xinit"
env -u XDG_VTNR "PATH=$c/bin:/usr/bin:/bin" "FAKE_LOG_DIR=$c/log" "XDG_RUNTIME_DIR=$c/run" \
    "CREMA_X11_SOCKET_DIR=$c/socks" "CREMA_X11_LOCK_PREFIX=$c/socks/lock" \
    /bin/sh "$wrapper" my-session >"$c/out" 2>"$c/err" &
wpid=$!
i=0
while [ ! -e "$c/log/xinit.started" ] && [ "$i" -lt 50 ]; do sleep 0.05; i=$((i + 1)); done
kill -TERM "$wpid" 2>/dev/null
wait "$wpid"
check "sigterm: wrapper exits 143" 143 $?
[ -e "$c/log/xinit.termed" ] && ok "sigterm: xinit received TERM" || fail "sigterm: xinit received TERM"
[ -z "$(ls "$c/run")" ] && ok "sigterm: the authority file is removed" || fail "sigterm: the authority file is removed"

if [ "$fails" -eq 0 ]; then echo "all x11 wrapper tests passed"; else echo "$fails x11 wrapper test(s) failed"; fi
[ "$fails" -eq 0 ]
