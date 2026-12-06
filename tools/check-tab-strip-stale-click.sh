#!/usr/bin/env bash
# Native X11: a held tab click must not move to another tab after deletion.
# BIN=/path/to/purrminal tools/check-tab-strip-stale-click.sh [output-directory]
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
set -Eeuo pipefail
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [output-directory]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-stale-tab.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"; test -x "$bin"
for tool in xdpyinfo xauth xdotool import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use an isolated X11 display}"; : "${XAUTHORITY:?Use isolated X11 authority}"
variant="${PURRMINAL_STALE_CLICK_MODE:-both}"
case "$variant" in
    both)
        for mode in close body; do
            env BIN="$bin" PURRMINAL_STALE_CLICK_MODE="$mode" "$script" "$out/$mode"
        done
        exit 0;;
    close|body) ;;
    *) echo 'PURRMINAL_STALE_CLICK_MODE must be both, close, or body' >&2; exit 2;;
esac
xdpyinfo > "$out/display-info.txt"
export OMP_THREAD_LIMIT=1
fixture="$(mktemp -d "${TMPDIR:-/tmp}/tabby-stale-click-fixture.XXXXXX")"
pid=""
cleanup(){ if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi; rm -rf -- "$fixture"; }
trap cleanup EXIT
trap 'echo "FAIL $variant line $LINENO: $BASH_COMMAND" >&2' ERR
mkdir -p "$fixture"/{home,config,cache,data,runtime}; chmod 700 "$fixture/runtime"
export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config" XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data" XDG_RUNTIME_DIR="$fixture/runtime"
export PURRMINAL_CONFIG="$fixture/config.toml" PURRMINAL_SIZE=1000x560 STALE_PROBE="$fixture"
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
py=$(command -v python3)
cat > "$fixture/probe.py" <<'PY'
import os, pathlib, select, tty
p = pathlib.Path(os.environ['STALE_PROBE'])
for label in ('Alpha', 'Bravo', 'Charlie', 'Delta'):
    try:
        raw = (p / (label + '.raw')).open('xb', buffering=0)
    except FileExistsError:
        continue
    break
else:
    (p / 'unexpected-pty').touch()
    raise RuntimeError('unexpected fifth local fixture PTY')
tty.setraw(0)
os.write(1, f'\x1b]0;{label}\a{label.upper()} LIVE\r\n'.encode())
(p / (label + '.pid')).write_text(str(os.getpid()))
(p / (label + '.ready')).touch()
while not (p / (label + '.exit')).exists():
    if select.select([0], [], [], .08)[0]:
        chunk = os.read(0, 256)
        if not chunk: break
        raw.write(chunk)
PY
"$py" - "$PURRMINAL_CONFIG" "$py" "$fixture/probe.py" <<'PY'
import json, pathlib, sys
path, py, script = sys.argv[1:]
pathlib.Path(path).write_text(f'''version = 1
default_profile = "local:stale"
[[profiles]]
id = "local:stale"
name = "Local stale click fixture"
type = "local"
behavior_on_session_end = "close"
[profiles.options]
command = {json.dumps(py)}
args = [{json.dumps(script)}]
''')
PY
cp "$PURRMINAL_CONFIG" "$fixture/config.before"
"$bin" > "$out/app.log" 2>&1 & pid=$!
window_id() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1; }
wait_for() {
    for _ in {1..65}; do "$@" && return 0; kill -0 "$pid" || return 1; sleep .12; done
    return 1
}
window="$(wait_for window_id)"; xdotool windowfocus --sync "$window"
[[ "$(xdotool getwindowgeometry "$window")" == *"Geometry: 1000x560"* ]]
key() { xdotool key --clearmodifiers "$1"; sleep .35; }
shot() {
    import -window "$window" -strip "$out/$1.png"
    convert "$out/$1.png" -crop 710x34+0+0 +repage -colorspace Gray -negate -contrast-stretch 1x1 -resize 235% "$out/$1-strip.png"
    tesseract "$out/$1-strip.png" stdout --psm 11 tsv > "$out/$1.tsv" 2>/dev/null
}
title_x() {
    awk -F '\t' -v word="$2" 'tolower($12) == tolower(word) { print int(($7+$9/2)/2.35); exit }' "$out/$1.tsv"
}
have_title() { [[ -n "$(title_x "$1" "$2")" ]]; }
wait_for test -f "$fixture/Alpha.ready"
for label in Bravo Charlie Delta; do key ctrl+shift+t; wait_for test -f "$fixture/$label.ready"; done
shot initial
for label in Alpha Bravo Charlie Delta; do have_title initial "$label" || { echo "missing initial tab $label"; exit 3; }; done
b="$(title_x initial Bravo)"
c="$(title_x initial Charlie)"
# Actual positions are VECTOR's fixed 152px inactive slots. For Close, use
# the visible X center of the second slot; body uses the Bravo title.
if [[ "$variant" == close ]]; then x=310; else x="$b"; fi
xdotool mousemove --window "$window" "$x" 18; sleep .22; xdotool mousedown 1; sleep .28
touch "$fixture/Alpha.exit"
for step in {1..18}; do
    sleep .12
    shot shifted
    if ! have_title shifted Alpha && have_title shifted Charlie; then break; fi
done
! have_title shifted Alpha
for label in Bravo Charlie Delta; do have_title shifted "$label"; done
c2="$(title_x shifted Charlie)"
# Title centers can differ by a few px after OCR; narrow bounds verify
# Charlie moved into exactly Bravo's old tab slot before releasing.
(( c - c2 >= 146 && c - c2 <= 158 ))
xdotool mouseup 1; sleep .45
shot released
key d
sleep .35
case "$(cat "$fixture/Delta.raw")" in
    d) ;;
    *) echo "STALE CLICK RETARGETED: Delta did not receive d, Charlie raw=$(cat "$fixture/Charlie.raw")"; exit 9;;
esac
for label in Bravo Charlie Delta; do
    have_title released "$label" || { echo "STALE CLICK RETARGETED: $label closed"; exit 9; }
    kill -0 "$(cat "$fixture/$label.pid")"
done
test ! -s "$fixture/Charlie.raw"; test ! -s "$fixture/Bravo.raw"
test ! -e "$fixture/unexpected-pty"
# Fresh activation still works for Bravo at its new slot.
b2="$(title_x released Bravo)"
xdotool mousemove --window "$window" "$b2" 18 click 1; sleep .36; key b
test "$(cat "$fixture/Bravo.raw")" = b
test "$(cat "$fixture/Delta.raw")" = d
if [[ "$variant" == close ]]; then
    # Same coordinates as the stale release. A new deliberate click
    # now targets Charlie; this verifies we selected its real X hitbox.
    xdotool mousemove --window "$window" "$x" 18 click 1; sleep .48
    shot fresh_close
    ! have_title fresh_close Charlie
    have_title fresh_close Bravo
    have_title fresh_close Delta
fi
cmp "$PURRMINAL_CONFIG" "$fixture/config.before"
echo "PASS $variant: stale press stayed bound across earlier-tab deletion; fresh click and exact PTY isolation work"
