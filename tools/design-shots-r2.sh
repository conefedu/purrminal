#!/usr/bin/env bash
# Round-2 design captures: Settings (every section, search, narrow), About and
# first-run setup, per UI theme, on a dedicated Xvfb display.
# Usage: BIN=... tools/design-shots-r2.sh OUT_DIR [THEMES...]   (SIZE=WxH, LANG_TAG=en|zh-CN)
set -euo pipefail
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
out="${1:?usage: $0 OUT_DIR [THEMES...]}"; shift || true
themes=("${@:-graphite}")
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
if [[ "${PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1500x940x24 -nolisten tcp' "$script" "$out" "${themes[@]}"
fi
tmp="$(mktemp -d)"
app_pid=""
cleanup() { [[ -n "$app_pid" ]] && { kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; }; rm -rf -- "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export PURRMINAL_SIZE="${SIZE:-1400x860}" PS1='$ ' PURRMINAL_ONBOARDING=0
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cfg="$tmp/config.toml"
cat > "$cfg" <<TOML
version = 1
default_profile = "local:demo"
[appearance]
language = "${LANG_TAG:-en}"
font = "DejaVu Sans Mono"
font_size = 15.0
[[groups]]
id = "fleet"
name = "Fleet"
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
group = "fleet"
[profiles.options]
host = "10.40.2.7"
user = "ops"
port = 22
[[profiles]]
id = "ssh:build"
name = "build-node-02"
type = "ssh"
group = "fleet"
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
[[profiles]]
id = "telnet:lab"
name = "Lab switch"
type = "telnet"
[profiles.options]
host = "10.0.0.2"
port = 23
TOML
# A Tabby config for the import step of first-run setup.
mkdir -p "$XDG_CONFIG_HOME/tabby"
cat > "$XDG_CONFIG_HOME/tabby/config.yaml" <<'YAML'
version: 3
profiles:
  - type: ssh
    name: prod-gateway
    id: ssh:custom:prod
    options: { host: gw.example.net, user: deploy, port: 22 }
  - type: ssh
    name: staging
    id: ssh:custom:staging
    options: { host: staging.example.net, user: deploy }
  - type: serial
    name: Router console
    id: serial:custom:router
    options: { port: /dev/ttyS0, baudrate: 9600 }
YAML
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
key() { xdotool key --clearmodifiers "$@"; sleep .45; }
# Click a visible word found by OCR (first match). Falls back to failing loudly.
click_text() {
    local img="$tmp/ocr.png" word="$1" nth="${2:-1}" pos
    import -window "$window" -strip "$img"
    pos="$(tesseract "$img" stdout --psm 11 tsv 2>/dev/null | awk -F'\t' -v w="$word" -v n="$nth" \
        'NR>1 && $12==w { if (++k==n) { printf "%d %d", $7+$9/2, $8+$10/2; exit } }')"
    [[ -n "$pos" ]] || { echo "click_text: '$word' not found" >&2; return 1; }
    xdotool mousemove --window "$window" $pos click 1; sleep .5
}
for t in "${themes[@]}"; do
    export PURRMINAL_UI_THEME="$t"
    cp "$cfg" "$tmp/run.toml"; export PURRMINAL_CONFIG="$tmp/run.toml"
    launch "settings-$t"
    key ctrl+comma; sleep .4
    shot "settings-$t-appearance"
    for s in Terminal Color Profiles Hotkeys Language Problems About; do
        click_text "$s" && shot "settings-$t-$(tr 'A-Z' 'a-z' <<<"$s")"
    done
    key ctrl+f
    xdotool type --clearmodifiers --delay 40 -- 'motion'; sleep .5
    shot "settings-$t-search"
    key Return; sleep .5
    shot "settings-$t-search-jump"
    stop
    # First-run setup, forced on with the Tabby import available.
    PURRMINAL_ONBOARDING=1 launch "onboarding-$t"
    shot "onboarding-$t-1-theme"
    key 3; shot "onboarding-$t-1-theme-picked"
    key Return; shot "onboarding-$t-2-type"
    key Return; shot "onboarding-$t-3-import"
    key i
    shot "onboarding-$t-3-imported"
    key Return; shot "onboarding-$t-4-ready"
    stop
done
