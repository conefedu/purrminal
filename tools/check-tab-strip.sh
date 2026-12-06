#!/usr/bin/env bash
# Native X11 tab overflow, mouse/keyboard navigation and raw PTY isolation.
# Usage: BIN=/path/to/purrminal tools/check-tab-strip.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-tabcases.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xauth xdotool import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_TABS_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_TABS_TEST_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Use an authenticated display}"
xdpyinfo > "$out/display-info.txt"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-tab-fixture.XXXXXX")"
pid=""
cleanup() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; }; rm -rf -- "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE=640x500 TAB_PROBE="$tmp"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$tmp/probe.py" <<'PY'
import os, pathlib, tty
folder = pathlib.Path(os.environ["TAB_PROBE"])
count = folder / "launches"
with count.open("ab") as f:
    number = f.tell() + 1
    f.write(b"x")
label = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot",
         "Golf", "Hotel", "India", "Juliet"][number-1]
tty.setraw(0)
os.write(1, f"\x1b]0;{label}\x07{label.upper()} LIVE\r\n".encode())
with (folder / f"raw-{number}").open("ab", buffering=0) as f:
    while chunk := os.read(0, 128):
        f.write(chunk)
        os.write(1, chunk)
PY
python3 - "$tmp" "$(command -v python3)" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
print('version = 1\ndefault_profile = "local:probe"\n[[profiles]]\nid = "local:probe"\nname = "PTYP"\ntype = "local"\n[profiles.options]')
print('command = ' + json.dumps(sys.argv[2]))
print('args = ' + json.dumps([sys.argv[1]+'/probe.py']))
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
wait_for_count() {
 for _ in {1..30}; do
    if [[ -f "$tmp/raw-$1" ]]; then sleep .15; return; fi
    sleep .15
 done
 echo "PTY $1 never started" >&2; exit 1
}
key() { xdotool key --clearmodifiers "$1"; sleep .28; }
shot() {
 import -window "$window" -strip "$out/$1.png"
 convert "$out/$1.png" -crop "0x36+0+0" +repage "$out/$1-strip.png"
}
# Use strip-only OCR to distinguish the actual tab from terminal output.
has() {
    local psm
    for psm in 11 7; do
        if tesseract "$out/$1-strip.png" stdout --psm "$psm" 2>/dev/null |
            tr -d '[:space:]' | grep -Fi -- "${2// /}" >/dev/null; then
            return 0
        fi
    done
    return 1
}
need() { has "$1" "$2" || { echo "Missing '$2' on $1 tab strip" >&2; exit 1; }; }
not_on_strip() { if has "$1" "$2"; then echo "Unexpected '$2' on $1 tab strip" >&2; exit 1; fi; }
click_tab() {
 local x y
 read -r x y < <(tesseract "$out/$1-strip.png" stdout --psm 11 tsv 2>/dev/null |
    awk -F '\t' -v word="$2" 'tolower($12) == tolower(word) { print $7 + int($9 / 2), $8 + int($10 / 2); exit }')
 xdotool mousemove --window "$window" "$x" "$y" click 1
 sleep .35
}
type_into() {
 xdotool type --clearmodifiers "$2"; sleep .28
 test "$(cat "$tmp/raw-$1")" = "$2"
}

wait_for_count 1
for i in {2..8}; do key ctrl+shift+t; wait_for_count "$i"; done
shot overflow
need overflow 'Open profile'
need overflow Hotel
not_on_strip overflow Alpha
type_into 8 hotel_marker
# Mouse wheel over tabs reveals the first tab without selecting it or sending bytes.
xdotool mousemove --window "$window" 110 16 click --repeat 35 --delay 13 4; sleep .4
shot wheel_left
need wheel_left Alpha
# Rendering terminal output must not snap the manually scrolled strip back.
xdotool type --clearmodifiers _again; sleep .35
test "$(cat "$tmp/raw-8")" = hotel_marker_again
shot wheel_after_output
need wheel_after_output Alpha
click_tab wheel_after_output Alpha
type_into 1 alpha_marker
key ctrl+shift+Left
shot keyboard_wrap
need keyboard_wrap Hotel
need keyboard_wrap 'Open profile'
# Shrink another step; active tab and pinned controls should still be visible.
xdotool windowsize --sync "$window" 500 445; sleep .45
shot narrow
need narrow Hotel
need narrow 'Open profile'
# Click pinned Profiles and confirm no extra PTY. Escape restores the exact current PTY.
click_tab narrow Open
import -window "$window" -strip "$out/picker.png"
tesseract "$out/picker.png" stdout --psm 11 2>/dev/null | grep -Fqi 'Open a profile'
key Escape
test "$(cat "$tmp/launches")" = xxxxxxxx
test "$(cat "$tmp/raw-8")" = hotel_marker_again
# Click pinned Settings gear. Escape again and open a ninth tab via the pinned +.
read -r width < <(xdotool getwindowgeometry --shell "$window" | sed -n 's/^WIDTH=//p')
xdotool mousemove --window "$window" "$((width - 12))" 16 click 1; sleep .45
import -window "$window" -strip "$out/settings.png"
tesseract "$out/settings.png" stdout --psm 11 2>/dev/null | grep -Fqi 'Appearance'
key Escape
# The profile button's word bounds locate + to its left, independent of the window origin.
read -r x < <(tesseract "$out/narrow-strip.png" stdout --psm 11 tsv 2>/dev/null | awk -F '\t' 'tolower($12) == "open" { print $7; exit }')
xdotool mousemove --window "$window" "$((x - 25))" 16 click 1
wait_for_count 9
shot new_tab
need new_tab India
need new_tab 'Open profile'
type_into 9 india_marker
key ctrl+shift+s
wait_for_count 10
type_into 10 right_split
xdotool mousemove --window "$window" 100 110 click 1; sleep .35
xdotool type --clearmodifiers _left_split; sleep .3
test "$(cat "$tmp/raw-9")" = india_marker_left_split
test "$(cat "$tmp/raw-10")" = right_split
shot split
need split India
need split 'Open profile'
test "$(cat "$tmp/raw-1")" = alpha_marker
test "$(cat "$tmp/raw-8")" = hotel_marker_again
for i in {2..7}; do test ! -s "$tmp/raw-$i"; done
cmp "$tmp/config.before" "$PURRMINAL_CONFIG"
test ! -e "$PURRMINAL_CONFIG.lock"
echo 'PASS overflow, manual wheel, active tab visibility, pinned mouse controls, and exact PTY isolation'
