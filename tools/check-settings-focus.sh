#!/usr/bin/env bash
# Verify actual Settings keyboard focus with disposable config and a raw PTY.
# Usage: BIN=/path/to/purrminal tools/check-settings-focus.sh [OUT_DIR]
set -euo pipefail
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-focus-check.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin" || { echo "Build Tabby first or set BIN: $bin" >&2; exit 2; }
for tool in xdpyinfo xdotool import tesseract xauth python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Provide a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for this X11 test display}"
xdpyinfo > "$out/display-info.txt"
test_holds="${PURRMINAL_SETTINGS_TEST_HOLDS:-0}"
if [[ "$test_holds" == 1 ]]; then
    # Exercise the real server autorepeat on this disposable display.
    command -v xset >/dev/null
    xset r on
    xset r rate 200 25
fi
probe_python="$(command -v python3)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-focus-fixture.XXXXXX")"
pid=""
stop() {
 [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; }
}
trap 'stop; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_SIZE=1280x740
export PURRMINAL_CONFIG="$tmp/current.toml" FOCUS_LOG="$tmp/raw" FOCUS_START="$tmp/launches"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$tmp/probe.py" <<'PY'
import os, tty
with open(os.environ['FOCUS_START'], 'ab') as launch: launch.write(b'start\n')
tty.setraw(0)
os.write(1,b'FOCUS_TERMINAL_READY\r\n')
with open(os.environ['FOCUS_LOG'], 'ab', buffering=0) as log:
    while data := os.read(0,128):
        log.write(data)
        os.write(1,data)
