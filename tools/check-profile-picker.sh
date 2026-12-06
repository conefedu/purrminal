#!/usr/bin/env bash
# Actual Linux X11 shortcut, group label and raw PTY acceptance.
# Usage: BIN=/path/to/purrminal tools/check-profile-picker.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-picker-check.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xdotool xset import tesseract xauth python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_PICKER_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_PICKER_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for the test display}"
xdpyinfo > "$out/display-info.txt"
xset r on
xset r rate 220 32

tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-picker-fixture.XXXXXX")"
pid=""
stop() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; }; }
trap 'stop; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}
chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE=1280x740 PICKER_PROBE="$tmp"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE

cat > "$tmp/probe.py" <<'PY'
import os, sys, tty
folder, role = os.environ['PICKER_PROBE'], sys.argv[1]
with open(f'{folder}/launches', 'a') as log: log.write(f'{role}\n')
tty.setraw(0)
os.write(1, (role.upper() + ' TERMINAL READY\r\n').encode())
with open(f'{folder}/{role}-raw', 'ab', buffering=0) as log:
    while chunk := os.read(0, 128):
        log.write(chunk)
        os.write(1, chunk)
PY
write_config() {
 python3 - "$tmp" "$1" "$(command -v python3)" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
root, variant, command = sys.argv[1:]
print('version = 1\ndefault_profile = "local:workspace"')
if variant == 'custom':
    print('[hotkeys]\nprofile-selector = [["Alt-J", "Alt-U"]]')
for id, name in [('engineering', 'Engineering Team'), ('sandbox', 'Sandbox Lab')]:
    print(f'[[groups]]\nid = {json.dumps(id)}\nname = {json.dumps(name)}')
for id, name, group, role in (
    ('local:workspace','Workspace Shell',None,'base'),
    ('local:engineering','Shared Shell','engineering','engineering'),
    ('local:sandbox','Shared Shell','sandbox','sandbox'),
    ('local:duplicate','Conflict A','engineering','duplicate-a'),
    ('local:duplicate','Conflict B','sandbox','duplicate-b'),
):
    print(f'[[profiles]]\nid = {json.dumps(id)}\nname = {json.dumps(name)}\ntype = "local"')
    if group: print(f'group = {json.dumps(group)}')
    print('[profiles.options]')
    print('command = '+json.dumps(command))
    print('args = '+json.dumps([root+'/probe.py', role]))
PY
}
start() {
 write_config "$1"; cp "$PURRMINAL_CONFIG" "$tmp/config.before"; : > "$tmp/launches"
 rm -f -- "$tmp/"*-raw
 "$bin" > "$out/$1.app.log" 2>&1 & pid=$!
 for _ in {1..80}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$pid" || { cat "$out/$1.app.log"; exit 1; }
    sleep .25
 done
 [[ -n "$window" ]]
 xdotool windowfocus --sync "$window"
 sleep .75
 test "$(cat "$tmp/launches")" = base
}
key() { xdotool key --clearmodifiers "$1"; sleep .42; }
shot() { import -window "$window" -strip "$out/$1.png"; }
contains() {
 tesseract "$out/$1.png" stdout --psm 11 2>/dev/null |
    tr -d '[:space:]' | grep -Fi -- "${2// /}" >/dev/null
}
need() { contains "$1" "$2" || { echo "Missing '$2' in $1" >&2; exit 1; }; }
visible() { shot "$1"; need "$1" "Open a profile"; }
hidden() {
 shot "$1"
 if contains "$1" "Open a profile"; then echo "Chooser still open in $1" >&2; exit 1; fi
 need "$1" "$2 TERMINAL READY"
}
configuration_unchanged() { cmp "$PURRMINAL_CONFIG" "$tmp/config.before"; [[ ! -e "$PURRMINAL_CONFIG.lock" ]]; }

start default
key ctrl+shift+e
visible open
key ctrl+shift+e
hidden shortcut-closed BASE
xdotool type --clearmodifiers base_focus; sleep .3
grep -Fxq base_focus "$tmp/base-raw"
test "$(cat "$tmp/launches")" = base
echo 'PASS same default shortcut closes, sends no bytes and restores original PTY'

