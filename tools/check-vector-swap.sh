#!/usr/bin/env bash
# Native X11 verification of VECTOR same-tab live pane swap; no external sessions.
# BIN=/path/to/purrminal tools/check-vector-swap.sh [output-directory]
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
set -Eeuo pipefail
script="$(realpath "$0")"
base="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [output-directory]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-vector-swap.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$base/target/debug/purrminal}")"; test -x "$bin"
for tool in xdotool xdpyinfo xauth import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use an isolated X11 display}"
: "${XAUTHORITY:?Use X11 authority for the isolated display}"
xdpyinfo > "$out/display-info.txt"
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
export OMP_THREAD_LIMIT=1
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-swap-probe.XXXXXX")"
pid=""
stop() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; fi
}
trap 'stop; rm -rf -- "$tmp"' EXIT
trap 'echo "FAIL ${label:-setup} at line $LINENO: $BASH_COMMAND" >&2' ERR

python="$(command -v python3)"
cat > "$tmp/probe.py" <<'PY'
import json, os, pathlib, secrets, select, time, tty

root = pathlib.Path(os.environ["PURRMINAL_VECTOR_SWAP_PROBE"])
for name, content in [("build", "BUILD OUTPUT"), ("monitor", "MONITOR OUTPUT"), ("logs", "LOGS OUTPUT")]:
    try:
        raw = (root / (name + ".raw")).open("xb", buffering=0)
    except FileExistsError:
        continue
    break
else:
    (root / "unexpected-shell").touch()
    raise RuntimeError("unexpected fourth shell")

def publish(suffix, value):
    target = root / (name + suffix)
    temp = target.with_suffix(target.suffix + ".next")
    temp.write_text(value)
    temp.replace(target)

tty.setraw(0)
pid = os.getpid()
publish(".identity", f"{pid}:{secrets.token_hex(8)}")
# Print only once. These lines must move with the live terminal buffer.
os.write(1, f"\x1b]0;{content}\a{content}\r\nLocal fixture output.\r\n".encode())
previous = None
while not (root / (name + ".exit")).exists():
    current = tuple(os.get_terminal_size(0))
    if current != previous:
        publish(".size", json.dumps(current))
        previous = current
    publish(".beat", str(time.monotonic_ns()))
    if select.select([0], [], [], .08)[0]:
        chunk = os.read(0, 128)
        if not chunk:
            break
        raw.write(chunk)
PY

