#!/usr/bin/env bash
# Native X11: open a selected saved profile next to an isolated local PTY.
# Usage: BIN=/path/to/purrminal tools/check-profile-split.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-profile-split.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xauth xdotool xset import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_PROFILE_SPLIT_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_PROFILE_SPLIT_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Use an authenticated display}"
xdpyinfo > "$out/display-info.txt"
xset r on
xset r rate 220 32

tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-profile-split-fixture.XXXXXX")"
pid=""
cleanup() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; }; rm -rf -- "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE=880x565 SPLIT_PROBE="$tmp"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE

cat > "$tmp/probe.py" <<'PY'
import os, pathlib, select, sys, tty
folder = pathlib.Path(os.environ["SPLIT_PROBE"])
role = sys.argv[1]
counter = folder / f"{role}-count"
with counter.open("ab") as f:
    number = f.tell() + 1
    f.write(b"x")
token = f"{role}-{number}"
with (folder / "launches").open("a") as f:
    f.write(token+"\n")
tty.setraw(0)
os.write(1, f"\x1b]0;{role.title()} pane\x07{role.upper()} PANE READY\r\n".encode())
with (folder / (token + ".raw")).open("ab", buffering=0) as f:
    while not (folder / (token + ".exit")).exists():
        if select.select([0], [], [], 0.12)[0]:
            chunk = os.read(0, 128)
            if not chunk:
                break
            f.write(chunk)
            os.write(1, chunk)
PY
python3 - "$tmp" "$(command -v python3)" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
root, command = sys.argv[1:]
print('version = 1\ndefault_profile = "local:base"')
for id, name in [('engineering', 'Engineering Team'), ('sandbox', 'Sandbox Lab')]:
    print(f'[[groups]]\nid = {json.dumps(id)}\nname = {json.dumps(name)}')
for id, name, group, role in (
    ('local:base', 'Base session', None, 'base'),
    ('local:engineering', 'Shared shell', 'engineering', 'engineering'),
    ('local:sandbox', 'Shared shell', 'sandbox', 'sandbox'),
    ('local:duplicate', 'Conflict A', 'engineering', 'duplicate-a'),
    ('local:duplicate', 'Conflict B', 'sandbox', 'duplicate-b'),
):
    print(f'[[profiles]]\nid = {json.dumps(id)}\nname = {json.dumps(name)}\ntype = "local"')
    if group: print(f'group = {json.dumps(group)}')
    print('[profiles.options]')
    print('command = '+json.dumps(command))
    print('args = '+json.dumps([root+'/probe.py', role]))
PY
cp "$PURRMINAL_CONFIG" "$tmp/config.before"
"$bin" > "$out/app.log" 2>&1 & pid=$!
window=""
for _ in {1..80}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$pid" || { cat "$out/app.log"; exit 1; }
    sleep .25
done
test -n "$window"
xdotool windowfocus --sync "$window"
wait_for_pty() {
    for _ in {1..35}; do
        if [[ -f "$tmp/$1.raw" ]]; then sleep .2; return; fi
        sleep .15
    done
    echo "PTY $1 never started" >&2; exit 1
}
key() { xdotool key --clearmodifiers "$1"; sleep .33; }
shot() { import -window "$window" -strip "$out/$1.png"; }
has() { tesseract "$out/$1.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "${2// /}" >/dev/null; }
need() { has "$1" "$2" || { echo "Missing '$2' in $1" >&2; exit 1; }; }
open_picker() { key ctrl+shift+e; }
assert_launches() { local expected; expected="$(printf '%s\n' "$@")"; test "$(cat "$tmp/launches")" = "$expected"; }
type_into() { xdotool type --clearmodifiers "$2"; sleep .3; test "$(cat "$tmp/$1.raw")" = "$3"; }

wait_for_pty base-1
open_picker; key Tab; key Escape
assert_launches base-1
type_into base-1 base_marker base_marker

open_picker
key Right; key Right
# Hold the placement key: it must toggle exactly once despite X11 repeat.
xdotool keydown Tab; sleep 1; xdotool keyup Tab; sleep .3
key Down; key Return
shot duplicate
need duplicate 'Duplicate ID'
need duplicate 'Conflict B'
if has duplicate 'Conflict A'; then exit 1; fi
assert_launches base-1
key Up
shot chooser
need chooser 'Sandbox Lab'
xdotool keydown Return; sleep 1; xdotool keyup Return; sleep .3
wait_for_pty sandbox-1
assert_launches base-1 sandbox-1
test ! -s "$tmp/sandbox-1.raw"
type_into sandbox-1 right_marker right_marker
shot mixed_split
need mixed_split 'BASE PANE READY'
need mixed_split 'SANDBOX PANE READY'
# Check the messages really occupy different physical halves.
convert "$out/mixed_split.png" -crop 438x100+0+36 +repage "$out/left.png"
convert "$out/mixed_split.png" -crop 438x100+442+36 +repage "$out/right.png"
need left 'BASE PANE READY'
need right 'SANDBOX PANE READY'
test "$(cat "$tmp/base-1.raw")" = base_marker
echo 'PASS split opens the exact filtered saved profile beside the original, rejects hidden duplicates, and consumes held Enter'

# Ordinary split hotkey still creates the configured default. While its picker
# is open, end that exact pane via the disposable probe, leaving the others.
key ctrl+shift+s
wait_for_pty base-2
assert_launches base-1 sandbox-1 base-2
open_picker; key Tab; key Right; key Right
touch "$tmp/base-2.exit"; sleep 1.4
shot target_gone
need target_gone 'Target pane closed'
key Return
shot still_open
need still_open 'Target pane closed'
assert_launches base-1 sandbox-1 base-2
test "$(cat "$tmp/sandbox-1.raw")" = right_marker
test "$(cat "$tmp/base-1.raw")" = base_marker
test ! -s "$tmp/base-2.raw"
echo 'PASS underlying target exit neither retargets nor launches a session'

# A deliberate mouse change to New tab can launch the same row.
# This isolated fixture fixes the window at 880×565; the New tab
# button is the first placement control in the centered 570px card.
xdotool mousemove --window "$window" 267 130 click 1; sleep .4
key Return
wait_for_pty sandbox-2
assert_launches base-1 sandbox-1 base-2 sandbox-2
type_into sandbox-2 new_tab_marker new_tab_marker
shot new_tab
need new_tab 'SANDBOX PANE READY'
if has new_tab 'BASE PANE READY'; then exit 1; fi
test "$(cat "$tmp/sandbox-1.raw")" = right_marker
test "$(cat "$tmp/base-1.raw")" = base_marker
cmp "$tmp/config.before" "$PURRMINAL_CONFIG"
test ! -e "$PURRMINAL_CONFIG.lock"
echo 'PASS a deliberate mouse placement change opens a new tab, and configuration stays untouched'