# Holding the opener also must not immediately close the chooser again.
xdotool keydown Control_L keydown Shift_L keydown e
sleep .9
xdotool keyup e keyup Shift_L keyup Control_L
sleep .45
visible chooser
need chooser 'Engineering Team'
need chooser 'Sandbox Lab'
key Down
key Down
shot same-name-groups
xdotool keydown Return; sleep 1.1; xdotool keyup Return; sleep .5
hidden opened-sandbox SANDBOX
test "$(printf 'base\nsandbox')" = "$(cat "$tmp/launches")"
if [[ -s "$tmp/sandbox-raw" ]]; then
    echo "Held Enter reached the new PTY (hex):" >&2
    od -An -tx1 "$tmp/sandbox-raw" >&2
    exit 1
fi
xdotool type --clearmodifiers sandbox_focus; sleep .3
grep -Fxq sandbox_focus "$tmp/sandbox-raw"
echo 'PASS visible groups distinguish same names, held Enter opens one exact profile and does not type into it'

key ctrl+shift+e
key Down; key Down; key Down
key Return
visible duplicate-blocked
need duplicate-blocked 'Duplicate ID'
test "$(printf 'base\nsandbox')" = "$(cat "$tmp/launches")"
key Escape
hidden escape-closed SANDBOX
xdotool type --clearmodifiers _escape; sleep .35
grep -Fxq sandbox_focus_escape "$tmp/sandbox-raw"
# A deliberate fresh, held Enter in the terminal must still produce repeats.
xdotool keydown Return; sleep 1.1; xdotool keyup Return; sleep .35
python3 - "$tmp/sandbox-raw" <<'PY'
from pathlib import Path
import sys
data = Path(sys.argv[1]).read_bytes()
assert data.startswith(b'sandbox_focus_escape\r') and data.count(b'\r') >= 3, data
PY
configuration_unchanged
echo 'PASS duplicates stay blocked; Escape and ordinary terminal repeat work in the same PTY'
# The full-config duplicate check must survive hiding the conflicting row.
cp "$tmp/sandbox-raw" "$tmp/sandbox-before-filter"
key ctrl+shift+e
key Left
visible ungrouped-only
need ungrouped-only 'Ungrouped'
if contains ungrouped-only 'Engineering Team' || contains ungrouped-only 'Sandbox Lab'; then exit 1; fi
# Click the visible Show all control via the OCR word location.
read -r x y < <(tesseract "$out/ungrouped-only.png" stdout --psm 11 tsv 2>/dev/null |
    awk -F '\t' 'tolower($12) ~ /^show(all)?$/ { print $7 + int($9 / 2), $8 + int($10 / 2); exit }')
xdotool mousemove --window "$window" "$x" "$y" click 1
sleep .42
visible group-cleared
need group-cleared 'All groups'
key Right
visible engineering-only
need engineering-only 'Conflict A'
if contains engineering-only 'Conflict B'; then exit 1; fi
key Down
key Return
visible filtered-duplicate-blocked
need filtered-duplicate-blocked 'Duplicate ID'
test "$(printf 'base\nsandbox')" = "$(cat "$tmp/launches")"
key Right
visible sandbox-only
need sandbox-only 'Conflict B'
if contains sandbox-only 'Conflict A'; then exit 1; fi
xdotool keydown Return; sleep 1.1; xdotool keyup Return; sleep .5
hidden filtered-opened-sandbox SANDBOX
test "$(printf 'base\nsandbox\nsandbox')" = "$(cat "$tmp/launches")"
# Old and new tabs share the synthetic probe file; neither should receive the held key.
cmp "$tmp/sandbox-raw" "$tmp/sandbox-before-filter"
configuration_unchanged
echo 'PASS mouse clears filtering; keys isolate exact groups; hidden duplicates stay blocked and Enter opens the visible target'
stop

start custom
key alt+j; key alt+u
visible custom-open
key ctrl+shift+e
visible default-shortcut-disabled
key alt+j
visible custom-prefix
key alt+u
hidden custom-closed BASE
xdotool type --clearmodifiers custom_focus; sleep .35
grep -Fxq custom_focus "$tmp/base-raw"
test "$(cat "$tmp/launches")" = base
configuration_unchanged
echo 'PASS remapped two-stroke shortcut toggles without sending its final stroke to the terminal'
