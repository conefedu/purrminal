#!/usr/bin/env bash
# Native X11 find acceptance with synthetic output and raw local PTYs only.
# Usage: BIN=/path/to/purrminal tools/check-terminal-find.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-find-check.XXXXXX")}"; mkdir -p "$out"
out="$(realpath "$out")"; bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"; test -x "$bin"
for tool in xdotool xdpyinfo xauth import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_FIND_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_FIND_TEST_ISOLATED_DISPLAY=1         xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use an isolated X11 display}"
: "${XAUTHORITY:?Provide X11 authorization}"
xdpyinfo > "$out/display-info.txt"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-find-fixture.XXXXXX")"; pid=""; im=""
stop() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    if [[ -n "$im" ]]; then kill "$im" 2>/dev/null || :; wait "$im" 2>/dev/null || :; fi
    rm -rf -- "$tmp"
}
trap stop EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE="${PURRMINAL_FIND_WINDOW_SIZE:-1100x690}" PURRMINAL_FIND_PROBE="$tmp"
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
pinyin="${PURRMINAL_FIND_TEST_PINYIN:-0}"
if [[ "$pinyin" == 1 ]]; then
    command -v xprop >/dev/null; command -v fcitx5 >/dev/null
    [[ "$(xprop -root XIM_SERVERS)" != *'@server='* ]]
    export FCITX_CONFIG_HOME="$tmp/config/fcitx5" FCITX_DATA_HOME="$tmp/data/fcitx5"
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$tmp/absent-bus" XMODIFIERS=@im=fcitx LC_ALL=C.UTF-8
    mkdir -p "$FCITX_CONFIG_HOME"
    cat > "$FCITX_CONFIG_HOME/profile" <<'FCITX'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=pinyin
[Groups/0/Items/0]
Name=keyboard-us
Layout=
[Groups/0/Items/1]
Name=pinyin
Layout=
[GroupOrder]
0=Default
FCITX
    fcitx5 --disable all --enable xcb,xim,classicui,keyboard,pinyin,punctuation         -u classicui > "$out/fcitx.log" 2>&1 & im=$!
    for _ in {1..75}; do
        kill -0 "$im"
        if xprop -root XIM_SERVERS | grep -q @server=fcitx; then break; fi
        sleep .15
    done
    xprop -root XIM_SERVERS | grep -q @server=fcitx
fi

py="$(command -v python3)"
cat > "$tmp/probe.py" <<'PY'
import os, pathlib, select, tty
root=pathlib.Path(os.environ["PURRMINAL_FIND_PROBE"])
for role in ("left","right"):
    try:
        raw=(root/(role+".raw")).open("xb",buffering=0)
    except FileExistsError:
        continue
    break
else:
    raise RuntimeError("Only two test PTYs are expected")
tty.setraw(0)
log=[f"{role.upper()} OUTPUT LINE {i:03d}" for i in range(150)]
if role=="left":
    log[8]="LEFT FIRST     Needle [42]    PLAIN TEXT"
    log[31]="LEFT DECOY     needle X"
    log[61]="LEFT CJK       中国          LOCAL TEST"
    log[89]="LEFT SECOND    needle [42]    PLAIN TEXT"
    log[119]="LEFT HIDDEN    \x1b[8mconcealed_token\x1b[0m"
else:
    log[82]="RIGHT DECOY    Needle [42]    NEVER SEARCH HERE"
log.append(f"{role.upper()} LIVE READY")
os.write(1,("\r\n".join(log)+"\r\n").encode())
(root/(role+".ready")).touch()
appended=False
while True:
    if not appended and (root/(role+".append")).exists():
        os.write(1,f"{role.upper()} APPENDED OUTPUT\r\n".encode())
        appended=True
    if select.select([0],[],[],.06)[0]:
        chunk=os.read(0,128)
        if not chunk: break
        raw.write(chunk)
