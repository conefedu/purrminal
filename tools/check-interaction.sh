#!/usr/bin/env bash
# Scripted UI check for the palette, tabs and keybinding editor.
# Drives a real window on a private Xvfb display with xdotool and asserts the
# app's state through PURRMINAL_UI_PROBE (a TOML snapshot the app rewrites
# whenever its interactive state changes). Exit status 0 = all checks passed.
# Usage: BIN=/path/to/purrminal tools/check-interaction.sh [ARTIFACT_DIR]
set -euo pipefail
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
art="${1:-${TMPDIR:-/tmp}/purrminal-check}"
mkdir -p "$art"; art="$(realpath "$art")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
if [[ "${PURRMINAL_CHECK_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_CHECK_DISPLAY=1 \
        xvfb-run -a -e "$art/display.log" -s '-screen 0 1380x820x24 -nolisten tcp' "$script" "$art"
fi
: "${DISPLAY:?}"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/purr-check.XXXXXX")"
app_pid=""
cleanup() { [[ -n "$app_pid" ]] && kill "$app_pid" 2>/dev/null; wait "$app_pid" 2>/dev/null || true; rm -rf -- "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime,state}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_STATE_HOME="$tmp/state"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
WIDTH=1200
export PURRMINAL_CONFIG="$tmp/config.toml" PURRMINAL_SIZE=${WIDTH}x720 PS1='$ '
export PURRMINAL_UI_PROBE="$tmp/probe.toml" PURRMINAL_NO_RESTORE=1
export VK_ICD_FILENAMES="${VK_ICD_FILENAMES:-/usr/share/vulkan/icd.d/lvp_icd.json}"
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$PURRMINAL_CONFIG" <<'TOML'
version = 1
default_profile = "local:demo"
[appearance]
font = "DejaVu Sans Mono"
font_size = 14.0
[[profiles]]
id = "local:demo"
name = "Local shell"
type = "local"
[profiles.options]
command = "/bin/bash"
args = ["--noprofile", "--norc"]
TOML

"$bin" >"$art/app.log" 2>&1 & app_pid=$!
window=""
for _ in $(seq 1 80); do
    window=$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -1 || true)
    [[ -n "$window" ]] && break; sleep 0.25
done
[[ -n "$window" ]] || { echo "FAIL: no window"; exit 1; }
xdotool windowfocus --sync "$window"; sleep 0.8
key() { xdotool key --clearmodifiers "$@"; }
type_() { xdotool type --clearmodifiers --delay 20 -- "$1"; }

pass=0; fail=0
# expect NAME PYTHON_EXPR — polls the probe (as `p`) for up to 3 s.
expect() {
    local name="$1" expr="$2"
    if python3 - "$PURRMINAL_UI_PROBE" "$expr" <<'PY'
import sys, time, tomllib
path, expr = sys.argv[1], sys.argv[2]
deadline = time.time() + 3.0
last = None
while time.time() < deadline:
    try:
        with open(path, "rb") as f:
            p = tomllib.load(f)
        last = p
        if eval(expr, {}, {"p": p}):
            sys.exit(0)
    except (FileNotFoundError, tomllib.TOMLDecodeError, KeyError, IndexError, TypeError):
        pass
    time.sleep(0.05)
print(f"    last probe: {last}", file=sys.stderr)
sys.exit(1)
PY
    then pass=$((pass + 1)); echo "ok   - $name"
    else fail=$((fail + 1)); echo "FAIL - $name"; import -window "$window" "$art/fail-$fail.png" 2>/dev/null || true
    fi
}

expect "starts with one tab" 'len(p["tabs"]) == 1 and p["active_tab"] == 0 and "palette" not in p'

# Palette: open, fuzzy filter, scope, close.
key F1
expect "F1 opens the palette" '"palette" in p and p["palette"]["query"] == "" and p["palette"]["total"] > 10'
type_ 'splt rgt'
expect "fuzzy query ranks split-right first" 'p["palette"]["query"] == "splt rgt" and p["palette"]["selected"] == "Split right"'
key ctrl+a; key BackSpace; type_ '#'
expect "# scopes the palette to themes" 'p["palette"].get("scope") == "Themes" and p["palette"]["total"] > 3'
key Escape; key Escape
expect "Escape closes the palette" '"palette" not in p'

# Palette runs commands.
key F1; type_ 'new tab'
expect "palette finds New tab" 'p["palette"]["selected"] == "New tab"'
key Return
expect "running New tab opens a second tab" 'len(p["tabs"]) == 2 and p["active_tab"] == 1 and "palette" not in p'

# Tabs: split, rename, pin, switch, close.
key ctrl+shift+s
expect "split adds a pane to the active tab" 'p["tabs"][1]["panes"] == 2'
key ctrl+shift+r
expect "Ctrl+Shift+R starts inline rename" 'p["renaming"]'
type_ 'ops'; key Return
expect "rename sets the title" 'not p["renaming"] and p["tabs"][1]["title"] == "ops"'
key F1; type_ 'pin'
expect "palette finds Pin / unpin tab" 'p["palette"]["selected"] == "Pin / unpin tab"'
key Return
expect "pinning moves the tab to the front" 'p["tabs"][0]["pinned"] and p["tabs"][0]["title"] == "ops" and p["active_tab"] == 0'
key alt+2
expect "Alt+2 activates the second tab" 'p["active_tab"] == 1'
key ctrl+shift+t
expect "Ctrl+Shift+T opens a third tab" 'len(p["tabs"]) == 3 and p["active_tab"] == 2'
key ctrl+shift+w
expect "Ctrl+Shift+W closes it" 'len(p["tabs"]) == 2'
key F1; type_ 'reopen'; key Return
expect "reopen closed tab brings it back" 'len(p["tabs"]) == 3'

# Keybinding editor: record, conflict detection, cancel.
key ctrl+comma
expect "Ctrl+, opens Settings" 'p.get("settings") == "Appearance"'
click() { xdotool mousemove --window "$window" "$1" "$2" click 1; }
click 50 282
expect "Hotkeys section" 'p.get("settings") == "Hotkeys"'
click $((WIDTH - 67)) 192   # Record on the first row (Clear terminal)
expect "Record starts capturing" 'p["recording_hotkey"]'
key ctrl+shift+w
expect "a taken chord is held back as a conflict" 'not p["recording_hotkey"] and p["hotkey_clashes"] == ["close-tab"] and len(p["tabs"]) == 3'
click $((WIDTH - 67)) 192   # Cancel
expect "Cancel drops the capture" 'p["hotkey_clashes"] == [] and p["hotkey_overrides"] == []'
click $((WIDTH - 67)) 192
key ctrl+alt+shift+k
expect "a free chord is bound at once" 'p["hotkey_overrides"] == ["clear=Ctrl-Alt-Shift-K"] and not p["recording_hotkey"]'
click $((WIDTH - 67)) 248   # Record on the second row (Close focused pane, unbound)
expect "second row records" 'p["recording_hotkey"]'
key Escape
expect "Escape cancels recording, Settings stays open" 'not p["recording_hotkey"] and p.get("settings") == "Hotkeys" and len(p["hotkey_overrides"]) == 1'
click $((WIDTH - 52)) 192   # Clear on the first row (now Record · Reset · Clear)
expect "Clear unbinds the action" 'p["hotkey_overrides"] == ["clear="]'
key Escape
expect "Escape closes Settings" '"settings" not in p'

# Windows: move the active tab into a new window (the focused window probes).
key F1; type_ 'move tab to new window'
expect "palette finds Move tab to new window" 'p["palette"]["selected"] == "Move tab to new window"'
key Return
expect "the tab opens alone in a new focused window" 'len(p["tabs"]) == 1 and "palette" not in p'
import -window root "$art/windows.png" 2>/dev/null || true

echo "# $pass passed, $fail failed"
[[ "$fail" -eq 0 ]]
