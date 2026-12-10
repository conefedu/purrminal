#!/usr/bin/env bash
# Real Fcitx5/XIM, two owned PTY children, always a fresh Xvfb. No ambient input desktop.
set -euo pipefail
umask 077

script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin" || { echo "Build Purrminal first or set BIN" >&2; exit 2; }
for tool in Xvfb xvfb-run xdotool xprop import xauth python3 fcitx5; do
    command -v "$tool" >/dev/null || { echo "Missing X11/Pinyin prerequisite: $tool" >&2; exit 2; }
done
case "${PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET:-0}" in
    0) mode=stock ;;
    1) mode=patched ;;
    *) echo "Invalid focus-reset mode (expected 0 or 1)" >&2; exit 2 ;;
esac
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/purrminal-pinyin.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
for file in display.log fcitx.log app.log pinyin-candidates.png pinyin-committed.png pinyin-trace.jsonl; do
    [[ ! -e "$out/$file" && ! -L "$out/$file" ]] || { echo "Output already exists: $file" >&2; exit 2; }
done
tmp="$(mktemp -d "${TMPDIR:-/tmp}/purrminal-xim.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config/fcitx5,cache,data,state,runtime}
# Always invoke the inner driver through our own authenticated xvfb-run. There
# is deliberately no inner-mode user flag, even on an existing test desktop.
clean=(env -i PATH="$PATH" HOME="$tmp/home" TMPDIR="$tmp" LANG=C.UTF-8)
: > "$tmp/Xauthority"
for allow in LD_LIBRARY_PATH VK_ICD_FILENAMES; do
    [[ -z "${!allow:-}" ]] || clean+=("$allow=${!allow}")
done
"${clean[@]}" xvfb-run -a -f "$tmp/Xauthority" -e "$out/display.log" -s '-screen 0 1380x920x24 -nolisten tcp' \
    bash --noprofile --norc -seu -o pipefail -- "$bin" "$out" "$tmp" "$mode" \
    "$repo/tools/pinyin-pane-receipt.py" "${PURRMINAL_PINYIN_LOCALE:-C.UTF-8}" <<'PRIVATE_X11'
bin=$1 out=$2 tmp=$3 mode=$4 oracle=$5
umask 077
# Reject any display not provided by this invocation's Xvfb child; check
# before querying windows, typing, clicking, or taking fixture screenshots.
[[ "$DISPLAY" =~ ^:([0-9]+)$ && "$XAUTHORITY" == "$tmp/Xauthority" && -s "$XAUTHORITY" ]]
display_number=${DISPLAY#:}
read -r server_pid < "/tmp/.X${display_number}-lock"
[[ "$server_pid" =~ ^[0-9]+$ && "$(cat "/proc/$server_pid/comm")" == Xvfb ]]
[[ "$(awk '/^PPid:/{print $2}' "/proc/$server_pid/status")" == "$PPID" ]]
xim_owners="$(xprop -root XIM_SERVERS)"
[[ "$xim_owners" != *'@server='* ]] || { echo "Unexpected pre-existing XIM server" >&2; exit 2; }

app="" im=""
cleanup() {
    for pid in "$app" "$im"; do
        [[ -n "$pid" ]] || continue
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT
export XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_STATE_HOME="$tmp/state"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export FCITX_CONFIG_HOME="$tmp/config/fcitx5" FCITX_DATA_HOME="$tmp/data/fcitx5"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$tmp/absent-bus"
export XMODIFIERS=@im=fcitx LC_ALL="$6"
export PURRMINAL_CONFIG="$tmp/config.toml" PURRMINAL_SIZE=1100x630
[[ "$(locale charmap)" == UTF-8 ]]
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

# No desktop integration, existing bus, cloud suggestions or remote profiles.
fcitx5 --disable all --enable xcb,xim,classicui,keyboard,pinyin,punctuation \
    -u classicui > "$out/fcitx.log" 2>&1 &
im=$!
wait_for() {
    for _ in {1..80}; do "$@" && return 0; sleep .15; done
    echo "Timed out: $*" >&2
    return 1
}
xim_ready() { kill -0 "$im" && xprop -root XIM_SERVERS | grep -q @server=fcitx; }
wait_for xim_ready

python="$(command -v python3)"
"$python" - "$PURRMINAL_CONFIG" "$python" "$tmp" <<'PY'
import json
import pathlib
import sys
cfg, py, tmp = sys.argv[1:]
root = pathlib.Path(tmp)
(root / "record.py").write_text("""
import os, sys, tty
base = sys.argv[1]
tty.setraw(0)
for pane in ('left', 'right'):
    try:
        record = open(os.path.join(base, pane), 'xb', buffering=0)
    except FileExistsError:
        continue
    break
else:
    raise SystemExit('unexpected third PTY')
with record:
    with open(os.path.join(base, pane + ".pid"), "x") as identity:
        identity.write(str(os.getpid()))
    os.write(1, (pane.capitalize() + ' pane ready\\r\\n').encode())
    while data := os.read(0, 1024):
        record.write(data)
        os.write(1, data)
""")
q = json.dumps
pathlib.Path(cfg).write_text(f"""version = 1
default_profile = "local:pinyin"
[appearance]
font = "Noto Sans Mono CJK SC"
font_size = 18.0
[[profiles]]
id = "local:pinyin"
name = "Pinyin input test"
type = "local"
[profiles.options]
command = {q(py)}
args = [{q(str(root / "record.py"))}, {q(tmp)}]
""")
PY
cp "$PURRMINAL_CONFIG" "$tmp/config.before"
"$bin" > "$out/app.log" 2>&1 &
app=$!
window_ids() { xdotool search --all --onlyvisible --pid "$app" --name 'Purrminal$'; }
windows="$(wait_for window_ids)"
[[ "$windows" =~ ^[0-9]+$ ]] || { echo "Expected just one owned Purrminal window" >&2; exit 2; }
window="$windows"
xdotool windowmove "$window" 105 60
sleep 2
xdotool windowfocus --sync "$window"
wait_for test -s "$tmp/left.pid"
sleep 1  # Allow the native XIM handshake after the window becomes visible.
key() {
    kill -0 "$app"; kill -0 "$im"
    xdotool key --delay 110 "$@"
    sleep .4
}
take() {
    kill -0 "$app"; kill -0 "$im"
    "$python" -IB "$oracle" capture "$tmp" "$1" "$app" >> "$out/pinyin-trace.jsonl"
}
key ctrl+shift+s
wait_for test -s "$tmp/right.pid"
xdotool mousemove --window "$window" 160 160 click 1
key z; take raw-left
key ctrl+space n i h a o; take left-preedit
key space; take left-commit
key s h i j i e; take cancel-preedit
key Escape; take cancel
# Test an actual unfinished candidate before *both* focus switches, on
# both binary classes. No synthetic preedit events or pasted characters.
key n i h a o; take mouse-preedit
xdotool mousemove --window "$window" 835 160 click 1
sleep .45; take mouse-focus
key space; take mouse-space
key z h o n g g u o; take right-preedit
import -window root -strip "$out/pinyin-candidates.png"
key space; take right-commit
import -window root -strip "$out/pinyin-committed.png"
key n i h a o; take keyboard-preedit
key ctrl+alt+Left; take keyboard-focus
key space; take keyboard-space
key n i h a o; take left-fresh-preedit
key space; take left-fresh-commit
key ctrl+space y; take raw-restored
cmp "$PURRMINAL_CONFIG" "$tmp/config.before"
"$python" -IB "$oracle" verify "$out/pinyin-trace.jsonl" "$mode" "$bin"
PRIVATE_X11
