#!/usr/bin/env bash
# Real X11 pointer drags and actual PTY dimensions, with disposable local shells.
# Usage: BIN=/path/to/purrminal tools/check-split-resize.sh [OUT_DIR]
set -euo pipefail
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-resize-check.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xauth xdpyinfo xdotool import python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_RESIZE_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_RESIZE_TEST_ISOLATED_DISPLAY=1         xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use an isolated X11 display}"
: "${XAUTHORITY:?Provide X11 authentication}"
xdpyinfo > "$out/display-info.txt"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-resize-fixture.XXXXXX")"
pid=""
stop() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    rm -rf -- "$tmp"
}
trap stop EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE="${PURRMINAL_RESIZE_WINDOW_SIZE:-1000x620}" PURRMINAL_RESIZE_PROBE="$tmp"
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$tmp/probe.py" <<'PY'
import json, os, pathlib, select, tty
root = pathlib.Path(os.environ["PURRMINAL_RESIZE_PROBE"])
for i in range(1, 8):
    try:
        raw = (root / f"pane-{i}.raw").open("xb", buffering=0)
    except FileExistsError:
        continue
    break
else:
    raise RuntimeError("unexpected extra terminal pane")
tty.setraw(0)
last = None
while True:
    size = tuple(os.get_terminal_size(0))
    if size != last:
        last = size
        temp = root / f"pane-{i}.tmp"
        temp.write_text(json.dumps(size))
        temp.replace(root / f"pane-{i}.size")
        c, r = size
        os.write(1, f"\x1b[2J\x1b[HPANE {i}  |  LOCAL TEST\r\n\r\n{c} columns  x  {r} rows\r\n".encode())
    if select.select([0], [], [], .05)[0]:
        if not (chunk := os.read(0, 128)):
            break
        raw.write(chunk)
