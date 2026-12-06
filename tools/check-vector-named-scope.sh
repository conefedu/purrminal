#!/usr/bin/env bash
# Native X11 acceptance of parent tab names in exact pane lookup.
# Usage: BIN=/path/to/purrminal tools/check-vector-named-scope.sh [OUT_DIR]
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
set -Eeuo pipefail
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-vector-named-scope.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"; test -x "$bin"
for tool in xdotool xdpyinfo xauth import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Provide X11 authorization}"
xdpyinfo > "$out/display-info.txt"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-vector-named-scope-fixture.XXXXXX")"
pid=""
im=""
stop() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; fi
}
trap 'stop; if [[ -n "$im" ]]; then kill "$im" 2>/dev/null || :; wait "$im" 2>/dev/null || :; fi; rm -rf -- "$tmp"' EXIT
trap 'echo "FAIL ${label:-setup} at line $LINENO: $BASH_COMMAND" >&2' ERR
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
pinyin="${PURRMINAL_WORKBENCH_TEST_PINYIN:-0}"
if [[ "$pinyin" == 1 ]]; then
    command -v xprop >/dev/null; command -v fcitx5 >/dev/null
    [[ "$(xprop -root XIM_SERVERS)" != *'@server='* ]]
    export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
    export XDG_CACHE_HOME="$tmp/cache" XDG_RUNTIME_DIR="$tmp/runtime"
    export FCITX_CONFIG_HOME="$tmp/config/fcitx5" FCITX_DATA_HOME="$tmp/data/fcitx5"
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$tmp/absent-bus" XMODIFIERS=@im=fcitx LC_ALL=C.UTF-8
    mkdir -p "$HOME" "$FCITX_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"
    chmod 700 "$XDG_RUNTIME_DIR"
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

root = pathlib.Path(os.environ["PURRMINAL_WORKBENCH_PROBE"])
for role in ("a1", "a2", "b1", "b2"):
    try:
        raw = (root / (role + ".raw")).open("xb", buffering=0)
    except FileExistsError:
        continue
    break
else:
    (root / "unexpected-pty").touch()
    raise RuntimeError("Unexpected extra test pane")

tty.setraw(0)
os.write(1, b"\x1b]0;Shared Shell\a")
os.write(1, f"Local fixture {role}\r\n".encode())
(root / (role + ".ready")).touch()
while not (root / (role + ".exit")).exists():
    if select.select([0], [], [], .08)[0]:
        chunk = os.read(0, 256)
        if not chunk:
            break
        raw.write(chunk)
PY

