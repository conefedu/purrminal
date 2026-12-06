#!/usr/bin/env bash
# Native X11 Workbench acceptance with synthetic local raw PTYs.
# Usage: BIN=/path/to/purrminal tools/check-workbench.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-workbench.XXXXXX")}"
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
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-workbench-fixture.XXXXXX")"
pid=""
im=""
stop() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; fi
}
trap 'stop; if [[ -n "$im" ]]; then kill "$im" 2>/dev/null || :; wait "$im" 2>/dev/null || :; fi; rm -rf -- "$tmp"' EXIT
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
pinyin="${PURRMINAL_WORKBENCH_TEST_PINYIN:-0}"
export PURRMINAL_WORKBENCH_TEST_NAV="${PURRMINAL_WORKBENCH_TEST_NAV:-0}"
map_test="${PURRMINAL_WORKBENCH_TEST_MAP:-0}"
export PURRMINAL_WORKBENCH_TEST_RENAME="${PURRMINAL_WORKBENCH_TEST_RENAME:-0}"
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
for role in (("left", "right", "bottom") if (root / "allow-third").exists() else ("left", "right")):
    try:
        raw = (root / (role + ".raw")).open("xb", buffering=0)
    except FileExistsError:
        continue
    break
else:
    (root / "unexpected-pty").touch()
    raise RuntimeError("Unexpected third test pane")

tty.setraw(0)
heading = (
    "LOCAL WORKSPACE / LEFT\r\nShell ready\r\n"
    "  workspace   purrminal\r\n  branch      ui-preview\r\n"
    "  output      local fixture only\r\nNeedle [42] in left history\r\n"
) if role == "left" else (
    "LOCAL WORKSPACE / RIGHT\r\nShell ready\r\n"
    "  checks      terminal I/O\r\n  state       idle\r\n"
) if role == "right" else (
    "LOCAL WORKSPACE / BOTTOM\r\nShell ready\r\n"
    "  pane opened from action deck\r\n"
)
if any(os.environ.get(k) == "1" for k in ("PURRMINAL_WORKBENCH_TEST_NAV", "PURRMINAL_WORKBENCH_TEST_RENAME")):
    name = "Release Console" if role == "bottom" else "Build Log"
    os.write(1, f"\x1b]0;{name}\a".encode())
