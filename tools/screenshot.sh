#!/usr/bin/env bash
# Capture Tabby's actual Linux window on a dedicated X11 test display.
# Usage: BIN=/path/to/purrminal tools/screenshot.sh [OUT_DIR]
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
set -euo pipefail

script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-screenshots.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin" || { echo "Build Tabby first or set BIN: $bin" >&2; exit 2; }
for tool in xdpyinfo xdotool import xauth; do command -v "$tool" >/dev/null; done

# Never send keystrokes to an ordinary desktop display by default. The override
# is for a caller-provided, dedicated and authenticated X11 test display only.
if [[ "${PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY=1         xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Provide a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for this X11 test display}"
for file in split-panes.png settings.png app.log; do
    [[ ! -e "$out/$file" ]] || { echo "Output already exists: $out/$file" >&2; exit 2; }
done
xdpyinfo > "$out/display-info.txt" 2> "$out/display-check.log" || {
    cat "$out/display-check.log" >&2
    exit 1
}

tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-gui-fixture.XXXXXX")"
app_pid=""
cleanup() {
    if [[ -n "$app_pid" ]]; then
        kill "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
    fi
    rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}
chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export PURRMINAL_CONFIG="$tmp/config.toml" PURRMINAL_SIZE=1280x740 PS1='$ '
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$PURRMINAL_CONFIG" <<'TOML'
version = 1
default_profile = "local:demo"

[appearance]
font = "DejaVu Sans Mono"
font_size = 17.0

[[profiles]]
id = "local:demo"
name = "Local shell"
type = "local"

[profiles.options]
command = "/bin/bash"
args = ["--noprofile", "--norc"]
TOML
cat > "$HOME/demo-left.sh" <<'LEFT'
printf '\033[1;36mPurrminal  /  Local shell\033[0m\n\n'
printf 'Platform      '; uname -sm
printf 'Shell         Bash %s\n' "${BASH_VERSION%%\(*}"
printf 'Terminal      %s\n' "$TERM"
printf 'Session       %s\n\n' "$TERM_PROGRAM"
printf '中文字符显示 · UTF-8\n'
LEFT
cat > "$HOME/demo-right.sh" <<'RIGHT'
printf '\033[1;35mSplit pane  /  ANSI color\033[0m\n\n'
for c in 31 32 33 34 35 36 37; do printf '\033[%sm  TEXT  \033[0m' "$c"; done
printf '\n\n'
for c in 41 42 43 44 45 46 47; do printf '\033[%sm        \033[0m' "$c"; done
printf '\n\nWindow size   '; stty size
RIGHT

find_window() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null || true; }
[[ -z "$(find_window)" ]] || { echo "Use a fresh, dedicated display without Tabby windows." >&2; exit 1; }
"$bin" > "$out/app.log" 2>&1 &
app_pid=$!
window=""
for _ in {1..80}; do
    window="$(find_window | head -n1)"
    [[ -n "$window" ]] && break
    kill -0 "$app_pid" 2>/dev/null || { cat "$out/app.log" >&2; exit 1; }
    sleep 0.25
done
[[ -n "$window" ]] || { cat "$out/app.log" >&2; echo 'Tabby window not found.' >&2; exit 1; }
xdotool windowfocus --sync "$window"
key() {
    [[ "$(xdotool getwindowfocus)" == "$window" ]] || { echo 'Tabby lost keyboard focus.' >&2; exit 1; }
    xdotool key --clearmodifiers "$@"
}
run_demo() {
    [[ "$(xdotool getwindowfocus)" == "$window" ]] || { echo 'Tabby lost keyboard focus.' >&2; exit 1; }
    xdotool type --clearmodifiers --delay 20 -- "$1"
    key Return
}
sleep 1
run_demo 'bash demo-left.sh'
sleep 0.5
key ctrl+shift+s
sleep 0.5
run_demo 'bash demo-right.sh'
sleep 0.8
import -window "$window" -strip "$out/split-panes.png"
key ctrl+comma
sleep 0.8
import -window "$window" -strip "$out/settings.png"
if cmp -s "$out/split-panes.png" "$out/settings.png"; then
    echo 'Settings shortcut did not change the window.' >&2
    exit 1
fi
printf '%s\n' "$out/split-panes.png" "$out/settings.png"