wait_for() {
    for _ in {1..75}; do "$@" && return 0; kill -0 "$pid" 2>/dev/null || return 1; sleep .15; done
    echo "Timed out: $*" >&2; return 1
}
window_id() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1; }
key() { xdotool key --clearmodifiers "$1"; sleep .38; }
type_text() { xdotool type --clearmodifiers --delay 24 "$1"; sleep .42; }
point() { xdotool mousemove --window "$window" -- "$1" "$2"; sleep .12; }
click_at() { point "$1" "$2"; xdotool mousedown 1; sleep .09; xdotool mouseup 1; sleep .42; }
drag() { point "$1" "$2"; xdotool mousedown 1; sleep .16; point "$3" "$4"; xdotool mouseup 1; sleep .55; }
shot() { import -window "$window" -strip "$out/$label-$1.png"; }
has() {
    local img="$out/$label-$1.png" token="${2//[[:space:]]/}"
    if tesseract "$img" stdout --psm 11 2>/dev/null |
        tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null; then return 0; fi
    convert "$img" -colorspace Gray -negate -contrast-stretch 1x1 -resize 175% "$fixture/ocr.png"
    tesseract "$fixture/ocr.png" stdout --psm 11 2>/dev/null |
        tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null
}
need() { has "$1" "$2" || { echo "$label: missing '$2' in $1" >&2; exit 1; }; }
absent() { if has "$1" "$2"; then echo "$label: unexpected '$2' in $1" >&2; exit 1; fi; }
pane_output() {
    local image="$out/$label-$1.png" x="$2" y="$3" token="${4//[[:space:]]/}"
    convert "$image" -crop "146x34+$x+$y" +repage -colorspace Gray -negate \
        -contrast-stretch 1x1 -resize 260% "$fixture/pane-ocr.png"
    tesseract "$fixture/pane-ocr.png" stdout --psm 6 2>/dev/null |
        tr -d '[:space:]' | grep -Fi -- "$token" >/dev/null
}
bytes() {
    local role="$1" expected="$2"
    # Writes observed in a different PTY process are asynchronous. Wait for
    # the expected bytes exactly; never resend input or accept extras.
    if [[ -n "$expected" ]]; then
        for _ in {1..12}; do
            if printf '%s' "$expected" | cmp -s - "$fixture/$role.raw"; then return; fi
            sleep .08
        done
    fi
    if ! printf '%s' "$expected" | cmp - "$fixture/$role.raw"; then
        echo "$label: unexpected $role PTY bytes (hex)" >&2; od -An -tx1 "$fixture/$role.raw" >&2; exit 1
    fi
}
snapshot() {
    "$python" - "$fixture" "$out/$label-$1.json" <<'PY'
import json, pathlib, sys
root, output = map(pathlib.Path, sys.argv[1:])
data = {}
for name in ("build", "monitor", "logs"):
    data[name] = {field: (root / (name + "." + field)).read_text()
                  for field in ("identity", "size", "beat")}
    data[name]["size"] = json.loads(data[name]["size"])
    data[name]["beat"] = int(data[name]["beat"])
output.write_text(json.dumps(data, sort_keys=True) + "\n")
PY
}
assert_snapshot() {
    "$python" - "$out/$label-$1.json" "$out/$label-$2.json" "$3" <<'PY'
import json, sys
with open(sys.argv[1]) as f: a = json.load(f)
with open(sys.argv[2]) as f: b = json.load(f)
mode = sys.argv[3]
for name in a:
    assert a[name]["identity"] == b[name]["identity"], (name, a, b)
    if not (mode == "stale" and name == "monitor"):
        assert a[name]["beat"] < b[name]["beat"], (name, a, b)
sizes = lambda data: {k: data[k]["size"] for k in data}
x, y = sizes(a), sizes(b)
if mode in ("same", "stale"):
    assert x == y, (x, y)
elif mode == "swap":
    assert x["build"] != x["logs"], x
    assert y["build"] == x["logs"] and y["logs"] == x["build"] and y["monitor"] == x["monitor"], (x, y)
elif mode == "nested":
    assert x["logs"] == y["logs"], (x, y)
    assert x["monitor"][0] == y["monitor"][0] and x["build"][0] == y["build"][0], (x, y)
    assert y["monitor"][1] >= x["monitor"][1] + 2 and y["build"][1] <= x["build"][1] - 2, (x, y)
else:
    raise AssertionError(mode)
PY
}
open_swap() {
    key ctrl+shift+p
    type_text 'swap pane positions'
    key ctrl+Return
    shot swap-open
    need swap-open 'SWAP PANE POSITIONS'
    need swap-open 'Apply swap'
}
jump() {
    key ctrl+shift+p
    key ctrl+j
    type_text "tab 01 pane $1"
    shot "lookup-$1"
    need "lookup-$1" "$2"
    key ctrl+Return
    shot "opened-$1"
    absent "opened-$1" WORKBENCH
}

