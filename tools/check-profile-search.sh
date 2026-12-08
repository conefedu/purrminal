#!/usr/bin/env bash
# Native X11 profile search and exact raw PTY acceptance.
# Usage: BIN=/path/to/purrminal tools/check-profile-search.sh [OUT_DIR]
set -euo pipefail
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-picker-check.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xdotool xset import tesseract xauth python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_SEARCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SEARCH_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for the test display}"
xdpyinfo > "$out/display-info.txt"
xset r on
xset r rate 550 25

tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-picker-fixture.XXXXXX")"
pid=""
im=""
stop() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; }; }
cleanup() {
 stop
 if [[ -n "$im" ]]; then kill "$im" 2>/dev/null || :; wait "$im" 2>/dev/null || :; fi
 rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}
chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE="${PURRMINAL_SEARCH_WINDOW_SIZE:-1280x740}" PICKER_PROBE="$tmp"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE XMODIFIERS
if [[ "${PURRMINAL_SEARCH_TEST_PINYIN:-0}" == 1 ]]; then
    command -v fcitx5 >/dev/null; command -v xprop >/dev/null
    [[ "$(xprop -root XIM_SERVERS)" != *'@server='* ]]
    export FCITX_CONFIG_HOME="$tmp/config/fcitx5" FCITX_DATA_HOME="$tmp/data/fcitx5"
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$tmp/absent-bus"
    export XMODIFIERS=@im=fcitx LC_ALL=C.UTF-8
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
    fcitx5 --disable all --enable xcb,xim,classicui,keyboard,pinyin,punctuation \
        -u classicui > "$out/fcitx.log" 2>&1 & im=$!
    for _ in {1..80}; do
        kill -0 "$im"
        if xprop -root XIM_SERVERS | grep -q @server=fcitx; then break; fi
        sleep .15
    done
    xprop -root XIM_SERVERS | grep -q @server=fcitx
fi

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
    ('local:night','中国 Night Desk','engineering','night'),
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

type_query() { xdotool type --clearmodifiers "$1"; sleep .42; }
no_raw() { test -e "$tmp/base-raw" && test ! -s "$tmp/base-raw"; }
only_base() { test "$(cat "$tmp/launches")" = base; no_raw; }
missing() { if contains "$1" "$2"; then echo "Unexpected '$2' in $1" >&2; exit 1; fi; }

if [[ "${PURRMINAL_SEARCH_TEST_PINYIN:-0}" != 1 ]]; then
    start default
    key ctrl+shift+e
    visible search-ready
    need search-ready 'Name, group, or ID'
    type_query 'type:ssh'
    visible type-no-results
    need type-no-results 'No matching profiles'
    key Return
    visible type-still-closed
    only_base
    key ctrl+BackSpace
    type_query 'type:local saNDbox laB'
    visible searched-group
    need searched-group 'Conflict B'
    need searched-group 'Shared Shell'
    missing searched-group 'Conflict A'
    only_base
    key ctrl+BackSpace
    type_query 'Conflict A'
    visible duplicate-search
    need duplicate-search 'Conflict A'
    need duplicate-search 'Duplicate ID'
    missing duplicate-search 'Conflict B'
    key Return
    visible duplicate-still-blocked
    only_base

    key ctrl+BackSpace
    type_query 'engineering no-match'
    visible zero-results
    need zero-results 'No matching profiles'
    key Down
    key Up
    key Return
    visible no-match-enter
    only_base
    key Escape
    hidden no-match-cancel BASE
    only_base

    key ctrl+shift+e
    type_query 'local:sandboXx'
    visible typo
    need typo 'No matching profiles'
    key BackSpace
    visible found-connection
    need found-connection 'Shared Shell'
    need found-connection 'Sandbox Lab'
    missing found-connection 'Engineering Team'
    configuration_unchanged
    xdotool keydown Return; sleep .9; xdotool keyup Return; sleep .45
    hidden selected-connection SANDBOX
    test "$(cat "$tmp/launches")" = "$(printf 'base\nsandbox')"
    test ! -s "$tmp/sandbox-raw"
    no_raw
    type_query resumed
    grep -Fxq resumed "$tmp/sandbox-raw"
    configuration_unchanged
    echo 'PASS case-insensitive group, name and ID search, duplicate guard, no-results Enter, erase, cancel, held Enter and exact PTY routing'
    stop
fi

if [[ "${PURRMINAL_SEARCH_TEST_PINYIN:-0}" == 1 ]]; then
    start ime
    key ctrl+shift+e
    sleep 1
    key ctrl+space
    xdotool key --delay 45 s h i
    sleep .45
    key Escape
    visible pinyin-cancelled
    need pinyin-cancelled 'Conflict A'
    need pinyin-cancelled 'Conflict B'
    only_base
    xdotool key --delay 45 z h o n g g u o
    sleep .55
    visible pinyin-preedit
    need pinyin-preedit 'Conflict A'
    need pinyin-preedit 'Conflict B'
    only_base
    key space
    visible pinyin-confirmed
    need pinyin-confirmed 'Engineering Team'
    missing pinyin-confirmed 'Conflict A'
    missing pinyin-confirmed 'Conflict B'
    only_base
    key Return
    hidden pinyin-selected NIGHT
    test "$(cat "$tmp/launches")" = "$(printf 'base\nnight')"
    test ! -s "$tmp/night-raw"
    no_raw
    configuration_unchanged
    echo 'PASS genuine Fcitx5 composition filters only on commit, then opens the exact profile without PTY input'
    if [[ "${PURRMINAL_SEARCH_TEST_FOCUS_RESET:-0}" == 1 ]]; then
        key ctrl+shift+e
        xdotool key --delay 45 n i
        sleep .45
        visible pending-pinyin-before-click
        read -r x y < <(tesseract "$out/pending-pinyin-before-click.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '	' 'tolower($12) == "close" && $8 < 45 { print $7 + int($9 / 2), $8 + int($10 / 2); exit }')
        xdotool mousemove --window "$window" "$x" "$y" click 1
        sleep .45
        hidden pending-pinyin-dismissed NIGHT
        key space
        python3 -c 'import pathlib,sys; data=pathlib.Path(sys.argv[1]).read_bytes(); assert data==b" ",data' "$tmp/night-raw"
        no_raw
        configuration_unchanged
        echo 'PASS preview mouse dismissal cancels unfinished search composition; raw Space reaches the original PTY'
    fi
fi
