#!/usr/bin/env bash
# Native X11 launch failure and recovery without a remote host.
# Usage: BIN=/path/to/purrminal tools/check-launch-feedback.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-launch-fixture.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xauth xdotool import convert tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_LAUNCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_LAUNCH_TEST_ISOLATED_DISPLAY=1 xvfb-run -a -e "$out/display.log" \
        -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Use an authenticated display}"
xdpyinfo > "$out/display-info.txt"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-launch-test.XXXXXX")"
pid=""
stop() { [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; }; }
trap 'stop; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE=880x565 PROBE_HOME="$tmp" RUST_LOG=error
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$tmp/probe.py" <<'PY'
import os, pathlib, sys, tty
folder = pathlib.Path(os.environ["PROBE_HOME"])
role = sys.argv[1]
with (folder / "launches").open("a") as f:
    f.write(role+"\n")
tty.setraw(0)
os.write(1, f"{role.upper()} PANE READY\r\n".encode())
with (folder / (role + ".raw")).open("ab", buffering=0) as f:
    while chunk := os.read(0, 128):
        f.write(chunk)
        os.write(1, chunk)
PY
configure() {
 python3 - "$tmp" "$(command -v python3)" "$1" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
root, cmd, initial = sys.argv[1:]
print('version = 1\ndefault_profile = '+json.dumps('local:'+initial))
print('[[groups]]\nid = "lab"\nname = "Test Lab"')
for role, name in [('base', 'Base shell'), ('broken', 'Broken shell'), ('recovery', 'Recovery shell')]:
    print(f'[[profiles]]\nid = "local:{role}"\nname = {json.dumps(name)}\ntype = "local"')
    if role != 'base':
        print('group = "lab"')
    print('[profiles.options]')
    command = root+'/not-a-real-executable' if role == 'broken' else cmd
    args = ['PRIVATE_FIXTURE_ARG'] if role == 'broken' else [root+'/probe.py', role]
    print('command = '+json.dumps(command))
    print('args = '+json.dumps(args))
PY
 cp "$PURRMINAL_CONFIG" "$tmp/config.before"
 rm -f "$tmp/"*.raw; : > "$tmp/launches"
}
start() {
 configure "$1"
 app_log="$out/$1.app.log"
 "$bin" > "$app_log" 2>&1 & pid=$!
 local i; window=""
 for i in {1..80}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$pid" || { cat "$app_log"; exit 1; }
    sleep .25
 done
 test -n "$window"
 xdotool windowfocus --sync "$window"; sleep .5
}
key() { xdotool key --clearmodifiers "$1"; sleep .34; }
shot() { import -window "$window" -strip "$out/$1.png"; }
has() {
    local wanted="${2// /}"
    if tesseract "$out/$1.png" stdout --psm 11 2>/dev/null |
        tr -d '[:space:]' | grep -Fi -- "$wanted" >/dev/null; then
        return 0
    fi
    # Low-contrast banner text can be missed on the full dark capture.
    convert "$out/$1.png" -crop 880x38+0+35 +repage -resize 200% -colorspace gray -negate -contrast-stretch 1%x1% png:- |
        tesseract stdin stdout --psm 7 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "$wanted" >/dev/null
}
need() { has "$1" "$2" || { echo "Missing '$2' in $1" >&2; exit 1; }; }
absent() { if has "$1" "$2"; then echo "Unexpected '$2' in $1" >&2; exit 1; fi; }
attempts() { test "$(grep -c 'failed to start Broken shell:' "$app_log")" = "$1"; }
unchanged() { cmp "$tmp/config.before" "$PURRMINAL_CONFIG"; test ! -e "$PURRMINAL_CONFIG.lock"; }
wait_for() {
 for _ in {1..35}; do
   if [[ -f "$tmp/$1.raw" ]]; then sleep .2; return; fi
   sleep .15
 done
 echo "$1 shell did not start" >&2; exit 1
}

start base
wait_for base
xdotool type --clearmodifiers base_marker; sleep .3
key ctrl+shift+e; key Right; key Return
attempts 1
test "$(cat "$tmp/launches")" = base
shot new_tab_failure
need new_tab_failure 'Could not start the selected profile'
need new_tab_failure 'Open a profile'
need new_tab_failure 'Test Lab'
absent new_tab_failure 'PRIVATE_FIXTURE_ARG'
key Return
attempts 2
key Tab; key Return
attempts 3
shot split_failure
need split_failure 'Could not start the selected profile'
need split_failure 'Open a profile'
test "$(cat "$tmp/launches")" = base
test "$(cat "$tmp/base.raw")" = base_marker
echo 'PASS both placements report failure in place, keep the filtered selection, and spawn no substitute'
key Down; key Return
wait_for recovery
shot recovered_split
need recovered_split 'BASE PANE READY'
need recovered_split 'RECOVERY PANE READY'
absent recovered_split 'Could not start'
test "$(printf 'base\nrecovery')" = "$(cat "$tmp/launches")"
xdotool type --clearmodifiers right_marker; sleep .3
test "$(cat "$tmp/recovery.raw")" = right_marker
test "$(cat "$tmp/base.raw")" = base_marker
unchanged
stop

start broken
attempts 1
test ! -s "$tmp/launches"
shot empty_startup
need empty_startup 'Could not start the profile'
need empty_startup 'Open profile'
absent empty_startup 'PRIVATE_FIXTURE_ARG'
# Empty workspace has a working keyboard focus even with no terminal.
key ctrl+shift+e; shot startup_picker
need startup_picker 'Open a profile'
key Escape; key ctrl+shift+t
attempts 2
shot default_failure
need default_failure 'Could not start the profile'
# The 880x565 fixture places Dismiss at the right end of the banner.
need default_failure 'Dismiss'
xdotool mousemove --window "$window" 835 55 click 1; sleep .35
shot dismissed
absent dismissed 'Could not start'
key ctrl+shift+e; key Down; key Return
wait_for recovery
shot recovered_startup
need recovered_startup 'RECOVERY PANE READY'
absent recovered_startup 'Could not start'
test "$(cat "$tmp/launches")" = recovery
xdotool type --clearmodifiers recovered_marker; sleep .3
test "$(cat "$tmp/recovery.raw")" = recovered_marker
key ctrl+shift+s
attempts 3
shot default_split_failure
need default_split_failure 'Could not start the profile'
need default_split_failure 'RECOVERY PANE READY'
test "$(cat "$tmp/launches")" = recovery
xdotool type --clearmodifiers _after_split; sleep .3
test "$(cat "$tmp/recovery.raw")" = recovered_marker_after_split
unchanged
echo 'PASS broken default stays recoverable after startup, Escape, and failed default tab and split launches'