PY
start() {
 [[ "${1:-default}" == custom ]] && printf 'version = 1\n[hotkeys]\nsettings = ["Ctrl-Shift-U"]\n' > "$PURRMINAL_CONFIG" || printf 'version = 1\n' > "$PURRMINAL_CONFIG"
 if [[ "${1:-default}" == fonts ]]; then
   printf 'version = 1\n[appearance]\nfont = "Missing Font Fixture"\nfont_size = 19.0\n' > "$PURRMINAL_CONFIG"
 fi
 cp "$PURRMINAL_CONFIG" "$tmp/config.before"
 : > "$FOCUS_LOG"; : > "$FOCUS_START"
 "$bin" -e "$probe_python" "$tmp/probe.py" > "$out/$1.app.log" 2>&1 & pid=$!
 for _ in {1..80}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$pid" || { cat "$out/$1.app.log"; exit 1; }
    sleep .25
 done
 [[ -n "$window" ]]
 xdotool windowfocus --sync "$window"
 sleep .65
}
key() { xdotool key --clearmodifiers "$1"; sleep .55; }
capture() { import -window "$window" -strip "$out/$1.png"; }
contains() { tesseract "$out/$1.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "${2// /}" >/dev/null; }
on() { capture "$1"; contains "$1" "Font size"; }
off() {
 capture "$1"
 if contains "$1" "Font size" || ! contains "$1" "FOCUS_TERMINAL_READY"; then
    echo "Expected the terminal to be visible in $1" >&2
    return 1
 fi
}
unchanged() { cmp "$PURRMINAL_CONFIG" "$tmp/config.before"; [[ ! -e "$PURRMINAL_CONFIG.lock" ]]; test "$(wc -l < "$FOCUS_START")" = 1; }
hold() {
 local chord="$1" state="$2" label="$3"
 xdotool keydown "$chord"
 sleep .52
 "$state" "${label}-held"
 sleep .31
 "$state" "${label}-held-again"
 xdotool keyup "$chord"
 sleep .25
 "$state" "${label}-released"
}
empty_input() {
 if [[ -s "$FOCUS_LOG" ]]; then
   echo "Unexpected bytes reached PTY during Settings hold:" >&2
   od -An -tx1 "$FOCUS_LOG" >&2
   return 1
 fi
}
start default
if [[ "$test_holds" == 1 ]]; then
    key ctrl+comma
    on before-escape-hold
    hold Escape off escape-hold
    empty_input
    hold ctrl+comma on open-hold
    empty_input
    hold ctrl+comma off close-hold
    empty_input
    unchanged
    echo 'PASS held Esc and Ctrl+, change Settings only once and send no PTY bytes'
fi
key ctrl+comma
on first-open
key ctrl+comma
off first-closed
xdotool type --clearmodifiers 'after_toggle'
sleep .35
grep -Fxq after_toggle "$FOCUS_LOG"
key ctrl+comma
on reopened
xdotool type --clearmodifiers 'must_not_reach_terminal'
key ctrl+shift+t
on after-hidden-shortcut
grep -Fxq after_toggle "$FOCUS_LOG"
unchanged
key Escape
off escape-closed
xdotool type --clearmodifiers '_after_escape'
sleep .35
grep -Fxq after_toggle_after_escape "$FOCUS_LOG"
unchanged
echo 'PASS default Settings toggle, Esc, terminal focus restored; no hidden tab opened and no PTY input leaked'
stop
start custom
key ctrl+shift+u
on rebound-open
key ctrl+comma
on unbound-remains-open
key ctrl+shift+u
off rebound-closed
xdotool type --clearmodifiers 'custom_focus_ready'
sleep .35
grep -Fxq custom_focus_ready "$FOCUS_LOG"
unchanged
echo 'PASS remapped Settings shortcut controls both directions and preserves original PTY'
# A release followed by another deliberate press still works for a remap.
if [[ "$test_holds" == 1 ]]; then
    hold ctrl+shift+u on custom-open-hold
    hold ctrl+shift+u off custom-close-hold
    grep -Fxq custom_focus_ready "$FOCUS_LOG"
    unchanged
    echo 'PASS holding a remapped Settings shortcut does not repeatedly toggle'
fi

# Optional real-window gate for the bilingual, non-editing section finder.
if [[ "${PURRMINAL_SETTINGS_TEST_FINDER:-0}" == 1 ]]; then
    stop
    start finder
    key ctrl+comma
    key ctrl+f
    capture finder-open; contains finder-open "Find settings section"
    xdotool type --clearmodifiers 'doesnotexist'
    key Return
    capture finder-empty; contains finder-empty "No matching settings sections"
    key ctrl+a
    xdotool type --clearmodifiers 'restore tabs'
    key Return
    capture finder-result; contains finder-result "Restore session"
    key ctrl+f
    xdotool type --clearmodifiers 'font'
    key Escape
    capture finder-cancel; contains finder-cancel "Restore session"
    unchanged; empty_input
    key Escape
    off finder-closed
    xdotool type --clearmodifiers 'after_finder'
    sleep .35
    grep -Fxq after_finder "$FOCUS_LOG"
    unchanged
    echo 'PASS Settings finder, empty Enter, selected section, cancel, unchanged config and PTY focus'
fi

# Optional real-window gate. The display must expose at least one public font.
if [[ "${PURRMINAL_SETTINGS_TEST_FONTS:-0}" == 1 ]]; then
    stop
    start fonts
    key ctrl+comma
    on font-start
    # Initial focus is the Settings surface. Eight navigation links, then Choose font.
    xdotool key --clearmodifiers --repeat 9 --delay 100 Tab
    key Return
    capture font-list
    contains font-list "Use font"
    key Down
    key Escape
    on font-cancelled
    unchanged
    # Cancelling returns to the launcher. Accepting applies live but does not save.
    key Return
    key Down
    key Return
    on font-applied
    unchanged
    key Tab
    key Return
    python3 - "$PURRMINAL_CONFIG" <<'PYFONT'
import sys, tomllib
with open(sys.argv[1], "rb") as f:
    appearance = tomllib.load(f)["appearance"]
assert appearance["font"] and appearance["font"] != "Missing Font Fixture", appearance
assert appearance["font_size"] == 19.0, appearance
PYFONT
    empty_input
    test "$(wc -l < "$FOCUS_START")" = 1
    echo 'PASS choosing a font previews without writing; explicit Save persists; no key reaches the PTY'
fi