os.write(1, heading.encode())
last_size = None
retitled = False
while not (root / (role + ".exit")).exists():
    if not retitled and (root / (role + ".retitle")).exists():
        os.write(1, b"\x1b]0;Pipeline\a")
        retitled = True
    size = os.get_terminal_size(0)
    if size != last_size:
        with (root / (role + ".size")).open("a") as log:
            print(size.columns, size.lines, file=log)
        last_size = size
    (root / (role + ".ready")).touch()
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
    if [[ "$2" == 'Search history' ]]; then
        # First filtered row: isolate the title from the small count and shortcut.
        local panel_x="$(( (width - 596) / 2 ))"
        convert "$img" -crop "242x21+$((panel_x+58))+182" +repage -resize 350% \
            -colorspace Gray -negate -contrast-stretch 1x1 "$fixture/ocr.png"
        tesseract "$fixture/ocr.png" stdout --psm 7 2>/dev/null |
            tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null && return 0
    fi
    convert "$img" -colorspace Gray -negate -contrast-stretch 1x1 -resize 175% "$fixture/ocr.png"
    tesseract "$fixture/ocr.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null
}
need() { has "$1" "$2" || { echo "$label: missing '$2' in $1" >&2; exit 1; }; }
absent() { if has "$1" "$2"; then echo "$label: unexpected '$2' in $1" >&2; exit 1; fi; }
click_at() {
    xdotool mousemove --window "$window" "$1" "$2"
    sleep .15; xdotool mousedown 1; sleep .09; xdotool mouseup 1; sleep .38
}
click_deck() {
    local x y
    shot toolbar
    # Restrict OCR to chrome: PTY output never supplies the click target.
    convert "$out/$label-toolbar.png" -crop "${width}x34+0+0" +repage \
        -colorspace Gray -negate -contrast-stretch 1x1 -resize 300% "$fixture/deck-ocr.png"
    read -r x y < <(tesseract "$fixture/deck-ocr.png" stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' 'tolower($12)=="deck" {print int(($7+$9/2)/3),int(($8+$10/2)/3);exit}') ||
        { echo "$label: cannot locate Deck toolbar button" >&2; exit 1; }
    click_at "$x" "$y"
}
stable_sizes() {
    cmp "$fixture/left.size.baseline" "$fixture/left.size"
    cmp "$fixture/right.size.baseline" "$fixture/right.size"
}
bytes() {
    local role="$1" expected="$2"
    if ! printf '%s' "$expected" | cmp - "$fixture/$role.raw"; then
        echo "$label: unexpected $role PTY bytes (hex)" >&2; od -An -tx1 "$fixture/$role.raw" >&2; exit 1
    fi
}
run_rename() {
    # The synthetic shells also issue terminal titles. Updating one must not
    # overwrite the user's tab name, and clearing restores the live title.
    key ctrl+shift+p
    type_text 'rename tab'
    shot rename-action
    need rename-action 'Give this open tab a searchable name'
    xdotool keydown Control_L keydown Return; sleep 1.15
    xdotool keyup Return keyup Control_L; sleep .45
    shot rename-held
    need rename-held 'RENAME TAB'
    need rename-held 'Save name'
    if [[ "$pinyin" == 1 ]]; then
        key ctrl+space
        xdotool key --delay 65 s o u s u o; sleep .55
        shot rename-chinese-preedit
        need rename-chinese-preedit 'RENAME TAB'
        bytes left ''; bytes right ''
        key space
        key ctrl+space
    else
        type_text 'Release Lab'
    fi
    key Return
    shot rename-draft
    need rename-draft 'RENAME TAB'
    bytes left ''; bytes right ''
    key ctrl+Return
    touch "$fixture/left.retitle"
    sleep .55
    shot named-tab
    if [[ "$pinyin" != 1 ]]; then need named-tab 'Release Lab'; fi
    absent named-tab 'Pipeline'
    absent named-tab 'RENAME TAB'
    touch "$fixture/allow-third"
    key ctrl+shift+t
    wait_for test -f "$fixture/bottom.ready"
    cp "$fixture/bottom.size" "$fixture/bottom.size.baseline"
    key ctrl+shift+p
    key ctrl+j
    if [[ "$pinyin" == 1 ]]; then
        key ctrl+space
        xdotool key --delay 65 s o u s u o; sleep .45
        key space
        key ctrl+space
    else
        type_text 'Release Lab'
    fi
    shot searchable-tab-name
    need searchable-tab-name 'Click a pane to jump'
    # Base PTY size and routing prove that this was tab 1, not tab 2.
    key ctrl+Return
    key z
    bytes left z; bytes right ''; bytes bottom ''
    key ctrl+shift+p
    type_text 'rename tab'
    key ctrl+Return
    type_text 'Do not keep'
    key Escape
    shot rename-canceled
    if [[ "$pinyin" != 1 ]]; then need rename-canceled 'Release Lab'; fi
    absent rename-canceled 'Do not keep'
    key ctrl+shift+p
    type_text 'rename tab'
    key ctrl+Return
    key ctrl+a
    key BackSpace
    shot automatic-title-draft
    need automatic-title-draft 'Save name'
    # This panel is at most 596px across. Hit the center of its Save
    # button, not the visually separate “Ctrl+Enter save” footer hint.
    local panel_width=$(( width - 24 < 596 ? width - 24 : 596 ))
    click_at "$(( (width + panel_width) / 2 - 57 ))" 195
    shot automatic-title-restored
    convert "$out/$label-automatic-title-restored.png" -crop 92x28+60+5 +repage -resize 350% \
        -colorspace Gray -negate -contrast-stretch 1x1 "$fixture/title-ocr.png"
    tesseract "$fixture/title-ocr.png" stdout --psm 7 2>/dev/null | grep -Fx Pipeline
    absent automatic-title-restored 'RENAME TAB'
    bytes left z; bytes right ''; bytes bottom ''
    key y
    bytes left zy; bytes right ''; bytes bottom ''
    stable_sizes
    cmp "$fixture/bottom.size.baseline" "$fixture/bottom.size"
    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    test ! -e "$fixture/unexpected-pty"
    echo "PASS $label ($1): typed and mouse save, cancel, live terminal title overridden then restored, searchable exact tab and zero draft bytes"
}

run_session_map() {
    touch "$fixture/allow-third"
    click_at "$((width*3/4))" "$((height/2))"
    # Existing configured shortcut for Split below.
    key ctrl+shift+d
    wait_for test -f "$fixture/bottom.ready"
    cp "$fixture/left.size" "$fixture/left.size.baseline"
    cp "$fixture/right.size" "$fixture/right.size.baseline"
    cp "$fixture/bottom.size" "$fixture/bottom.size.baseline"
    # Start from a different pane so a click must transfer real terminal focus.
    click_at "$((width/4))" "$((height/2))"
    key x
    bytes left x; bytes right ""; bytes bottom ""
    xdotool mousemove --window "$window" 10 40
    key ctrl+shift+p
    key ctrl+j
    type_text 'tab 01 pane 02'
    shot session-layout
    need session-layout 'Click a pane to jump'
    # Lock the click to a wide, filled region below the highlighted top-right cell,
    # not a text row or a guessed pane hitbox. The nested split is the right branch.
    read -r x y < <(convert "$out/$label-session-layout.png" -depth 8 ppm:- |
        python3 -c '
import sys
f = sys.stdin.buffer
assert f.readline().strip() == b"P6"
w, h = map(int, f.readline().split())
assert f.readline().strip() == b"255"
pixels = f.read()
def rgb(x, y):
    start = (y * w + x) * 3
    return tuple(pixels[start:start + 3])
selected = (34, 86, 70)
idle = (24, 45, 59)
for y in range(150, min(280, h - 40)):
    for x in range(w // 2 + 100, w // 2 + 260):
        if (all(rgb(x + i, y) == selected for i in (-8, 0, 8))
                and all(rgb(x + i, y + 32) == idle for i in (-8, 0, 8))):
            print(x, y + 32)
            sys.exit()
raise SystemExit("no top-right highlighted pane over bottom-right idle pane")
')
    click_at "$x" "$y"
    shot session-map-jumped
    absent session-map-jumped WORKBENCH
    bytes left x; bytes right ""; bytes bottom ""
    key z
    bytes left x; bytes right ""; bytes bottom z
    stable_sizes
    cmp "$fixture/bottom.size.baseline" "$fixture/bottom.size"
    test ! -e "$fixture/unexpected-pty"
    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    echo "PASS $label ($1): nested map geometry, highlighted upper pane, mouse jumps to filtered-out lower pane, no input/resize or new sessions"
}
run_navigation() {
    touch "$fixture/allow-third"
    key ctrl+shift+t
    wait_for test -f "$fixture/bottom.ready"
    cp "$fixture/bottom.size" "$fixture/bottom.size.baseline"
    key ctrl+shift+p
    key ctrl+j
    shot sessions
    need sessions 'Find open tabs or panes'
    need sessions 'Release Console'
    type_text 'tab 01 pane 02'
    shot duplicate-title-target
    need duplicate-title-target 'Build Log'
    key ctrl+Return
    shot jumped-right
    absent jumped-right WORKBENCH
    bytes left ''; bytes right ''; bytes bottom ''
    key r
    bytes left ''; bytes right r; bytes bottom ''

    key ctrl+shift+p
    key ctrl+j
    type_text 'Release Console'
    shot title-target
    need title-target 'Release Console'
    # A held confirm chord crosses directly from the deck to the destination PTY.
    xdotool keydown Control_L keydown Return; sleep 1.15
    xdotool keyup Return keyup Control_L; sleep .45
    shot jumped-release
    absent jumped-release WORKBENCH
    bytes left ''; bytes right r; bytes bottom ''
    key b
    bytes left ''; bytes right r; bytes bottom b
    stable_sizes
    cmp "$fixture/bottom.size.baseline" "$fixture/bottom.size"

    key ctrl+shift+p
    key ctrl+j
    type_text 'tab 01 pane 01'
    touch "$fixture/left.exit"
    sleep 1.2
    shot stale-target
    need stale-target 'Closed'
    need stale-target 'Layout unavailable'
    key ctrl+Return
    shot stale-refused
    need stale-refused WORKBENCH
    need stale-refused 'Closed'
    bytes left ''; bytes right r; bytes bottom b
    key Escape
    key x
    bytes left ''; bytes right r; bytes bottom bx

    key ctrl+shift+p
    key ctrl+j
    type_text 'Build Log'
    shot surviving-tab
    need surviving-tab 'Build Log'
    key ctrl+Return
    key y
    bytes left ''; bytes right ry; bytes bottom bx
    test ! -e "$fixture/unexpected-pty"
    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    echo "PASS $label ($1): stable duplicate-title pane, named tab, held confirm, closed pane refused, tab survives first pane closure, zero deck bytes"
}
run_size() {
    label="$1"; fixture="$tmp/$label"
    mkdir -p "$fixture"/{home,config,cache,data,runtime}; chmod 700 "$fixture/runtime"
    export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data"
    export XDG_RUNTIME_DIR="$fixture/runtime" PURRMINAL_CONFIG="$fixture/config.toml"
    export PURRMINAL_SIZE="$2" PURRMINAL_WORKBENCH_PROBE="$fixture"
    python3 - "$PURRMINAL_CONFIG" "$py" "$tmp/probe.py" <<'PY'
import json, pathlib, sys
path, exe, probe = sys.argv[1:]
q = json.dumps
pathlib.Path(path).write_text(f"""version = 1
default_profile = "local:workbench"
[[profiles]]
id = "local:workbench"
name = "Local lab"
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
    wait_for test -f "$fixture/left.ready"; sleep .75
    read -r width height < <(xdotool getwindowgeometry --shell "$window" | awk -F= '
        $1=="WIDTH" {w=$2} $1=="HEIGHT" {h=$2} END {print w,h}')
    [[ "${width}x${height}" == "$2" ]]
    key ctrl+shift+s
    wait_for test -f "$fixture/right.ready"
    click_at "$((width/4))" "$((height/2))"; sleep .35
    cp "$fixture/left.size" "$fixture/left.size.baseline"
    cp "$fixture/right.size" "$fixture/right.size.baseline"
    bytes left ''; bytes right ''

    if [[ "$PURRMINAL_WORKBENCH_TEST_RENAME" == 1 ]]; then
        run_rename "$2"
        stop
        return
    fi
    if [[ "$map_test" == 1 ]]; then
        run_session_map "$2"
        stop
        return
    fi
    if [[ "$PURRMINAL_WORKBENCH_TEST_NAV" == 1 ]]; then
        run_navigation "$2"
        stop
        return
    fi
    key ctrl+shift+p
    shot workbench
    need workbench WORKBENCH
    need workbench 'Find an action'
    bytes left ''; bytes right ''; stable_sizes

    if [[ "$pinyin" == 1 ]]; then
        local row_pixel="$((width/2-285)),390" before after
        before="$(convert "$out/$label-workbench.png" -format "%[pixel:p{$row_pixel}]" info:)"
        key ctrl+space
        xdotool key --delay 65 s o u s u o; sleep .55
        shot pinyin-preedit
        after="$(convert "$out/$label-pinyin-preedit.png" -format "%[pixel:p{$row_pixel}]" info:)"
        [[ "$before" == "$after" ]]
        bytes left ''; bytes right ''; stable_sizes
        key space
        shot pinyin-commit
        need pinyin-commit 'Search history'
        after="$(convert "$out/$label-pinyin-commit.png" -format "%[pixel:p{$row_pixel}]" info:)"
        [[ "$before" != "$after" ]]
        bytes left ''; bytes right ''; stable_sizes
        key Escape
        shot pinyin-closed
        absent pinyin-closed WORKBENCH
        bytes left ''; bytes right ''
        cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
        echo 'PASS genuine Fcitx5 candidate leaves results unchanged; committed 搜索 filters to Search history'
        stop
        return
    fi

    type_text 'no-match-xyz'
    shot empty
    need empty "${PURRMINAL_WORKBENCH_EMPTY_LABEL:-No results}"
    key ctrl+Return
    shot empty-run
    need empty-run WORKBENCH
    need empty-run "${PURRMINAL_WORKBENCH_EMPTY_LABEL:-No results}"
    bytes left ''; bytes right ''; test ! -e "$fixture/unexpected-pty"
    key Escape
    shot canceled
    absent canceled WORKBENCH
    key x
    bytes left x; bytes right ''

    click_at "$((width*3/4))" "$((height/2))"
    click_deck
    shot mouse-open
    need mouse-open WORKBENCH
    type_text 'history'
    shot history-action
    need history-action 'Search history'
    key Return
    shot history-plain-enter
    need history-plain-enter WORKBENCH
    bytes left x; bytes right ''
    if [[ "${PURRMINAL_WORKBENCH_CHECK_HELD:-0}" == 1 ]]; then
        xdotool keydown Control_L keydown Return
        sleep 1.15
        xdotool keyup Return keyup Control_L
        sleep .45
    else
        key ctrl+Return
    fi
    shot find-handoff
    absent find-handoff WORKBENCH
    need find-handoff 'Find in terminal'
    bytes left x; bytes right ''
    key Escape
    shot restored
    absent restored WORKBENCH
    absent restored 'Find in terminal'
    key y
    bytes left x; bytes right y; stable_sizes
    test ! -e "$fixture/unexpected-pty"
    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    echo "PASS $label ($2): keyboard/toolbar, empty Run, exact focus, Find handoff, unchanged PTY sizes and config"
    touch "$fixture/allow-third"
    key ctrl+shift+p
    type_text 'split bottom'
    shot split-preview
    need split-preview WORKBENCH
    click_at "$((width/2-180))" 200
    wait_for test -f "$fixture/bottom.ready"
    shot split-result
    absent split-result WORKBENCH
    bytes left x; bytes right y; bytes bottom ''
    key z
    bytes left x; bytes right y; bytes bottom z
    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    echo "PASS $label ($2): mouse action opened a nested bottom pane and gave it exact keyboard focus"
    stop
}

run_size wide "${PURRMINAL_WORKBENCH_WIDE_SIZE:-1280x760}"
if [[ "$pinyin" != 1 ]]; then run_size compact "${PURRMINAL_WORKBENCH_COMPACT_SIZE:-680x560}"; fi
