#!/usr/bin/env bash
# Actual Linux/X11 final output, read-only pane and child cleanup checks.
# Usage: BIN=/path/to/purrminal tools/check-keep-ended-pane.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-keep-pane.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xauth xdotool xclip import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_KEEP_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_KEEP_TEST_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Use an authenticated display}"
xdpyinfo > "$out/display-info.txt"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-keep-fixture.XXXXXX")"
pid=""; clip=""
stop_clip() { [[ -z "$clip" ]] || { kill "$clip" 2>/dev/null || :; wait "$clip" 2>/dev/null || :; clip=""; }; }
stop() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; }; stop_clip; }
trap 'stop; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE=880x565 KEEP_PROBE="$tmp"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE

cat > "$tmp/probe.py" <<'PY'
import os, pathlib, select, sys, tty
folder = pathlib.Path(os.environ["KEEP_PROBE"])
role = sys.argv[1]
(folder / (role + ".pid")).write_text(str(os.getpid()))
tty.setraw(0)
os.write(1, (role.upper() + " PANE READY\r\n").encode())
with (folder / (role + ".raw")).open("ab", buffering=0) as f:
    while not (folder / (role + ".end")).exists():
        if select.select([0], [], [], 0.08)[0]:
            chunk = os.read(0, 128)
            if not chunk: sys.exit(2)
            f.write(chunk)
            os.write(1, chunk)
os.write(1, b"FIRST KEEP MARKER\r\n")
for i in range(1, 46):
    os.write(1, f"Review line {i:02d}\r\n".encode())
os.write(1, b"FINAL KEEP MARKER\r\n")
sys.exit(7)
PY
start() {
 local role="$1"; rm -f "$tmp/"*.pid "$tmp/"*.raw "$tmp/"*.end
 python3 - "$tmp" "$(command -v python3)" "$role" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
root, cmd, variant = sys.argv[1:]
print('version = 1\ndefault_profile = ' + json.dumps('local:' + variant))
print('[hotkeys]\nclose-pane = [["Ctrl-Alt-W"]]')
for role, behavior in [('live','auto'), ('keep','keep'), ('close','close'), ('auto','auto')]:
    name = role.title() + ' shell'
    print(f'[[profiles]]\nid = "local:{role}"\nname = {json.dumps(name)}\ntype = "local"')
    print('behavior_on_session_end = '+json.dumps(behavior))
    print('[profiles.options]')
    print('command = ' + json.dumps(cmd))
    print('args = ' + json.dumps([root+'/probe.py', role]))
PY
 cp "$PURRMINAL_CONFIG" "$tmp/config.before"
 "$bin" > "$out/$role.app.log" 2>&1 & pid=$!
 local i; window=""
 for i in {1..80}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$pid" || { cat "$out/$role.app.log"; exit 1; }
    sleep .25
 done
 test -n "$window"
 xdotool windowfocus --sync "$window"; sleep .5
}
key() { xdotool key --clearmodifiers "$1"; sleep .35; }
shot() { import -window "$window" -strip "$out/$1.png"; }
has() {
 local needle="${2// /}"
 if tesseract "$out/$1.png" stdout --psm 11 2>/dev/null |
     tr -d '[:space:]' | grep -Fi -- "$needle" >/dev/null; then return 0; fi
 convert "$out/$1.png" -crop 880x26+0+34 +repage -resize 250% -negate -contrast-stretch 1%x1% png:- |
     tesseract stdin stdout --psm 7 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "$needle" >/dev/null
}
need() { has "$1" "$2" || { echo "Missing '$2' in $1" >&2; exit 1; }; }
absent() { if has "$1" "$2"; then echo "Unexpected '$2' in $1" >&2; exit 1; fi; }
wait_for() { local i; for i in {1..30}; do if [[ -f "$tmp/$1.raw" ]]; then return 0; fi; sleep .15; done; echo "$1 never started" >&2; exit 1; }
unchanged() { cmp "$tmp/config.before" "$PURRMINAL_CONFIG"; test ! -e "$PURRMINAL_CONFIG.lock"; }
exits() {
 local i; for i in {1..30}; do if ! kill -0 "$pid" 2>/dev/null; then return 0; fi; sleep .14; done
 echo 'Window did not exit after the last ordinary tab closed' >&2; exit 1
}
reaped() {
 local child i; child="$(cat "$tmp/$1.pid")"
 for i in {1..36}; do
    if [[ ! -e "/proc/$child/stat" ]]; then return 0; fi
    sleep .11
 done
 echo "Child $1 still has a process entry after PTY EOF" >&2; exit 1
}
pty_fds() {
 python3 - "$pid" <<'POSIX'
import os, pathlib, sys
count = 0
for fd in pathlib.Path(f"/proc/{sys.argv[1]}/fd").iterdir():
    try:
        target = os.readlink(fd)
    except FileNotFoundError:
        continue
    if target in ("/dev/ptmx", "/dev/pts/ptmx"):
        count += 1
print(count)
POSIX
}
set_clip() {
 stop_clip
 printf '%s' "$1" > "$tmp/clip.expected"
 xclip -selection clipboard -in -quiet < "$tmp/clip.expected" > "$out/xclip.log" 2>&1 & clip=$!
 local i; for i in {1..30}; do
    if xclip -selection clipboard -out > "$tmp/clip.out" 2>/dev/null &&
        cmp -s "$tmp/clip.expected" "$tmp/clip.out"; then return; fi
    sleep .1
 done
 exit 1
}

