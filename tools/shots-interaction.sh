#!/usr/bin/env bash
# Capture the interaction layer (palette, context menu, tabs, broadcast, toasts, links)
# on a private Xvfb display. Usage: BIN=/path/to/purrminal tools/shots-interaction.sh OUT_DIR
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
out="${1:?usage: $0 OUT_DIR}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
if [[ "${PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?}"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/purr-ix.XXXXXX")"
app_pid=""
cleanup() { [[ -n "$app_pid" ]] && kill "$app_pid" 2>/dev/null; wait "$app_pid" 2>/dev/null || true; rm -rf -- "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime,state}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_STATE_HOME="$tmp/state"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export PURRMINAL_CONFIG="$tmp/config.toml" PURRMINAL_SIZE=1280x740 PS1='$ '
export VK_ICD_FILENAMES="${VK_ICD_FILENAMES:-/usr/share/vulkan/icd.d/lvp_icd.json}"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$PURRMINAL_CONFIG" <<'TOML'
version = 1
default_profile = "local:demo"

[appearance]
font = "DejaVu Sans Mono"
font_size = 15.0

[[profiles]]
id = "local:demo"
name = "Local shell"
type = "local"
[profiles.options]
command = "/bin/bash"
args = ["--noprofile", "--norc"]

[[profiles]]
id = "ssh:build"
name = "build-box"
group = "lab"
type = "ssh"
[profiles.options]
host = "build.lab.invalid"
user = "ops"
port = 22

[[profiles]]
id = "ssh:edge"
name = "edge-router"
group = "lab"
type = "ssh"
[profiles.options]
host = "edge.lab.invalid"
user = "admin"
port = 2222
TOML
cat > "$HOME/demo.sh" <<'DEMO'
printf '\033[1;36mPurrminal\033[0m  interaction lane\n\n'
printf 'docs   https://github.com/conefedu/purrminal\n'
printf 'error  ./src/workspace.rs:2412:9  expected `;`\n'
printf 'config ~/.config/purrminal/config.toml\n\n'
for c in 31 32 33 34 35 36; do printf '\033[%sm  ███  \033[0m' "$c"; done; printf '\n'
DEMO
find_window() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null || true; }
"$bin" > "$out/app.log" 2>&1 &
app_pid=$!
window=""
for _ in {1..80}; do
    window="$(find_window | head -n1)"; [[ -n "$window" ]] && break
    kill -0 "$app_pid" 2>/dev/null || { cat "$out/app.log" >&2; exit 1; }
    sleep 0.25
done
[[ -n "$window" ]] || { echo 'window not found' >&2; exit 1; }
xdotool windowfocus --sync "$window"
geo=$(xdotool getwindowgeometry --shell "$window"); eval "$geo"
key() { xdotool key --clearmodifiers "$@"; }
type_() { xdotool type --clearmodifiers --delay 15 -- "$1"; }
shot() { sleep "${2:-0.5}"; import -window "$window" -strip "$out/$1.png"; echo "$out/$1.png"; }
click() { xdotool mousemove --window "$window" "$1" "$2" click "${3:-1}"; }
sleep 1.2
type_ 'bash demo.sh'; key Return; sleep 0.6
# 1. Command palette, fuzzy "sr"
key F1; sleep 0.15; shot 01-palette-open 0.1
type_ 'sr'; shot 02-palette-fuzzy
key Escape; key Escape; sleep 0.3
# 2. Palette scoped to themes with live preview
key F1; type_ '#'; key Down; key Down; shot 03-palette-themes
key Escape; key Escape; sleep 0.3
# 3. Link hover + context menu on the URL line
xdotool mousemove --window "$window" 220 110; sleep 0.3
click 220 110 3; shot 04-context-menu-link
key Escape; sleep 0.3
# 4. Select all + copy -> toast
key ctrl+shift+a; key ctrl+shift+c; shot 05-copy-toast 0.35
sleep 1.8
# 5. Splits + broadcast + focus flash
key ctrl+shift+s; sleep 0.5; key ctrl+shift+d; sleep 0.5
key ctrl+shift+i; sleep 0.2; type_ 'echo hello from every pane'; key Return
shot 06-broadcast 0.6
key ctrl+shift+i; sleep 1.6
# 5b. Find: every match washed, current one solid, n / total counter
key ctrl+shift+f; sleep 0.3; type_ 'every'; key Return; sleep 0.2; key Return; shot 06b-find-all-matches 0.4
key Escape; sleep 0.3
# 6. Zoom pane badge
key ctrl+alt+Return; shot 07-zoom-pane 0.5
key ctrl+alt+Return; sleep 0.3
# 7. Tabs: new tabs, pin, activity, inline rename
key ctrl+shift+t; sleep 0.6; type_ 'top -b -d 0.5 | head -n 400 > /dev/null; echo done'; key Return
key ctrl+shift+t; sleep 0.6
key F1; type_ 'pin'; key Return; sleep 0.4
key ctrl+shift+t; sleep 0.5; type_ 'for i in $(seq 1 30); do echo tick $i; sleep 0.2; done'; key Return; sleep 0.3
key alt+1; sleep 0.8
key ctrl+shift+r; sleep 0.2; type_ 'release lab'; shot 08-tabs-rename-pin-activity 0.3
key Return; sleep 0.3
# 8. Recent hosts in palette (no query)
key F1; shot 09-palette-recent 0.4
key Escape
# 9. Reduced-motion note: Settings page
key ctrl+comma; shot 10-settings 0.6
key Escape
