#!/usr/bin/env bash
# Native X11 acceptance with disposable settings and local probe programs only.
# Usage: BIN=/path/to/purrminal tools/check-local-profile-editor.sh [OUT_DIR]
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-local-editor-check.XXXXXX")}"; mkdir -p "$out"
out="$(realpath "$out")"; bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"; test -x "$bin"
for tool in xdotool xdpyinfo xauth import convert identify tesseract python3; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_LOCAL_EDITOR_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_LOCAL_EDITOR_TEST_ISOLATED_DISPLAY=1         xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use a dedicated X11 display}"
: "${XAUTHORITY:?Provide authentication for this display}"
xdpyinfo > "$out/display-info.txt"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-local-editor.XXXXXX")"; pid=""; im=""
stop() {
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; fi
}
cleanup() {
    stop
    if [[ -n "$im" ]]; then kill "$im" 2>/dev/null || :; wait "$im" 2>/dev/null || :; fi
    rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}; chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" PURRMINAL_CONFIG="$tmp/config.toml"
export PURRMINAL_SIZE="${PURRMINAL_LOCAL_EDITOR_SIZE:-1100x690}" PURRMINAL_EDITOR_PROBE="$tmp"
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
pinyin="${PURRMINAL_LOCAL_EDITOR_TEST_PINYIN:-0}"
if [[ "$pinyin" == 1 ]]; then
    command -v xprop >/dev/null; command -v fcitx5 >/dev/null
    [[ "$(xprop -root XIM_SERVERS)" != *'@server='* ]]
    export FCITX_CONFIG_HOME="$tmp/config/fcitx5" FCITX_DATA_HOME="$tmp/data/fcitx5"
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$tmp/absent-bus" XMODIFIERS=@im=fcitx LC_ALL=C.UTF-8
    mkdir -p "$FCITX_CONFIG_HOME"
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
    fcitx5 --disable all --enable xcb,xim,classicui,keyboard,pinyin,punctuation \
        -u classicui > "$out/fcitx.log" 2>&1 & im=$!
    for _ in {1..75}; do
        kill -0 "$im"
        if xprop -root XIM_SERVERS | grep -q @server=fcitx; then break; fi
        sleep .15
    done
    xprop -root XIM_SERVERS | grep -q @server=fcitx
fi
py="$(command -v python3)"
cat > "$tmp/probe.py" <<'PY'
import os, pathlib, sys, tty
p=pathlib.Path(os.environ["PURRMINAL_EDITOR_PROBE"])
role=sys.argv[1]
if role=="base":
    assert sys.argv[2:] == ["keep argument"] and os.environ["TEST_PRESERVE"] == "unchanged"
with (p/"launches").open("a") as f: f.write(role+"\n")
tty.setraw(0)
with (p/(role+".raw")).open("ab",buffering=0) as data:
    os.write(1,(role.upper()+" TERMINAL READY\r\n").encode())
    while chunk:=os.read(0,128): data.write(chunk); os.write(1,chunk)