PY
python3 - "$(command -v python3)" "$tmp/probe.py" "$PURRMINAL_CONFIG" <<'PY'
from pathlib import Path
import sys, json
cmd, script, config = sys.argv[1:]
q = json.dumps
Path(config).write_text(f"""version = 1
default_profile = "local:resize"
[[profiles]]
id = "local:resize"
name = "Local resize test"
type = "local"
[profiles.options]
command = {q(cmd)}
args = [{q(script)}]
[terminal]
pane_resize_step = 0.2
[hotkeys]
pane-increase-horizontal = ["Ctrl-Alt-Shift-H"]
pane-decrease-horizontal = ["Ctrl-Alt-Shift-L"]
pane-increase-vertical = ["Ctrl-Alt-Shift-J"]
pane-decrease-vertical = ["Ctrl-Alt-Shift-K"]
""")
PY
cp "$PURRMINAL_CONFIG" "$tmp/config.before"
"$bin" > "$out/app.log" 2>&1 & pid=$!
wait_for() {
    for _ in {1..80}; do "$@" && return 0; kill -0 "$pid" || return 1; sleep .15; done
    echo "Timed out: $*" >&2; return 1
}
window_id() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1; }
window="$(wait_for window_id)"
xdotool windowfocus --sync "$window"
# Position inside the isolated desktop so releasing above the window is possible.
xdotool windowmove "$window" 100 80
read -r width height < <(xdotool getwindowgeometry --shell "$window" | awk -F= '
    $1=="WIDTH" {w=$2} $1=="HEIGHT" {h=$2} END {print w,h}')
(( width >= 800 && height >= 500 ))
wait_for test -s "$tmp/pane-1.size"
key() { xdotool key --clearmodifiers "$1"; sleep .4; }
point() { xdotool mousemove --window "$window" -- "$1" "$2"; sleep .14; }
drag() {
    point "$1" "$2"; xdotool mousedown 1; sleep .16
    point "$3" "$4"; xdotool mouseup 1; sleep .45
}
shot() { import -window "$window" -strip "$out/$1.png"; }
snapshot() {
    python3 - "$tmp" "$out/$1.json" <<'PY'
import json, pathlib, sys
root, output = map(pathlib.Path, sys.argv[1:])
data = {p.stem: json.loads(p.read_text()) for p in sorted(root.glob("pane-*.size"))}
output.write_text(json.dumps(data, sort_keys=True))
print(output.stem, data)
PY
}
assert_sizes() {
    python3 - "$out" "$1" "$2" "$3" <<'PY'
import json, pathlib, sys
root, before, after, check = sys.argv[1:]
p = pathlib.Path(root)
a, b = (json.loads((p/f"{name}.json").read_text()) for name in (before, after))
def same(i): return a[f"pane-{i}"] == b[f"pane-{i}"]
x, y = a["pane-1"], b["pane-1"]
u, v = a["pane-2"], b["pane-2"]
if check == "horizontal":
    assert y[0] >= x[0] + 12 and v[0] <= u[0] - 12 and y[1] == x[1] and u[1] == v[1], (
        "horizontal drag did not resize only the two columns", a, b)
elif check == "vertical":
    w, z = a["pane-3"], b["pane-3"]
    assert same(1) and v[0] == u[0] and z[0] == w[0] and v[1] >= u[1] + 4 and z[1] <= w[1] - 4, (
        "vertical nested drag did not resize only its two rows", a, b)
elif check == "clamp":
    assert y[0] >= x[0] + 8 and 6 <= v[0] <= 17 and b["pane-3"][0] == v[0], ("insufficient min size", a, b)
elif check == "equal":
    assert abs(y[0] - v[0]) <= 1 and not same(3) and v[1] == u[1] and b["pane-3"][1] == a["pane-3"][1], (
        "double click did not restore just this divider", a, b)
elif check == "unchanged":
    assert a == b, ("dimensions changed unexpectedly", a, b)
elif check == "original-tab":
    assert all(same(i) for i in (1, 2, 3)), ("another tab changed original layout", a, b)
else:
    raise AssertionError(check)
PY
}

key ctrl+shift+s
wait_for test -s "$tmp/pane-2.size"
sleep .35
snapshot even
shot even
# Keep the right pane focused: shrinking it grows the left, then widening
# it restores the original split. A missing vertical axis is a no-op.
key ctrl+alt+shift+l
snapshot key_narrow_right
assert_sizes even key_narrow_right horizontal
key ctrl+alt+shift+h
key ctrl+alt+shift+j
snapshot key_even
assert_sizes even key_even unchanged
[[ ! -s "$tmp/pane-1.raw" && ! -s "$tmp/pane-2.raw" ]]
mid=$(( width / 2 )); root_sash=$(( width * 72 / 100 )); cross=200
drag "$mid" "$cross" "$root_sash" "$cross"
snapshot wide_left
assert_sizes even wide_left horizontal
shot horizontal
[[ ! -s "$tmp/pane-1.raw" && ! -s "$tmp/pane-2.raw" ]]
xdotool type --clearmodifiers still_right; sleep .3
grep -Fxq still_right "$tmp/pane-2.raw"; test ! -s "$tmp/pane-1.raw"

key ctrl+shift+d
wait_for test -s "$tmp/pane-3.size"
sleep .35
snapshot nested_even
# Bottom pane focus: changing height uses the nested vertical divider,
# not the outer horizontal one. No modifier chord may reach any raw PTY.
key ctrl+alt+shift+k
snapshot key_short_bottom
assert_sizes nested_even key_short_bottom vertical
key ctrl+alt+shift+j
snapshot key_nested_even
assert_sizes nested_even key_nested_even unchanged
grep -Fxq still_right "$tmp/pane-2.raw"
[[ ! -s "$tmp/pane-1.raw" && ! -s "$tmp/pane-3.raw" ]]
inside_right=$(( (root_sash + width) / 2 ))
# Match the workbench chrome: the 36px toolbar and 23px status strip
# are outside the pane tree, so do not aim at the whole-window midpoint.
toolbar_px=36
status_px=23
body_height=$(( height - toolbar_px - status_px ))
mid_y=$(( toolbar_px + body_height / 2 ))
target_y=$(( mid_y + body_height / 6 ))
# Cross into the left half during the drag. The grabbed right divider owns it.
drag "$inside_right" "$mid_y" "$((width/4))" "$target_y"
snapshot nested_resized
assert_sizes nested_even nested_resized vertical
shot nested-resized
[[ ! -s "$tmp/pane-1.raw" && ! -s "$tmp/pane-3.raw" ]]
grep -Fxq still_right "$tmp/pane-2.raw"
xdotool type --clearmodifiers still_bottom; sleep .3
grep -Fxq still_bottom "$tmp/pane-3.raw"

# Release above the app, then move back without pressing: no stale drag.
drag "$root_sash" "$cross" "$((width - 3))" -20
snapshot narrow_right
assert_sizes nested_resized narrow_right clamp
point "$((width/4))" "$cross"
sleep .3
snapshot after_release
assert_sizes narrow_right after_release unchanged

# The wide window's min sibling is 80 px; click the visible divider twice.
clamped_sash=$(( width - 80 - 4 ))
point "$clamped_sash" "$cross"
xdotool click --repeat 2 --delay 95 1
sleep .6
snapshot reset
assert_sizes narrow_right reset equal
shot reset-horizontal
grep -Fxq still_bottom "$tmp/pane-3.raw"
grep -Fxq still_right "$tmp/pane-2.raw"
test ! -s "$tmp/pane-1.raw"

# A fresh tab can set its own 50/50 split, without changing the old tree.
key ctrl+shift+t
wait_for test -s "$tmp/pane-4.size"
key ctrl+shift+s
wait_for test -s "$tmp/pane-5.size"
sleep .3
snapshot new_tab_even
python3 - "$out/new_tab_even.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
assert abs(d["pane-4"][0] - d["pane-5"][0]) <= 1, d
PY
drag "$mid" "$cross" "$((width*36/100))" "$cross"
snapshot new_tab_resized
python3 - "$out/new_tab_even.json" "$out/new_tab_resized.json" <<'PY'
import json, sys
a, b = map(lambda path: json.load(open(path)), sys.argv[1:])
assert b["pane-4"][0] <= a["pane-4"][0]-6 and b["pane-5"][0] >= a["pane-5"][0]+6, (a,b)
PY
key ctrl+shift+Left
snapshot old_tab_restored
assert_sizes reset old_tab_restored original-tab
xdotool type --clearmodifiers _restored; sleep .35
grep -Fxq still_bottom_restored "$tmp/pane-3.raw"
test ! -s "$tmp/pane-4.raw" && test ! -s "$tmp/pane-5.raw"
cmp "$PURRMINAL_CONFIG" "$tmp/config.before"
echo 'PASS actual PTY geometry: both axes, nested ownership, min size, outside release, equal-size reset, per-tab isolation, stable focus, no leaked input'
