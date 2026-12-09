#!/usr/bin/env bash
# Scripted UI check for the palette, tabs and keybinding editor.
# Drives a real window on a private Xvfb display with xdotool and asserts the
# app's state through PURRMINAL_UI_PROBE (a TOML snapshot the app rewrites
# whenever its interactive state changes). Exit status 0 = all checks passed.
# Usage: BIN=/path/to/purrminal tools/check-interaction.sh [ARTIFACT_DIR [all|fresh-windows]]
set -euo pipefail
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
scope="${2:-all}"
if (( $# > 2 )) || [[ "$scope" != all && "$scope" != fresh-windows ]]; then
    echo "usage: $0 [ARTIFACT_DIR [all|fresh-windows]]" >&2; exit 2
fi
art="${1:-${TMPDIR:-/tmp}/purrminal-check}"
mkdir -p "$art"; art="$(realpath "$art")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
if [[ "${PURRMINAL_CHECK_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_CHECK_DISPLAY=1 \
        xvfb-run -a -e "$art/display.log" -s '-screen 0 1380x820x24 -nolisten tcp' "$script" "$art" "$scope"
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
export PURRMINAL_SESSION="$tmp/state/purrminal/session.toml" PURRMINAL_RECENT="$tmp/recent.tsv"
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

key() { xdotool key --clearmodifiers "$@"; }
type_() { xdotool type --clearmodifiers --delay 20 -- "$1"; }

pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "ok   - $1"; }
bad() { fail=$((fail + 1)); echo "FAIL - $1"; import -window root "$art/fail-$fail.png" 2>/dev/null || true; }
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
print(f"    last probe: {str(last)[:700]}", file=sys.stderr)
sys.exit(1)
PY
    then pass=$((pass + 1)); echo "ok   - $name"
    else fail=$((fail + 1)); echo "FAIL - $name"; import -window "$window" "$art/fail-$fail.png" 2>/dev/null || true
    fi
}

launch() {
    "$bin" "$@" >>"$art/app.log" 2>&1 & app_pid=$!
    window=""
    for _ in $(seq 1 80); do
        window=$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -1 || true)
        [[ -n "$window" ]] && break; sleep 0.25
    done
    [[ -n "$window" ]] || { echo "FAIL: no window on relaunch"; exit 1; }
    xdotool windowfocus --sync "$window"; sleep 0.8
}

pane_command() {
    key F1; type_ "$1"
    expect "palette selects $1" "p['palette']['selected'] == '$1'"
    key Return
    expect "palette dismisses after $1" '"palette" not in p'
}

write_checkpoint() {
mkdir -p "$tmp/state/purrminal"
cat > "$PURRMINAL_SESSION" <<'TOML'
version = 1
[[windows]]
[[windows.tabs]]
name = "Saved first"
layout = { kind = "leaf", profile = "local:demo" }
[[windows.tabs]]
name = "Saved second"
layout = { kind = "leaf", profile = "local:demo" }
TOML
cp "$PURRMINAL_SESSION" "$tmp/session.before"
}

# The full suite remains the default, and still runs the window case below.
run_broad_checks() {
launch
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

# Four-direction split and numbered focus via the actual key/palette dispatch.
# Distinct OSC titles come from the three running shells, not the layout model.
stamp_pane() { type_ "printf '\033]2;$1\007'"; key Return; }
stamp_pane UX-source
expect "source PTY receives typing" 'p["tabs"][1]["title"] == "UX-source"'
pane_command 'Split left'
expect "left split creates a second pane" 'p["tabs"][1]["panes"] == 2'
stamp_pane UX-left
expect "left split focuses the new PTY" 'p["tabs"][1]["title"] == "UX-left"'
pane_command 'Split above'
expect "top split creates a third pane" 'p["tabs"][1]["panes"] == 3'
stamp_pane UX-top
expect "top split focuses the new PTY" 'p["tabs"][1]["title"] == "UX-top"'
pane_command 'Focus pane 3'
expect "pane 3 resolves to original right PTY" 'p["tabs"][1]["title"] == "UX-source"'
pane_command 'Focus pane 2'
expect "pane 2 resolves to lower-left PTY" 'p["tabs"][1]["title"] == "UX-left"'
pane_command 'Focus pane 1'
expect "pane 1 resolves to upper-left PTY" 'p["tabs"][1]["title"] == "UX-top"'
pane_command 'Close pane'
expect "closing the new top PTY retains the left one" 'p["tabs"][1]["panes"] == 2 and p["tabs"][1]["title"] == "UX-left"'
pane_command 'Close pane'
expect "the original PTY is still alive" 'p["tabs"][1]["panes"] == 1 and p["tabs"][1]["title"] == "UX-source"'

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
REC=$((WIDTH - 142)); SEQ=$((WIDTH - 64)); END=$((WIDTH - 62)); ROW=262   # first row while one action is searched
click 50 282
expect "Hotkeys lists every action" 'p.get("settings") == "Hotkeys" and p["hotkey_listed"] >= 112 and p["hotkey_filter"] == "all"'

# Search box: by name, by binding, Escape clears then leaves.
click 500 150
type_ 'clear terminal'
expect "search narrows to one action" 'p["hotkey_search"] == "clear terminal" and p["hotkey_listed"] == 1'
key ctrl+a; type_ 'ctrl+shift+t'
expect "search also finds a binding" 'p["hotkey_search"] == "ctrl+shift+t" and 1 <= p["hotkey_listed"] <= 3'
key Escape
expect "first Escape clears the search" 'p["hotkey_search"] == "" and p["hotkey_listed"] >= 112 and p.get("settings") == "Hotkeys"'
key Escape
expect "second Escape leaves the box, Settings stays" 'p.get("settings") == "Hotkeys"'

# Category chips.
click 326 185
expect "Tabs chip filters the list" 'p["hotkey_filter"] == "tabs" and 20 < p["hotkey_listed"] < 60'
click 623 185
expect "Windows chip filters the list" 'p["hotkey_filter"] == "windows" and 3 < p["hotkey_listed"] < 20'
click 265 185
expect "All chip shows everything again" 'p["hotkey_filter"] == "all" and p["hotkey_listed"] >= 112'

# Single-chord recording and conflict detection.
click 500 150; type_ 'clear terminal'
expect "one row after searching" 'p["hotkey_listed"] == 1'
click $REC $ROW
expect "Record starts capturing" 'p["recording_hotkey"]'
key ctrl+shift+w
expect "a taken chord is held back as a conflict" 'not p["recording_hotkey"] and p["hotkey_clashes"] == ["close-tab"] and len(p["tabs"]) == 3'
click $((WIDTH - 67)) $ROW   # Cancel
expect "Cancel drops the capture" 'p["hotkey_clashes"] == [] and p["hotkey_overrides"] == []'
click $REC $ROW
key ctrl+alt+shift+k
expect "a free chord is bound at once" 'p["hotkey_overrides"] == ["clear=Ctrl-Alt-Shift-K"] and not p["recording_hotkey"]'

# Multi-press sequence recording on an unbound action.
click 500 150; key ctrl+a; type_ 'close focused'
expect "search finds the unbound action" 'p["hotkey_listed"] == 1'
click $SEQ $ROW
expect "Sequence starts recording" 'p["recording_hotkey"] and p["hotkey_strokes"] == 0'
key ctrl+k
expect "first press is captured, still recording" 'p["recording_hotkey"] and p["hotkey_strokes"] == 1'
key ctrl+j
expect "second press is captured" 'p["hotkey_strokes"] == 2'
expect "a pause finishes the sequence" 'not p["recording_hotkey"] and "close-pane=Ctrl-K Ctrl-J" in p["hotkey_overrides"]'
click $END $ROW   # Clear
expect "Clear unbinds the action" '"close-pane=" in p["hotkey_overrides"]'
click $END $ROW   # Reset
expect "Reset removes the override" 'p["hotkey_overrides"] == ["clear=Ctrl-Alt-Shift-K"]'
click $SEQ $ROW
key Escape
expect "Escape cancels recording, Settings stays open" 'not p["recording_hotkey"] and p.get("settings") == "Hotkeys" and p["hotkey_overrides"] == ["clear=Ctrl-Alt-Shift-K"]'

# Windows & session rows.
click 84 325
expect "Windows & session section" 'p.get("settings") == "Windows & session" and p["quake_hotkey"] == "" and p["restore_session"]'
click $((WIDTH - 80)) 125
expect "dropdown Record starts capturing" 'p["recording_hotkey"]'
key a
expect "a bare letter is refused (it would be stolen from every app)" 'p["recording_hotkey"] and p["hotkey_refused"] and p["quake_hotkey"] == ""'
key ctrl+alt+d
expect "a modified chord is accepted as the dropdown hotkey" 'not p["recording_hotkey"] and p["quake_hotkey"] == "Ctrl-Alt-D"'
# The new chord is a live global grab: Escape out of Settings, press it anywhere.
key Escape
expect "Settings closed" '"settings" not in p'
key ctrl+alt+d
expect "the recorded hotkey opens the dropdown window" 'p["flavor"] == "quake"'
sleep 0.8   # let the slide finish and the window take focus
visible() { xdotool search --onlyvisible --name 'Purrminal' 2>/dev/null | wc -l; }
shown=$(visible)
key ctrl+alt+d
sleep 0.8
hidden=$(visible)
if [ "$hidden" -lt "$shown" ]; then ok "pressing it again hides the dropdown"; else bad "pressing it again hides the dropdown (visible $shown -> $hidden)"; fi
xdotool windowfocus --sync "$window"; sleep 0.5
key ctrl+comma
click 84 325
expect "back in Windows & session" 'p.get("settings") == "Windows & session" and p["quake_hotkey"] == "Ctrl-Alt-D"'
click $((WIDTH - 55)) 125   # Clear
expect "Clear removes the dropdown hotkey" 'p["quake_hotkey"] == ""'
key Escape
expect "Settings closed again" '"settings" not in p'
before=$(visible)
key ctrl+alt+d
sleep 0.8
after=$(visible)
if [ "$after" -eq "$before" ]; then ok "a cleared hotkey is released (nothing opens)"; else bad "a cleared hotkey still fires ($before -> $after)"; fi
xdotool windowfocus --sync "$window"; sleep 0.5
key ctrl+comma
click 84 325
expect "Windows & session again" 'p.get("settings") == "Windows & session"'
click $((WIDTH - 52)) 225
expect "Restore session toggles off" 'not p["restore_session"]'
click 60 112
expect "Appearance section" 'p.get("settings") == "Appearance" and p["smooth_scroll"]'
click $((WIDTH - 52)) 586
expect "Smooth scrolling toggles off" 'not p["smooth_scroll"]'
key Escape
expect "Escape closes Settings" '"settings" not in p'

# Windows: move the active tab into a new window (the focused window probes).
key F1; type_ 'move tab to new window'
expect "palette finds Move tab to new window" 'p["palette"]["selected"] == "Move tab to new window"'
key Return
expect "the tab opens alone in a new focused window" 'len(p["tabs"]) == 1 and "palette" not in p'
import -window root "$art/windows.png" 2>/dev/null || true

# Second launch: size and position come back with the session.
kill "$app_pid" 2>/dev/null; wait "$app_pid" 2>/dev/null || true; app_pid=""
sleep 0.5
rm -f "$tmp/probe.toml" "$tmp/state/purrminal/session.toml"
unset PURRMINAL_NO_RESTORE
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
launch
xdotool windowsize "$window" 900 500; xdotool windowmove "$window" 120 80
sleep 1.5   # debounce, then the save
kill "$app_pid" 2>/dev/null; wait "$app_pid" 2>/dev/null || true; app_pid=""
rm -f "$tmp/probe.toml"; sleep 0.5
launch
expect "relaunch restores the window size" 'abs(p["window_bounds"][2] - 900) <= 2 and abs(p["window_bounds"][3] - 500) <= 2'
expect "relaunch restores the window position" 'abs(p["window_bounds"][0] - 120) <= 2 and abs(p["window_bounds"][1] - 80) <= 2'
import -window root "$art/restored-geometry.png" 2>/dev/null || true

# The imported Tabby opt-out must also prevent replacing or intentionally
# deleting the prior checkpoint. Never use state overrides from the caller.
kill "$app_pid" 2>/dev/null; wait "$app_pid" 2>/dev/null || true; app_pid=""
rm -f "$tmp/probe.toml"
write_checkpoint
printf '\n[terminal]\nrecover_tabs = false\n' >> "$PURRMINAL_CONFIG"
launch
expect "an opted-out launch opens a fresh single tab" 'not p["restore_session"] and len(p["tabs"]) == 1 and p["tabs"][0]["title"] not in ["Saved first", "Saved second"]'
key ctrl+shift+t
expect "fresh window can open another tab" 'len(p["tabs"]) == 2'
sleep 1   # let a wrongly scheduled 400 ms save reach disk
if cmp -s "$tmp/session.before" "$PURRMINAL_SESSION"; then ok "fresh tabs leave the opted-out checkpoint intact"
else bad "opted-out checkpoint replaced"; fi
key ctrl+shift+w
expect "one fresh tab remains" 'len(p["tabs"]) == 1'
key ctrl+shift+w
for _ in {1..50}; do
    kill -0 "$app_pid" 2>/dev/null || break
    sleep .1
done
if kill -0 "$app_pid" 2>/dev/null; then bad "closing the final tab did not exit"
else wait "$app_pid" || true; app_pid=""; ok "closing the final tab exits"; fi
if cmp -s "$tmp/session.before" "$PURRMINAL_SESSION"; then ok "closing the last tab preserves an opted-out checkpoint"
else bad "closing the last tab changed or removed the opted-out checkpoint"; fi

}

if [[ "$scope" == all ]]; then
    run_broad_checks
else
    # Standalone case, independent of hotkey editor/geometry/recovery checks.
    unset PURRMINAL_NO_RESTORE
    write_checkpoint
    printf '\n[terminal]\nrecover_tabs = false\n' >> "$PURRMINAL_CONFIG"
fi

# A fresh window uses the default profile, not the source tab or this
# process's explicit program. Opening another window must not end launch
# isolation or read/write the two-tab checkpoint sitting on disk.
sed -i 's/^recover_tabs = false$/recover_tabs = true/' "$PURRMINAL_CONFIG"
unset PURR_NEW_WINDOW_FIXTURE
export SHELL=/bin/bash  # The Duplicate tab check expects a POSIX system shell.
launch -e /bin/bash -c 'export PURR_NEW_WINDOW_FIXTURE=source; exec /bin/bash --noprofile --norc -i'
type_ 'test "$PURR_NEW_WINDOW_FIXTURE" = source && printf "\033]2;Window-Source\007"'; key Return
expect "explicit source shell is live" 'len(p["tabs"]) == 1 and p["tabs"][0]["title"] == "Window-Source" and p["restore_session"]'
# A live source shell changes directory after --exec; a duplicate must see
# that directory, but not the one-shot environment or the source's session.
mkdir -p "$HOME/duplicate & folder"
type_ 'cd -- "$HOME/duplicate & folder" && printf "\033]2;Duplicate-Source\007"'; key Return
expect "explicit source changed its working directory" 'p["tabs"][0]["title"] == "Duplicate-Source"'
pane_command 'Duplicate tab'
expect "duplicate opens an independent tab after the source" 'len(p["tabs"]) == 2 and p["active_tab"] == 1'
type_ 'test "$PWD" = "$HOME/duplicate & folder" && test -z "${PURR_NEW_WINDOW_FIXTURE+x}" && printf "\033]2;Duplicate-Child\007"'; key Return
expect "fresh duplicate uses the live CWD without the source environment" 'p["tabs"][1]["title"] == "Duplicate-Child" and p["tabs"][0]["title"] == "Duplicate-Source"'
key ctrl+shift+w
type_ 'test "$PURR_NEW_WINDOW_FIXTURE" = source && printf "\033]2;Duplicate-Survived\007"'; key Return
expect "closing the duplicate leaves the source running" 'len(p["tabs"]) == 1 and p["tabs"][0]["title"] == "Duplicate-Survived"'
for via in shortcut palette; do
    if [[ "$via" == shortcut ]]; then key ctrl+shift+n
    else
        key F1; type_ 'new window'
        expect "New window is distinct from Move tab" 'p["palette"]["selected"] == "New window"'
        key Return
    fi
    child=""
    for _ in {1..60}; do
        mapfile -t siblings < <(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | grep -vx -- "$window" || true)
        if [[ "${#siblings[@]}" -eq 1 ]]; then child="${siblings[0]}"; break; fi
        sleep .1
    done
    [[ -n "$child" ]] || { bad "expected one distinct native window via $via"; exit 1; }
    xdotool windowfocus --sync "$child"
    type_ "test -z \"\$PURR_NEW_WINDOW_FIXTURE\" && printf '\\033]2;Window-Child-$via\\007'"; key Return
    expect "fresh $via window has an independent default shell" "p['flavor'] == 'normal' and len(p['tabs']) == 1 and p['tabs'][0]['title'] == 'Window-Child-$via'"
    key ctrl+shift+w
    for _ in {1..50}; do xdotool getwindowname "$child" >/dev/null 2>&1 || break; sleep .1; done
    if xdotool getwindowname "$child" >/dev/null 2>&1; then bad "closing child window via $via"; exit 1; fi
    xdotool windowfocus --sync "$window"
    type_ "test \"\$PURR_NEW_WINDOW_FIXTURE\" = source && printf '\\033]2;Window-Source-$via\\007'"; key Return
    expect "source shell and only tab survive the $via child" "len(p['tabs']) == 1 and p['tabs'][0]['title'] == 'Window-Source-$via'"
done
sleep 1  # let any accidental checkpoint write reach disk
if cmp -s "$tmp/session.before" "$PURRMINAL_SESSION"; then ok "fresh windows honor explicit-launch checkpoint isolation"
else bad "fresh window changed the explicit launch's checkpoint"; fi

echo "# $pass passed, $fail failed"
[[ "$fail" -eq 0 ]]
