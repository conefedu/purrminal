#!/usr/bin/env bash
# Exercise real Fcitx5/XIM conversion (not paste or synthetic IME callbacks).
# Requires Fcitx5 with Pinyin and a UTF-8 locale, Xvfb, xdotool, ImageMagick, Python 3.
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0

script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-pinyin.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin" || { echo "Build Tabby first or set BIN: $bin" >&2; exit 2; }
for tool in xdotool xprop import xauth python3 fcitx5; do
    command -v "$tool" >/dev/null
done

# Global X11 keystrokes must never reach an ordinary desktop.
if [[ "${PURRMINAL_PINYIN_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_PINYIN_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x920x24 -nolisten tcp' \
        "$script" "$out"
fi
: "${DISPLAY:?Provide a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for this X11 test display}"
test -s "$XAUTHORITY"
xim_owners="$(xprop -root XIM_SERVERS)"
if [[ "$xim_owners" == *'@server='* ]]; then
    echo "An XIM server already owns this display; use a new test display." >&2
    exit 2
fi
umask 077
for file in fcitx.log app.log pinyin-candidates.png pinyin-committed.png; do
    [[ ! -e "$out/$file" ]] || { echo "Output already exists: $out/$file" >&2; exit 2; }
done
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-pinyin-fixture.XXXXXX")"
app="" im=""
cleanup() {
    for pid in "$app" "$im"; do
        [[ -n "$pid" ]] || continue
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{home,config/fcitx5,cache,data,runtime}
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export FCITX_CONFIG_HOME="$tmp/config/fcitx5" FCITX_DATA_HOME="$tmp/data/fcitx5"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$tmp/absent-bus"
export XMODIFIERS=@im=fcitx LC_ALL="${PURRMINAL_PINYIN_LOCALE:-C.UTF-8}"
export PURRMINAL_CONFIG="$tmp/config.toml" PURRMINAL_SIZE=1100x630
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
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
window_ids() { xdotool search --onlyvisible --name 'Purrminal$'; }
windows="$(wait_for window_ids)"
window="${windows%%$'\n'*}"
xdotool windowmove "$window" 105 60
sleep 2
xdotool windowfocus --sync "$window"
wait_for test -f "$tmp/left"
sleep 1  # Allow the native XIM handshake after the window becomes visible.
key() {
    kill -0 "$app" && kill -0 "$im"
    xdotool key --delay 110 "$@"
    sleep .4
}
expect() {
    "$python" - "$tmp" "$1" "$2" <<'PY'
import pathlib
import sys
base = pathlib.Path(sys.argv[1])
errors = []
for pane, expected in zip(("left", "right"), sys.argv[2:]):
    actual = (base / pane).read_bytes()
    if actual != expected.encode("utf-8"):
        errors.append(f"{pane}: expected {expected!r}, got bytes {actual.hex(' ')}")
if errors:
    raise SystemExit("\n".join(errors))
PY
}
key ctrl+shift+s
wait_for test -f "$tmp/right"
xdotool mousemove --window "$window" 160 160 click 1
key z
expect z ""
key ctrl+space n i h a o
expect z ""  # Uncommitted Pinyin should not reach either PTY.
key space
expect z你好 ""
key s h i j i e
expect z你好 ""
key Escape
expect z你好 ""
if [[ "${PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET:-0}" == 1 ]]; then
    # Hold an unfinished candidate in the left pane, then switch without Escape.
    key n i
    expect z你好 ""
fi
xdotool mousemove --window "$window" 835 160 click 1
sleep .45
right_prefix=""
if [[ "${PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET:-0}" == 1 ]]; then
    key space
    expect z你好 " "
    right_prefix=" "
fi
key z h o n g g u o
expect z你好 "$right_prefix"
import -window root -strip "$out/pinyin-candidates.png"
key space
expect z你好 "${right_prefix}中国"
sleep .5
expect z你好 "${right_prefix}中国"
import -window root -strip "$out/pinyin-committed.png"
if [[ "${PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET:-0}" == 1 ]]; then
    echo 'PASS mouse focus switch cancels old composition; raw Space and a fresh commit work'
    key n i
    expect z你好 " 中国"
    key ctrl+alt+Left
    key space
    expect "z你好 " " 中国"
    key n i h a o
    expect "z你好 " " 中国"
    key space
    expect "z你好 你好" " 中国"
    key ctrl+space y
    expect "z你好 你好y" " 中国"
    echo 'PASS keyboard pane navigation cancels composition; fresh input and raw mode still work'
fi
cmp "$PURRMINAL_CONFIG" "$tmp/config.before"

echo 'PASS Fcitx5/XIM: raw ASCII control, Chinese commits once per focused PTY, and Escape writes nothing'
printf 'Left PTY: %s\nRight PTY: %s\n' "$(od -An -tx1 "$tmp/left" | xargs)" "$(od -An -tx1 "$tmp/right" | xargs)"