PY
python3 - "$PURRMINAL_CONFIG" "$py" "$tmp/probe.py" <<'PY'
import json, pathlib, sys
f,exe,probe=sys.argv[1:]; q=json.dumps
pathlib.Path(f).write_text(f"""version = 1
default_profile = "local:find"
[[profiles]]
id = "local:find"
name = "Find test"
type = "local"
[profiles.options]
command = {q(exe)}
args = [{q(probe)}]
""")
PY
cp "$PURRMINAL_CONFIG" "$tmp/original"
wait_for() {
    for _ in {1..75}; do "$@" && return 0; kill -0 "$pid" || return 1; sleep .15; done
    echo "Timed out: $*" >&2; return 1
}
window_id() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1; }
"$bin" > "$out/app.log" 2>&1 & pid=$!
window="$(wait_for window_id)"
xdotool windowfocus --sync "$window"
wait_for test -f "$tmp/left.ready"
sleep .8
key() { xdotool key --clearmodifiers "$1"; sleep .42; }
type_text() { xdotool type --clearmodifiers "$1"; sleep .5; }
shot() { import -window "$window" -strip "$out/$1.png"; }
ocr() { tesseract "$out/$1.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]'; }
has() {
    case "$2" in
        'Find in terminal'|'Match found'|'No matches'|'Output changed'|'Shift+Enter')
            local x=$((width > 590 ? width-590 : 0))
            convert "$out/$1.png" -crop "$((width-x))x97+${x}+37" +repage -resize 200%                 -colorspace Gray -negate -contrast-stretch 1x1 "$tmp/bar-ocr.png"
            tesseract "$tmp/bar-ocr.png" stdout --psm 11 2>/dev/null |
                tr -d '[:space:]' | grep -Fi -- "${2// /}" >/dev/null;;
        *) ocr "$1" | grep -Fi -- "${2// /}" >/dev/null;;
    esac
}
need() { has "$1" "$2" || { echo "Missing '$2' in $1" >&2; exit 1; }; }
not_has() { if has "$1" "$2"; then echo "Unexpected '$2' in $1" >&2; exit 1; fi; }
click_at() { xdotool mousemove --window "$window" "$1" "$2" click 1; sleep .4; }
empty_raw() { test ! -s "$tmp/left.raw" && test ! -s "$tmp/right.raw"; }
match_role() {
    if has "$1" "LEFT FIRST"; then echo FIRST
    elif has "$1" "LEFT SECOND"; then echo SECOND
    else echo "No expected historical match in $1" >&2; return 1
    fi
}
read -r width height < <(xdotool getwindowgeometry --shell "$window" | awk -F= '
    $1=="WIDTH" {w=$2} $1=="HEIGHT" {h=$2} END {print w,h}')

key ctrl+shift+s
wait_for test -f "$tmp/right.ready"
click_at "$((width/4))" 220
key ctrl+shift+f
shot find-open
need find-open 'Find in terminal'
empty_raw
if [[ "$pinyin" == 1 ]]; then
    key ctrl+space
    xdotool key --delay 45 z h o n g g u o
    sleep .55
    shot preedit
    not_has preedit 'LOCAL TEST'
    empty_raw
    key space
    shot genuine-pinyin-find
    need genuine-pinyin-find 'LOCAL TEST'
    need genuine-pinyin-find 'Match found'
    empty_raw
    key Escape
    shot closed
    not_has closed 'Shift+Enter'
    empty_raw
    cmp "$PURRMINAL_CONFIG" "$tmp/original"
    echo 'PASS genuine Fcitx5/XIM Chinese query finds scrollback only after commit, with input isolated from both PTYs'
    exit 0
fi

type_text 'Needle [42]'
shot first-result
need first-result 'Match found'
first="$(match_role first-result)"
need first-result 'RIGHT LIVE READY'
not_has first-result 'RIGHT DECOY'
convert "$out/first-result.png" -format '%c' histogram:info:- | grep -i '#F6BD65' >/dev/null
empty_raw
key Return
shot next-result
second="$(match_role next-result)"
[[ "$second" != "$first" ]]
key Return
shot wrapped-result
[[ "$(match_role wrapped-result)" == "$first" ]]
key shift+Return
shot previous-result
[[ "$(match_role previous-result)" == "$second" ]]
empty_raw

key ctrl+a; type_text concealed_token
shot hidden-result
need hidden-result 'No matches'
key ctrl+a; type_text unknown_literal_text
shot no-results
need no-results 'No matches'
key Return
empty_raw
key ctrl+a; type_text 'Needle [42]'
touch "$tmp/left.append"
sleep .55
shot output-change
need output-change 'Output changed'
key Return
shot refreshed-result
need refreshed-result 'Match found'
match_role refreshed-result >/dev/null

# Clicking the other pane closes the bound search; keyboard input uses that PTY.
click_at "$((width*3/4))" "$((height/2))"
shot switched-pane
not_has switched-pane 'Shift+Enter'
type_text right_input
grep -Fxq right_input "$tmp/right.raw"
test ! -s "$tmp/left.raw"
# Reopen and close by Escape, then prove the original pane receives fresh input.
click_at "$((width/4))" 220
key ctrl+shift+f
type_text 'Needle [42]'
key Escape
shot search-closed
not_has search-closed 'Shift+Enter'
type_text left_input
grep -Fxq left_input "$tmp/left.raw"
grep -Fxq right_input "$tmp/right.raw"
cmp "$PURRMINAL_CONFIG" "$tmp/original"
echo 'PASS literal case-insensitive history find, next/previous wrap, no-match/conceal, live refresh, pane isolation, exact PTY focus'
