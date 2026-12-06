#!/usr/bin/env bash
# Physical X11 shortcut checks on a fresh display with a synthetic clipboard.
# Usage: BIN=/path/to/purrminal tools/check-paste-confirmation.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-paste-check.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xauth xdotool xclip xset import identify convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_PASTE_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_PASTE_TEST_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Use an authenticated display}"
xdpyinfo > "$out/display-info.txt"
xset r on
xset r rate 220 32
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-paste-fixture.XXXXXX")"
pid=""; clip=""
stop_clip() { [[ -z "$clip" ]] || { kill "$clip" 2>/dev/null || :; wait "$clip" 2>/dev/null || :; clip=""; }; }
stop() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; }; stop_clip; }
trap 'stop; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE=880x565 PASTE_PROBE="$tmp"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE

cat > "$tmp/probe.py" <<'PY'
import os, pathlib, select, tty
folder = pathlib.Path(os.environ["PASTE_PROBE"])
counter = folder / "launches"
with counter.open("ab") as f:
    number = f.tell() + 1
    f.write(b"x")
token = str(number)
tty.setraw(0)
os.write(1, f"PANE {number} READY\r\n".encode())
control = folder / (token + ".ctl")
with (folder / (token + ".raw")).open("ab", buffering=0) as f:
    while not (folder / (token + ".exit")).exists():
        if control.exists():
            code = control.read_text()
            control.unlink()
            os.write(1, {
                "bracket": b"\x1b[?2004hBRACKET ON\r\n",
                "alt": b"\x1b[?2004l\x1b[?1049hALT SCREEN\r\n",
                "normal": b"\x1b[?1049lNORMAL SCREEN\r\n",
            }[code])
        if select.select([0], [], [], 0.08)[0]:
            chunk = os.read(0, 128)
            if not chunk: break
            f.write(chunk)