run_size() {
    label="$1"; fixture="$tmp/$label"
    mkdir -p "$fixture"/{home,config,cache,data,runtime}; chmod 700 "$fixture/runtime"
    export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config"
    export XDG_CACHE_HOME="$fixture/cache" XDG_DATA_HOME="$fixture/data"
    export XDG_RUNTIME_DIR="$fixture/runtime" PURRMINAL_CONFIG="$fixture/config.toml"
    export PURRMINAL_SIZE="$2" PURRMINAL_VECTOR_SWAP_PROBE="$fixture"
    "$python" - "$PURRMINAL_CONFIG" "$python" "$tmp/probe.py" <<'PY'
import json, pathlib, sys
file, exe, probe = sys.argv[1:]
q = json.dumps
pathlib.Path(file).write_text(f"""version = 1
default_profile = "local:swap"
[[profiles]]
id = "local:swap"
name = "Local vector swap"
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
    wait_for test -s "$fixture/build.size"; sleep .45
    read -r width height < <(xdotool getwindowgeometry --shell "$window" | awk -F= '
        $1=="WIDTH" {w=$2} $1=="HEIGHT" {h=$2} END {print w,h}')
    [[ "${width}x${height}" == "$2" ]]
    key ctrl+shift+p
    type_text 'swap pane positions'
    key ctrl+Return
    shot single-unavailable
    need single-unavailable 'This tab only has one pane'
    bytes build ''
    key Escape

    key ctrl+shift+s
    wait_for test -s "$fixture/monitor.size"; sleep .30
    local root_sash=$((width*64/100)) right_mid=$(((width + width*64/100)/2))
    local mid_y=$((36+(height-36-23)/2)) delta=$(((height-36-23)/8))
    drag "$((width/2))" 180 "$root_sash" 180
    key ctrl+shift+d
    wait_for test -s "$fixture/logs.size"; sleep .40
    click_at "$((width/4))" 105
    key a
    bytes build a; bytes monitor ''; bytes logs ''
    snapshot before
    shot before-swap
    pane_output before-swap 7 39 'BUILD OUTPUT'
    pane_output before-swap "$((root_sash + 10))" 39 'MONITOR OUTPUT'
    pane_output before-swap "$((root_sash + 10))" "$mid_y" 'LOGS OUTPUT'

    # Text has no destination in this chooser. Neither an empty Apply nor
    # plain Enter on a selected draft can send bytes or change the layout.
    open_swap
    type_text 'not terminal input'
    key ctrl+Return
    shot no-target
    need no-target 'Apply swap'
    if [[ "$label" == compact ]]; then
        # In this unequal fixture the right-bottom diagram cell is at 03.
        click_at "$((width/2+220))" 195
    else
        key Down; key Down
    fi
    key Return
    shot swap-draft
    need swap-draft 'TARGET 03'
    need swap-draft 'Apply swap'
    key Escape
    snapshot canceled
    assert_snapshot before canceled same
    bytes build a; bytes monitor ''; bytes logs ''

    open_swap
    key Down; key Down
    shot swap-target
    need swap-target 'SOURCE 01'
    need swap-target 'TARGET 03'
    if [[ "$label" == compact ]]; then
        # Locate the enabled button by its interior fill, outside the diagram.
        local px=$((width/2+238)) py
        py="$(convert "$out/$label-swap-target.png" -crop "1x110+${px}+225" +repage -depth 8 txt:- |
            awk -F '[:,]' '/#203A44/ {print $2+225; exit}')"
        test -n "$py"
        click_at "$px" "$py"
    else
        # Hold explicit Apply over the UI-to-PTY focus transition.
        xdotool keydown Control_L keydown Return; sleep 1.12
        xdotool keyup Return keyup Control_L; sleep .52
    fi
    shot after-swap
    absent after-swap 'Apply swap'
    bytes build a; bytes monitor ''; bytes logs ''
    key b
    bytes build ab; bytes monitor ''; bytes logs ''
    snapshot swapped
    assert_snapshot before swapped swap
    pane_output after-swap 7 39 'LOGS OUTPUT'
    pane_output after-swap "$((root_sash + 10))" 39 'MONITOR OUTPUT'
    pane_output after-swap "$((root_sash + 10))" "$mid_y" 'BUILD OUTPUT'

    # Old spatial numbers must be discarded. The role PID does not change.
    jump 01 'LOGS OUTPUT'
    key c
    bytes build ab; bytes monitor ''; bytes logs c
    jump 03 'BUILD OUTPUT'
    key d
    bytes build abd; bytes monitor ''; bytes logs c

    # Nested divider ID was originally derived from Logs, now at the left.
    # Dragging it still moves only the two right-hand terminals.
    drag "$right_mid" "$mid_y" "$right_mid" "$((mid_y + delta))"
    snapshot nested
    assert_snapshot swapped nested nested
    point "$right_mid" "$((mid_y + delta))"
    xdotool click --repeat 2 --delay 95 1; sleep .58
    snapshot reset
    assert_snapshot swapped reset same
    bytes build abd; bytes monitor ''; bytes logs c

    # Source is Build at 03; the second selectable destination is Monitor at 02.
    open_swap
    key Down; key Down
    shot selected-live
    need selected-live 'TARGET 02'
    touch "$fixture/monitor.exit"
    sleep 1.15
    shot stale-selected
    snapshot stale_before
    key ctrl+Return
    shot stale-refused
    need stale-refused 'Destination is no longer running'
    need stale-refused 'Apply swap'
    snapshot stale_after
    assert_snapshot stale_before stale_after stale
    key Escape
    key e
    bytes build abde; bytes monitor ''; bytes logs c

    # Reflow from zoom can scroll older output above the viewport. Check
    # zoom refusal after the retained-output and geometry assertions.
    key ctrl+alt+Return
    key ctrl+shift+p
    type_text 'swap pane positions'
    key ctrl+Return
    shot zoom-unavailable
    need zoom-unavailable 'Restore the split before swapping panes'
    bytes build abde; bytes monitor ''; bytes logs c
    key Escape
    key ctrl+alt+Return

    cmp "$fixture/original.toml" "$PURRMINAL_CONFIG"
    test ! -e "$fixture/unexpected-shell"
    echo "PASS $label ($2): swap retained identity/output/focus, sizes crossed exactly, position lookup refreshed, divider stayed at its split, Escape and stale Apply refused"
    stop
}

if [[ "${PURRMINAL_SWAP_ONLY:-both}" != compact ]]; then run_size wide "${PURRMINAL_SWAP_WIDE_SIZE:-1280x760}"; fi
if [[ "${PURRMINAL_SWAP_ONLY:-both}" != wide ]]; then run_size compact "${PURRMINAL_SWAP_COMPACT_SIZE:-680x560}"; fi
