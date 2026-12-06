#!/usr/bin/env bash
# Capture the design-system surfaces (Home, gallery, chrome in every theme) on a
# dedicated Xvfb display. Usage: BIN=... tools/design-shots.sh OUT_DIR [THEMES...]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
out="${1:?usage: $0 OUT_DIR [THEMES...]}"; shift || true
themes=("${@:-graphite}")
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
if [[ "${PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1440x900x24 -nolisten tcp' "$script" "$out" "${themes[@]}"
fi
tmp="$(mktemp -d)"
app_pid=""
cleanup() { [[ -n "$app_pid" ]] && { kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; }; rm -rf -- "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export PURRMINAL_CONFIG="$tmp/config.toml" PURRMINAL_SIZE="${SIZE:-1400x860}" PS1='$ '
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$PURRMINAL_CONFIG" <<TOML
version = 1
default_profile = "local:demo"
[appearance]
language = "${LANG_TAG:-en}"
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
id = "ssh:edge"
name = "edge-relay-07"
type = "ssh"
[profiles.options]
host = "10.40.2.7"
user = "ops"
port = 22
[[profiles]]
id = "ssh:build"
name = "build-node-02"
type = "ssh"
[profiles.options]
host = "build-node-02"
user = "ci"
port = 2222
[[profiles]]
id = "serial:bench"
name = "Bench serial"
type = "serial"
[profiles.options]
port = "/dev/ttyUSB0"
baudrate = 115200
TOML
cat > "$HOME/demo.sh" <<'DEMO'
printf '\033[1;36mPurrminal\033[0m  \033[2m/\033[0m  design lane\n\n'
printf '  \033[32m✓\033[0m tokens      4 themes · 21 color roles\n'
printf '  \033[32m✓\033[0m components  panel · button · tab · badge · toast\n'
printf '  \033[33m●\033[0m motion      spring 420/32 · ease 0.2,0,0,1\n\n'
for c in 31 32 33 34 35 36; do printf '\033[%sm██████\033[0m' "$c"; done; printf '\n'
DEMO
win() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true; }
launch() {
    "$bin" > "$out/app-$1.log" 2>&1 &
    app_pid=$!
    window=""
    for _ in {1..80}; do window="$(win)"; [[ -n "$window" ]] && break; sleep .25; done
    [[ -n "$window" ]] || { cat "$out/app-$1.log" >&2; exit 1; }
    xdotool windowfocus --sync "$window"; sleep 1.2
}
stop() { kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; app_pid=""; sleep .3; }
shot() { import -window "$window" -strip "$out/$1.png"; echo "$out/$1.png"; }
for t in "${themes[@]}"; do
    export PURRMINAL_UI_THEME="$t"
    PURRMINAL_HOME=1 launch "home-$t"
    shot "home-$t"
    xdotool key --clearmodifiers Escape; sleep .4
    xdotool type --clearmodifiers --delay 15 -- 'bash demo.sh'; xdotool key Return; sleep .5
    xdotool key --clearmodifiers ctrl+shift+s; sleep .6
    xdotool type --clearmodifiers --delay 15 -- 'ls --color=always /'; xdotool key Return; sleep .4
    xdotool key --clearmodifiers ctrl+shift+t; sleep .6
    xdotool key --clearmodifiers ctrl+shift+Left; sleep .4
    shot "chrome-$t"
    xdotool key --clearmodifiers ctrl+comma; sleep .8
    shot "settings-$t"
    xdotool key --clearmodifiers Escape; sleep .5
    xdotool key --clearmodifiers ctrl+shift+g; sleep 1
    xdotool key --clearmodifiers Tab; sleep .5
    shot "gallery-$t"
    xdotool key --clearmodifiers space; sleep .7
    for _ in 1 2 3 4 5 6 7 8; do xdotool key --clearmodifiers Next; done; sleep .1
    xdotool mousemove --window "$window" 700 500 click --repeat 12 5; sleep .6
    shot "gallery-$t-lower"
    xdotool mousemove --window "$window" 700 500 click --repeat 30 5; sleep .6
    shot "gallery-$t-end"
    stop
done