PY
start() {
 local variant="$1"
 rm -f "$tmp/"*.raw "$tmp/"*.ctl "$tmp/"*.exit
 : > "$tmp/launches"
 if [[ "$variant" != reuse ]]; then
 python3 - "$tmp" "$(command -v python3)" "$variant" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
root, cmd, variant = sys.argv[1:]
print('version = 1\ndefault_profile = "local:probe"')
print('[terminal]\nscrollback_lines = 12000\ncopy_on_select = false')
if variant == 'disabled':
    print('warn_on_multiline_paste = false')
if variant == 'remapped':
    print('[hotkeys]\npaste = [["Ctrl-Enter"]]')
print('[[profiles]]\nid = "local:probe"\nname = "Probe shell"\ntype = "local"\n[profiles.options]')
print('command = ' + json.dumps(cmd))
print('args = ' + json.dumps([root+'/probe.py']))
PY
 fi
 cp "$PURRMINAL_CONFIG" "$tmp/config.before"
 "$bin" > "$out/$variant.app.log" 2>&1 & pid=$!
 local i; window=""
 for i in {1..80}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$pid" || { cat "$out/$variant.app.log"; exit 1; }
    sleep .25
 done
 test -n "$window"
 xdotool windowfocus --sync "$window"; sleep .5
}
key() { xdotool key --clearmodifiers "$1"; sleep .36; }
shot() { import -window "$window" -strip "$out/$1.png"; }
has_prompt() { tesseract "$out/$1.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]' | grep -Fi 'Pastemultiplelines' >/dev/null; }
prompt() { shot "$1"; if ! has_prompt "$1"; then echo "Missing confirmation in $1" >&2; exit 1; fi; }
no_prompt() { shot "$1"; if has_prompt "$1"; then echo "Unexpected confirmation in $1" >&2; exit 1; fi; }
set_clip() {
 stop_clip
 printf '%s' "$1" > "$tmp/expected.clip"
 xclip -selection clipboard -in -quiet < "$tmp/expected.clip" > "$out/xclip.log" 2>&1 & clip=$!
 local i
 for i in {1..24}; do
    if xclip -selection clipboard -out > "$tmp/current.clip" 2>/dev/null &&
        cmp -s "$tmp/expected.clip" "$tmp/current.clip"; then return; fi
    sleep .1
 done
 echo 'Could not load the synthetic clipboard' >&2; exit 1
}
bytes() {
 printf '%s' "$2" > "$tmp/expected.raw"
 if ! cmp "$tmp/$1.raw" "$tmp/expected.raw"; then
    echo "Unexpected raw PTY $1 bytes:" >&2; od -An -tx1 "$tmp/$1.raw" >&2; exit 1
 fi
}
wait_for() { local i; for i in {1..30}; do [[ ! -f "$tmp/$1.raw" ]] || return 0; sleep .16; done; exit 1; }
mode() { printf '%s' "$2" > "$tmp/control.tmp"; mv "$tmp/control.tmp" "$tmp/$1.ctl"; sleep .55; test ! -e "$tmp/$1.ctl"; }
unchanged() { cmp "$tmp/config.before" "$PURRMINAL_CONFIG"; test ! -e "$PURRMINAL_CONFIG.lock"; }


click_label() {
 local label="$1" image="$2" side="$3" x y
 shot "$image"
 if [[ "$label" == Save ]]; then
    # The dirty Save button has an accent border; avoid near-bottom OCR misses.
    local height
    height="$(identify -format '%h' "$out/$image.png")"
    y="$(convert "$out/$image.png" -crop "1x${height}+12+0" +repage txt:- |
        awk -F '[,:]' -v min="$((height/2))" '
            toupper($0) ~ /#4FA3FF/ && $2>min {if(!first) first=$2; last=$2}
            END {if(first) print int((first+last)/2)}')"
    [[ -n "$y" ]] || { echo "Save changes button not found in $image" >&2; exit 1; }
    xdotool mousemove --window "$window" 94 "$y"
    sleep .18
    xdotool click 1
    sleep .45
    return
 fi
 read -r x y < <(tesseract "$out/$image.png" stdout --psm 11 tsv 2>/dev/null |
    awk -F '\t' -v word="$label" -v side="$side" '
        tolower($12)==tolower(word) && (($7<210)==(side=="nav")) {
            print $7+int($9/2), $8+int($10/2); exit
        }') || {
    # Small buttons on the dark panel are sometimes omitted by whole-window OCR.
    local w h left
    read -r w h < <(identify -format '%w %h\n' "$out/$image.png")
    left=0
    if [[ "$side" == body ]]; then left=210; else w=210; fi
    convert "$out/$image.png" -crop "$((w-left))x${h}+${left}+0" +repage \
        -resize 300% -colorspace Gray -negate -contrast-stretch 1x1 "$tmp/ocr.png"
    read -r x y < <(tesseract "$tmp/ocr.png" stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' -v word="$label" -v left="$left" '
            tolower($12)==tolower(word) {
                print left+int(($7+$9/2)/3), int(($8+$10/2)/3); exit
            }') || { echo "Could not find $label in $image" >&2; exit 1; }
 }
 xdotool mousemove --window "$window" "$x" "$y"
 sleep .18
 xdotool click 1
 sleep .45
}
terminal_settings() {
 local w i
 w="$(xdotool getwindowgeometry --shell "$window" | awk -F= '$1=="WIDTH"{print $2}')"
 for i in {1..4}; do
    shot opened_settings
    if tesseract "$out/opened_settings.png" stdout --psm 11 2>/dev/null | grep -qi Appearance; then
        click_label Terminal terminal_nav nav
        return
    fi
    # Move in from the body so X11 delivers a fresh motion after each restart.
    xdotool mousemove --window "$window" "$((w-70))" 65
    sleep .16
    xdotool mousemove --window "$window" "$((w-18))" 18
    sleep .18
    xdotool mousedown 1
    sleep .09
    xdotool mouseup 1
    sleep .65
 done
 echo 'Settings did not open' >&2
 exit 1
}
saved_preference() {
 python3 - "$tmp/config.original" "$PURRMINAL_CONFIG" "$1" <<'PY'
import pathlib, sys, tomllib
old, new = [tomllib.loads(pathlib.Path(f).read_text()) for f in sys.argv[1:3]]
assert new["terminal"]["warn_on_multiline_paste"] is (sys.argv[3] == "true")
assert len(new["profiles"]) == len(old["profiles"]) == 1
old_profile, new_profile = old["profiles"][0], new["profiles"][0]
assert all(new_profile[k] == v for k, v in old_profile.items() if k != "options")
assert all(new_profile["options"][k] == v for k, v in old_profile["options"].items())
assert new["default_profile"] == old["default_profile"]
assert all(new["terminal"][k] == v for k, v in old["terminal"].items())
PY
}
check_settings_preference() {
 start default
 wait_for 1
 cp "$PURRMINAL_CONFIG" "$tmp/config.original"
 terminal_settings
 shot terminal_paste_settings
 click_label directly settings_direct body
 bytes 1 ''; unchanged
 key Escape
 set_clip $'live-one\nlive-two'; key ctrl+shift+v; no_prompt settings_live
 bytes 1 $'live-one\rlive-two'; unchanged
 stop

 # Nothing was saved: a new process must return to the safe default.
 start reuse; wait_for 1
 set_clip $'default-one\ndefault-two'; key ctrl+shift+v; prompt settings_unsaved_restart
 bytes 1 ''; key Escape
 terminal_settings
 click_label directly settings_before_save body
 click_label Save settings_save_off nav
 saved_preference false
 bytes 1 ''
 stop

 start reuse; wait_for 1
 set_clip $'persist-one\npersist-two'; key ctrl+shift+v; no_prompt settings_saved_off_restart
 bytes 1 $'persist-one\rpersist-two'
 terminal_settings
 click_label first settings_restore body
 click_label Save settings_save_on nav
 saved_preference true
 bytes 1 $'persist-one\rpersist-two'
 stop

 start reuse; wait_for 1
 set_clip $'safe-one\nsafe-two'; key ctrl+shift+v; prompt settings_saved_on_restart
 bytes 1 ''; key Escape; bytes 1 ''; stop
 echo 'PASS Settings switches live, saves only on request, preserves the profile, and restores the default safety behavior after restart'
}
if [[ "${PURRMINAL_PASTE_TEST_SETTINGS_ONLY:-}" == 1 ]]; then
 check_settings_preference
 exit
fi

start default
wait_for 1
key ctrl+shift+s; wait_for 2
test "$(cat "$tmp/launches")" = xx
set_clip 'plain'; key ctrl+shift+v
bytes 1 ''; bytes 2 'plain'
set_clip $'sample-one\nsample-two'
key shift+Insert; shot before_cancel
if ! has_prompt before_cancel; then
    if [[ "$(cat "$tmp/2.raw")" == $'plainsample-one\rsample-two' ]]; then
        echo 'Missing confirmation in before_cancel: multiline bytes reached the PTY' >&2
    else
        echo 'Missing confirmation in before_cancel, but old immediate bytes were not observed' >&2
    fi
    exit 1
fi
bytes 1 ''; bytes 2 'plain'
key Escape; no_prompt canceled
bytes 1 ''; bytes 2 'plain'
echo 'PASS default warning, single-line immediate paste and Escape cancellation'

set_clip $'snap-one\r\nsnap-two'
key ctrl+shift+v; prompt snapshot
set_clip $'changed-one\nchanged-two'
# Plain Enter cannot approve, even while an unrelated key is repeating.
key Return; prompt still_pending; bytes 2 'plain'
xdotool keydown Control_L keydown Return; sleep 1; xdotool keyup Return keyup Control_L; sleep .45
no_prompt accepted
bytes 1 ''; bytes 2 $'plainsnap-one\rsnap-two'
echo 'PASS confirmation uses the original snapshot and exact pane, once, without raw Enter leakage'

mode 2 bracket
set_clip $'trailing\n'
key ctrl+shift+v; prompt trailing_break
key ctrl+Return; no_prompt bracketed
expected=$'plainsnap-one\rsnap-two\033[200~trailing\r\033[201~'
bytes 2 "$expected"
mode 2 alt
set_clip $'alt-one\nalt-two'; key ctrl+shift+v; no_prompt alternate
expected+=$'alt-one\ralt-two'
bytes 2 "$expected"
mode 2 normal
set_clip $'closed-one\nclosed-two'; key ctrl+shift+v; prompt closing_target
touch "$tmp/2.exit"; sleep 1.4; no_prompt target_closed
bytes 1 ''; bytes 2 "$expected"
key ctrl+shift+t; wait_for 3
set_clip $'switch-one\nswitch-two'; key ctrl+shift+v; prompt switching_tab
xdotool mousemove --window "$window" 60 18 click 1; sleep .45; no_prompt switched_tab
bytes 1 ''; bytes 3 ''; unchanged
echo 'PASS trailing newline warning, exact bracket framing, alternate-screen bypass, and pane/tab cancellation'
stop

start disabled
wait_for 1
set_clip $'off-one\noff-two'
key ctrl+shift+v; no_prompt disabled
bytes 1 $'off-one\roff-two'; unchanged
stop

start remapped
wait_for 1
set_clip $'remap-one\nremap-two'
xdotool keydown Control_L keydown Return; sleep 1; xdotool keyup Return keyup Control_L; sleep .4
prompt remap_held
bytes 1 ''
key ctrl+Return; no_prompt remap_accepted
bytes 1 $'remap-one\rremap-two'; unchanged
echo 'PASS warning preference disabled path and remapped Paste cannot approve itself on key repeat'

check_settings_preference