window_id() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1; }
wait_for() {
    for _ in {1..75}; do "$@" && return 0; kill -0 "$pid" || return 1; sleep .15; done
    echo "Timed out: $*" >&2; return 1
}
key() { xdotool key --clearmodifiers "$1"; sleep .42; }
type_text() { xdotool type --clearmodifiers --delay 32 "$1"; sleep .45; }
shot() { import -window "$window" -strip "$out/$label-$1.png"; }
has() {
    local img="$out/$label-$1.png" token="${2//[[:space:]]/}"
    if tesseract "$img" stdout --psm 11 2>/dev/null |
        tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null; then return 0; fi
    convert "$img" -colorspace Gray -negate -contrast-stretch 1x1 -resize 175% "$fixture/ocr.png"
    tesseract "$fixture/ocr.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null
}
need() { has "$1" "$2" || { echo "$label: missing '$2' in $1" >&2; exit 1; }; }
absent() { if has "$1" "$2"; then echo "$label: unexpected '$2' in $1" >&2; exit 1; fi; }
click_at() {
    xdotool mousemove --window "$window" "$1" "$2"
    sleep .15; xdotool mousedown 1; sleep .09; xdotool mouseup 1; sleep .38
}
bytes() {
    local role="$1" expected="$2"
    for _ in {1..12}; do
        if printf '%s' "$expected" | cmp -s - "$fixture/$role.raw"; then return; fi
        sleep .08
    done
    echo "$label: unexpected $role PTY bytes (hex)" >&2
    od -An -tx1 "$fixture/$role.raw" >&2
    return 1
}
check_bytes() { bytes a1 "$1"; bytes a2 "$2"; bytes b1 "$3"; bytes b2 "$4"; }
name_text() {
    if [[ "$pinyin" == 1 ]]; then
        key ctrl+space
        xdotool key --delay 65 s o u s u o; sleep .45
        key space
        key ctrl+space
    else
        type_text 'Release Lab'
    fi
}
rename() {
    key ctrl+shift+p
    type_text 'rename tab'
    key ctrl+Return
    if [[ "$1" == primary ]]; then name_text; else type_text 'Debug Lab'; fi
    key ctrl+Return
}
open_sessions() { key ctrl+shift+p; key ctrl+j; }
jump() { key ctrl+Return; shot "$1"; absent "$1" WORKBENCH; }
run_size() {
    label="$1"; fixture="$tmp/$label"
    mkdir -p "$fixture"/{home,config,cache,data,runtime}; chmod 700 "$fixture/runtime"
    export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data"
    export XDG_RUNTIME_DIR="$fixture/runtime" PURRMINAL_CONFIG="$fixture/config.toml"
    export PURRMINAL_SIZE="$2" PURRMINAL_WORKBENCH_PROBE="$fixture"
    "$py" - "$PURRMINAL_CONFIG" "$py" "$tmp/probe.py" <<'PY'
import json, pathlib, sys
path, exe, probe = sys.argv[1:]
q = json.dumps
pathlib.Path(path).write_text(f"""version = 1
default_profile = "local:named-scope"
[[profiles]]
id = "local:named-scope"
name = "Local named scope fixture"
type = "local"
[profiles.options]
command = {q(exe)}
args = [{q(probe)}]
""")
PY
    cp "$PURRMINAL_CONFIG" "$fixture/original.toml"
    "$bin" > "$out/$label-app.log" 2>&1 & pid=$!
    window="$(wait_for window_id)"
    xdotool windowfocus --sync "$window"
    wait_for test -f "$fixture/a1.ready"
    read -r width height < <(xdotool getwindowgeometry --shell "$window" | awk -F= '
        $1=="WIDTH" {w=$2} $1=="HEIGHT" {h=$2} END {print w,h}')
    [[ "${width}x${height}" == "$2" ]]
    key ctrl+shift+s
    wait_for test -f "$fixture/a2.ready"
    click_at "$((width/4))" 114
    rename primary

    key ctrl+shift+t
    wait_for test -f "$fixture/b1.ready"
    key ctrl+shift+s
    wait_for test -f "$fixture/b2.ready"
    rename secondary
    check_bytes '' '' '' ''

    # Bare exact name still selects the tab; left was focused before rename.
    open_sessions
    name_text
    shot exact-tab
    need exact-tab 'Click a pane to jump'
    jump jumped-tab
    check_bytes '' '' '' ''
    key t
    check_bytes t '' '' ''

    # A contradictory exact tab qualifier cannot broaden the search.
    open_sessions
    name_text
    type_text ' tab 02 pane 02'
    shot conflicting-scope
    absent conflicting-scope 'Click a pane to jump'
    key ctrl+Return
    shot conflicting-refused
    need conflicting-refused WORKBENCH
    key Escape
    check_bytes t '' '' ''

    open_sessions
    type_text 'tab 02 pane 02'
    jump jumped-numeric
    key n
    check_bytes t '' '' n

    # Exact name and pane identify only the named tab's right terminal,
    # not one of the other three terminals issuing the same OSC title.
    open_sessions
    name_text
    type_text ' pane 02'
    shot named-pane
    need named-pane 'Shared Shell'
    need named-pane 'Click a pane to jump'
    check_bytes t '' '' n
    jump jumped-named-pane
    key r
    check_bytes t r '' n

    key ctrl+shift+p
    type_text 'swap pane positions'
    key ctrl+Return
    key Down
    shot swap-draft
    need swap-draft 'Apply swap'
    key ctrl+Return
    open_sessions
    name_text
    type_text ' pane 02'
    jump jumped-after-swap
    key s
    check_bytes ts r '' n

    open_sessions
    name_text
    type_text ' pane 01'
    touch "$fixture/a2.exit"
    sleep 1.25
    shot closed-target
    need closed-target 'Closed'
    need closed-target 'Layout unavailable'
    key ctrl+Return
    shot closed-refused
    need closed-refused WORKBENCH
    key Escape
    key c
    check_bytes tsc r '' n

    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    test ! -e "$fixture/unexpected-pty"
    echo "PASS $label ($2, Pinyin=$pinyin): named pane, bare tab, numeric scope, conflicting scope, swap positions, stale endpoint, zero deck bytes"
    stop
}

if [[ "${PURRMINAL_SCOPE_ONLY:-both}" != compact ]]; then run_size wide "${PURRMINAL_SCOPE_WIDE_SIZE:-1280x760}"; fi
if [[ "${PURRMINAL_SCOPE_ONLY:-both}" != wide ]]; then run_size compact "${PURRMINAL_SCOPE_COMPACT_SIZE:-680x560}"; fi