PY
program="$tmp/local probe"
printf '#!/bin/sh\nexec "%s" "%s" added\n' "$py" "$tmp/probe.py" > "$program"
chmod 700 "$program"
python3 - "$PURRMINAL_CONFIG" "$py" "$tmp/probe.py" <<'PY'
import json, pathlib, sys
path, py, probe = sys.argv[1:]
q=json.dumps
pathlib.Path(path).write_text(f"""version = 1
default_profile = "local:base"
[hotkeys]
"profile.local:custom" = ["Ctrl-K"]
[[groups]]
id = "base"
name = "Local Group"
[[profiles]]
id = "local:base"
name = "Base Terminal"
group = "base"
type = "local"
[profiles.options]
command = {q(py)}
args = [{q(probe)}, "base", "keep argument"]
[profiles.options.env]
TEST_PRESERVE = "unchanged"

[[profiles]]
id = "local:duplicate"
name = "Blocked Duplicate"
type = "local"
[profiles.options]
command = "/bin/sh"

[[profiles]]
id = "local:duplicate"
name = "Remote Duplicate"
type = "ssh"
[profiles.options]
host = "invalid.example"
user = "fixture"
""")
PY
cp "$PURRMINAL_CONFIG" "$tmp/original"
wait_for() {
    for _ in {1..70}; do "$@" && return 0; kill -0 "$pid" || return 1; sleep .17; done
    echo "Timed out: $*" >&2; return 1
}
window_id() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1; }
start() {
    "$bin" > "$out/$1.app.log" 2>&1 & pid=$!
    window="$(wait_for window_id)"
    xdotool windowfocus --sync "$window"; sleep .7
}
key() { xdotool key --clearmodifiers "$1"; sleep .38; }
type_text() { xdotool type --clearmodifiers "$1"; sleep .4; }
shot() { import -window "$window" -strip "$out/$1.png"; }
contains() { tesseract "$out/$1.png" stdout --psm 11 2>/dev/null | tr -d '[:space:]' | grep -Fi -- "${2// /}" >/dev/null; }
need() { contains "$1" "$2" || { echo "Missing '$2' in $1" >&2; exit 1; }; }
missing() { if contains "$1" "$2"; then echo "Unexpected '$2' in $1" >&2; exit 1; fi; }
click_word() {
    local label="$1" name="$2" x y
    shot "$name"
    if [[ "$label" == Save ]]; then
        local height
        height="$(identify -format '%h' "$out/$name.png")"
        y="$(convert "$out/$name.png" -crop "1x${height}+12+0" +repage txt:- |
            awk -F '[,:]' -v min="$((height/2))" '
                toupper($0) ~ /#4FA3FF/ && $2>min {if(!start) start=$2; end=$2}
                END {if(start) print int((start+end)/2)}')"
        [[ -n "$y" ]] || { echo "Save changes button not found in $name" >&2; exit 1; }
        xdotool mousemove --window "$window" 94 "$y" click 1; sleep .55
        return
    fi
    if [[ "$label" == Apply ]]; then
        read -r x y < <(tesseract "$out/$name.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' 'tolower($12)=="cancel" && $7>305 {print $7-65,$8+int($9/2); exit}') || {
            echo "Could not locate the Apply profile button in $name" >&2; exit 1;
        }
        xdotool mousemove --window "$window" "$x" "$y" click 1; sleep .55
        return
    fi
    read -r x y < <(tesseract "$out/$name.png" stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' -v word="$label" 'tolower($12)==tolower(word) && $8>45 &&
          (word=="connections" ? $7<208 : $7>210) {print $7+int($9/2),$8+int($10/2); exit}') || {
        # Dark small buttons can be skipped by whole-window OCR.
        local width height offset yoff crop
        read -r width height < <(identify -format '%w %h\n' "$out/$name.png")
        case "$label" in
            Rename) offset=$((width-195)); yoff=0; crop="195x${height}+${offset}+0";;
            *) echo "Could not find '$label' in $name" >&2; exit 1;;
        esac
        convert "$out/$name.png" -crop "$crop" +repage -resize 300% -colorspace Gray -negate             -contrast-stretch 1x1 "$tmp/button-ocr.png"
        read -r x y < <(tesseract "$tmp/button-ocr.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' -v word="$label" -v ox="$offset" -v oy="$yoff" '
                tolower($12)==tolower(word) {print ox+int(($7+$9/2)/3),oy+int(($8+$10/2)/3); exit}') || {
            echo "Could not find '$label' in $name" >&2; exit 1;
        }
    }
    xdotool mousemove --window "$window" "$x" "$y" click 1; sleep .55
}
assert_launches() { test "$(cat "$tmp/launches")" = "$(printf '%s\n' "$@")"; }
profiles() {
    if [[ "$pinyin" == 1 ]]; then
        local w
        w="$(xdotool getwindowgeometry --shell "$window" | awk -F= '$1=="WIDTH"{print $2}')"
        xdotool mousemove --window "$window" "$((w-18))" 18 click 1; sleep .55
    else
        key ctrl+comma
    fi
    click_word connections settings-nav
}
clean_draft() { cmp "$PURRMINAL_CONFIG" "$tmp/original"; assert_launches base; test ! -s "$tmp/base.raw"; }