start keep; wait_for keep
open_pty_fds="$(pty_fds)"
test "$open_pty_fds" -gt 0
touch "$tmp/keep.end"; sleep 1.25
if ! kill -0 "$pid" 2>/dev/null; then echo 'Keep session exited the whole window after the child finished' >&2; exit 1; fi
shot kept
need kept 'Session ended'; need kept 'FINAL KEEP MARKER'
reaped keep
test "$(pty_fds)" -eq 0
xdotool mousemove --window "$window" 150 155 click --repeat 40 --delay 11 4; sleep .45
shot scrolled
need scrolled 'FIRST KEEP MARKER'
key ctrl+shift+a; key ctrl+shift+c
xclip -selection clipboard -out > "$out/copied.txt"
grep -Fq 'FIRST KEEP MARKER' "$out/copied.txt"
grep -Fq 'FINAL KEEP MARKER' "$out/copied.txt"
xdotool type --clearmodifiers ignored_text; sleep .3
key shift+Insert
shot readonly
absent readonly 'Paste multiple lines'
absent readonly 'ignored_text'
test ! -s "$tmp/keep.raw"
unchanged
key ctrl+shift+w; exits; stop
echo 'PASS sole Keep pane preserves output, scroll and copy, rejects input, reaps the child, and closes manually'

start live; wait_for live
xdotool type --clearmodifiers left_base; sleep .3
key ctrl+shift+e; key Down; key Tab; key Return
wait_for keep
set_clip $'discard-one\ndiscard-two'
key ctrl+shift+v; shot pending
need pending 'Paste multiple lines'
touch "$tmp/keep.end"; sleep 1.25
shot retained_split
need retained_split 'Session ended'; need retained_split 'FINAL KEEP MARKER'
need retained_split 'LIVE PANE READY'
absent retained_split 'Paste multiple lines'
reaped keep
test ! -s "$tmp/keep.raw"
test "$(cat "$tmp/live.raw")" = left_base
xdotool mousemove --window "$window" 100 130 click 1; sleep .35
xdotool type --clearmodifiers _next; sleep .3
test "$(cat "$tmp/live.raw")" = left_base_next
xdotool mousemove --window "$window" 530 125 click 1; sleep .28
key ctrl+alt+w
shot manually_closed_split
absent manually_closed_split 'Session ended'
need manually_closed_split 'LIVE PANE READY'
unchanged
stop
echo 'PASS mixed split retains only the ended grid, cancels its pending paste, and keeps the neighbor writable'

for role in close auto; do
    start "$role"; wait_for "$role"
    touch "$tmp/$role.end"; exits
    unchanged; stop
done
echo 'PASS explicit Close and Auto still close the last pane'