start first; wait_for test -f "$tmp/base.raw"
profiles
shot profiles
need profiles 'Add local profile'
need profiles 'Duplicate ID'
if [[ "$pinyin" == 1 ]]; then
    click_word Add pinyin-open
    key ctrl+space
    xdotool key --delay 45 z h o n g g u o
    sleep .55
    clean_draft
    key space
    shot pinyin-draft
    need pinyin-draft 'New local profile'
    clean_draft
    click_word Apply pinyin-apply
    shot pinyin-applied
    need pinyin-applied 'Save changes'
    clean_draft
    click_word Save pinyin-save
    assert_launches base
    test ! -s "$tmp/base.raw"
    python3 - "$PURRMINAL_CONFIG" <<'PYCODE'
import tomllib,sys
with open(sys.argv[1],"rb") as f: cfg=tomllib.load(f)
p=cfg["profiles"][-1]
assert p["name"]=="中国" and p["id"]=="local:custom-2",p
assert p["options"].get("command","")==""
PYCODE
    echo 'PASS native Fcitx5 local profile name entry saves exact Chinese, leaves stock shell and never sends text to the PTY'
    exit 0
fi
# Existing arguments are deliberately not exposed in the profile list.
missing profiles 'keep argument'
click_word Add add
shot editor
need editor 'New local profile'
need editor 'Nothing runs until you open the profile'
click_word Apply empty-attempt
shot invalid-name
need invalid-name 'Enter a name with 1 to 80 characters'
clean_draft

type_text DiscardMe
key ctrl+shift+t  # Hidden terminal shortcuts do not run from a draft.
key Escape
shot cancelled
need cancelled 'Add local profile'
missing cancelled DiscardMe
clean_draft

click_word Rename rename
shot rename-editor
need rename-editor 'Rename local profile'
key ctrl+a
type_text 'Renamed Base'
key ctrl+Return
shot renamed
need renamed 'Renamed Base'
clean_draft

click_word Add add-again
type_text 'Local Workbench'
shot new-local-profile
need new-local-profile 'Local Workbench'
key Tab
type_text "$program"
click_word Apply apply
shot applied
need applied 'Local Workbench'
need applied 'Save changes'
clean_draft
click_word Save save
shot saved
need saved 'Saved'
missing saved 'Save changes'
assert_launches base
test ! -s "$tmp/base.raw"
python3 - "$tmp/original" "$PURRMINAL_CONFIG" "$program" <<'PY'
import tomllib, sys
def read(path):
    with open(path,"rb") as f: return tomllib.load(f)
a,b=map(read,sys.argv[1:3])
def assert_subset(old,new):
    if isinstance(old,dict):
        for k,v in old.items(): assert_subset(v,new[k])
    else:
        assert old==new, (old,new)
assert b["default_profile"]==a["default_profile"] and b["groups"]==a["groups"]
assert b["hotkeys"]==a["hotkeys"]
a["profiles"][0]["name"]="Renamed Base"
for i,p in enumerate(a["profiles"]): assert_subset(p,b["profiles"][i])
assert len(b["profiles"])==4
added=b["profiles"][-1]
assert added["id"]=="local:custom-2" and added["name"]=="Local Workbench" and added["type"]=="local", added
assert added["options"]["command"]==sys.argv[3] and added["options"].get("args",[])==[], added
PY
stop
start persisted
wait_for test -f "$tmp/base.raw"
sleep .7
assert_launches base base
key ctrl+shift+e
type_text 'Local Workbench'
shot saved-chooser
need saved-chooser 'Local Workbench'
key Return
wait_for test -f "$tmp/added.raw"
assert_launches base base added
type_text resume_here
grep -Fxq resume_here "$tmp/added.raw"
test ! -s "$tmp/base.raw"
# Applying another draft cannot overwrite settings replaced by another writer.
profiles
click_word Rename stale-editor
key ctrl+a
type_text 'Unsaved Conflict'
click_word Apply stale-apply
printf '\n# external change during local profile editing\n' >> "$PURRMINAL_CONFIG"
cp "$PURRMINAL_CONFIG" "$tmp/external"
click_word Save stale-save
shot stale-conflict
need stale-conflict 'Save failed'
cmp "$PURRMINAL_CONFIG" "$tmp/external"
assert_launches base base added
grep -Fxq resume_here "$tmp/added.raw"
echo 'PASS draft validation and Escape, stable local rename, save-only persistence, reserved ID, exact executable, no auto-launch, restart and chooser'
