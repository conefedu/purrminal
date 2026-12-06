#!/usr/bin/env bash
# Exercise the actual Settings UI using only disposable local configurations.
# Usage: BIN=/path/to/purrminal tools/check-settings.sh [OUT_DIR]
set -euo pipefail

script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
if (( $# > 1 )); then echo "usage: $0 [OUT_DIR]" >&2; exit 2; fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-settings-check.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin" || { echo "Build Tabby first or set BIN: $bin" >&2; exit 2; }
for tool in xdpyinfo xdotool import convert tesseract xauth python3 xwininfo; do
    command -v "$tool" >/dev/null
done

if [[ "${PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY=1         xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Provide a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for this X11 test display}"
xdpyinfo > "$out/display-info.txt" 2> "$out/display-check.log" || {
    cat "$out/display-check.log" >&2
    exit 1
}

# No actual user shell startup files, config, remote profiles, or vault.
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-settings-fixture.XXXXXX")"
app_pid=""
stop_app() {
    if [[ -n "$app_pid" ]]; then
        kill "$app_pid" 2>/dev/null || true
        wait "$app_pid" 2>/dev/null || true
        app_pid=""
    fi
}
trap 'stop_app; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,cache,data,runtime}
chmod 700 "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime"
export SHELL=/bin/bash PURRMINAL_SIZE=1280x740 PS1='$ ' PURRMINAL_ONBOARDING=0
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
find_window() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null || true; }
capture() { import -window "$window" -strip "$1"; }
chrome_header() {
    convert "$1" -crop 115x30+44+48 +repage rgb:- | sha256sum | cut -d' ' -f1
}
capture_text() { tesseract "$1" stdout --psm 11 2>/dev/null; }
has_text() {
    local text="$(capture_text "$1" | tr '\n' ' ' | tr -s '[:space:]' ' ')"
    if grep -Fqi -- "$2" <<<"$text"; then return 0; fi
    # Sparse OCR sometimes ignores the bottom sidebar's active-button label.
    local roi='200x160+10+530' psm=6
    if [[ "$2" == 'Save changes' ]]; then roi='180x28+26+688'; psm=7; fi
    if [[ "$2" == 'Last save failed' || "$2" == 'changed on' ||
          "$2" == 'Restart Purrminal' || "$2" == 'Another Purrminal process' || "$2" == 'Try again' ]]; then
        text="$(convert "$1" -crop 200x160+10+530 +repage -colorspace Gray -resize 350% -negate -level 0%,85% -bordercolor white -border 8 png:- |
            tesseract stdin stdout --psm 6 2>/dev/null)"
        grep -Fqi -- "$2" <<<"$text" || { echo "Could not read '$2' in $1." >&2; return 1; }
        return 0
    fi
    text="$(convert "$1" -crop "$roi" +repage -colorspace Gray -threshold 47% -negate -bordercolor white -border 8 -resize 300% png:- |
        tesseract stdin stdout --psm "$psm" 2>/dev/null | tr '\n' ' ' | tr -s '[:space:]' ' ')"
    grep -Fqi -- "$2" <<<"$text" || { echo "Could not read '$2' in $1." >&2; return 1; }
}
reopen_settings() {
    xdotool key --clearmodifiers Escape
    sleep .2
    xdotool key --clearmodifiers ctrl+comma
    sleep .4
    capture "$1"
}
failure_mask() {
    convert "$1" -crop 200x160+10+530 +repage -depth 8 rgb:- |
        python3 -c 'import hashlib,sys
p=sys.stdin.buffer.read()
mask=bytes(int(r>=142 and r-g>=34 and r-b>=34 and abs(g-b)<=28)
           for r,g,b in zip(p[0::3],p[1::3],p[2::3]))
assert sum(mask)>20, "no visible error text in the status area"
print(hashlib.sha256(mask).hexdigest())'
}
same_failure_after_reopen() {
    local before after
    before="$(failure_mask "$1")"
    after="$(failure_mask "$2")"
    [[ "$before" == "$after" ]]
}
check_save_button() {
    local text
    text="$(convert "$1" -crop 180x28+26+688 +repage -resize 300% -colorspace Gray -negate png:- |
        tesseract stdin stdout --psm 7 2>/dev/null)"
    [[ "$text" == "Save changes" ]] || { echo "Expected Save changes button, saw '$text' in $1." >&2; return 1; }
}
check_font() {
    # Geometry follows the fixed 1280x740 test window: Appearance → Typography → Font size
    # (the stepper value box; the live preview column is visible at this width).
    local font="$(convert "$1" -crop 53x30+803+482 +repage -resize 400% -colorspace Gray -negate -bordercolor white -border 10 png:- |
        tesseract stdin stdout --psm 7 -c tessedit_char_whitelist=0123456789 2>/dev/null | tr -cd '0-9')"
    [[ "$font" == "$2" ]] || { echo "Expected font size $2, saw '$font' in $1." >&2; return 1; }
}
click() {
    [[ "$(xdotool getwindowfocus)" == "$window" ]] || { echo 'Tabby lost focus.' >&2; return 1; }
    xdotool mousemove --window "$window" "$1" "$2" click 1
}
launch_settings() {
    local label="$1" expected_header="${3:-}"
    export PURRMINAL_CONFIG="$2"
    [[ -z "$(find_window)" ]] || { echo "Use a fresh display with no Tabby windows." >&2; return 1; }
    "$bin" -e /bin/bash --noprofile --norc > "$out/$label.app.log" 2>&1 &
    app_pid=$!; window=""
    for _ in {1..80}; do
        window="$(find_window | head -n1)"
        [[ -n "$window" ]] && break
        kill -0 "$app_pid" 2>/dev/null || { cat "$out/$label.app.log" >&2; return 1; }
        sleep .25
    done
    [[ -n "$window" ]] || { cat "$out/$label.app.log" >&2; return 1; }
    xwininfo -id "$window" | grep -Eq 'Width: 1280'
    xwininfo -id "$window" | grep -Eq 'Height: 740'
    xdotool windowfocus --sync "$window"
    sleep 1
    xdotool key --clearmodifiers ctrl+comma
    for _ in {1..4}; do
        sleep .4
        capture "$out/$label.before.png"
        if [[ -n "$expected_header" ]]; then
            if [[ "$(chrome_header "$out/$label.before.png")" == "$expected_header" ]]; then return 0; fi
        elif has_text "$out/$label.before.png" "Font size"; then return 0; fi
    done
    echo "Appearance page did not open for $label." >&2
    return 1
}

valid="$tmp/valid.toml"
cat > "$valid" <<'TOML'
version = 1
default_profile = "local:fixture"

[appearance]
font = "DejaVu Sans Mono"
font_size = 17.0

[hotkeys]
split-right = ["Ctrl-Shift-S"]

[[profiles]]
id = "local:fixture"
name = "Saved fixture"
type = "local"

[profiles.options]
command = "/bin/bash"
args = ["--noprofile", "--norc"]
TOML
cp "$valid" "$tmp/valid-before.toml"
launch_settings valid "$valid"
check_font "$out/valid.before.png" 17
click 875 497
sleep .4
capture "$out/valid.edited.png"
check_font "$out/valid.edited.png" 18
has_text "$out/valid.edited.png" "Save changes"
cmp "$valid" "$tmp/valid-before.toml"
reopen_settings "$out/valid.reopened-unsaved.png"
check_font "$out/valid.reopened-unsaved.png" 18
check_save_button "$out/valid.reopened-unsaved.png"
has_text "$out/valid.reopened-unsaved.png" "Applied for this session"
cmp "$valid" "$tmp/valid-before.toml"
click 116 701
sleep .5
capture "$out/valid.saved.png"
has_text "$out/valid.saved.png" "Saved to"
reopen_settings "$out/valid.reopened-saved.png"
check_save_button "$out/valid.reopened-saved.png"
has_text "$out/valid.reopened-saved.png" "Last save succeeded"
python3 - "$valid" "$tmp/valid-before.toml" <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: actual = tomllib.load(f)
with open(sys.argv[2], 'rb') as f: prior = tomllib.load(f)
assert actual['appearance']['font_size'] == 18.0
def includes(actual, prior):
    # Save may add explicit default fields while preserving the profile.
    if isinstance(prior, dict):
        return all(k in actual and includes(actual[k], v) for k, v in prior.items())
    if isinstance(prior, list):
        return len(actual) == len(prior) and all(includes(a, b) for a, b in zip(actual, prior))
    return actual == prior
for field in ('profiles', 'hotkeys', 'default_profile'):
    assert includes(actual[field], prior[field]), field
PY
stop_app
launch_settings restart "$valid"
check_font "$out/restart.before.png" 18
stop_app
echo 'PASS valid Save round trip, preserved profile/hotkeys, and restart'

missing="$tmp/first-run/config.toml"
launch_settings first-run "$missing"
[[ ! -e "$missing" ]]
click 875 497
sleep .4
capture "$out/first-run.edited.png"
check_font "$out/first-run.edited.png" 15
has_text "$out/first-run.edited.png" "Save changes"
click 116 701
sleep .5
python3 - "$missing" <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: s = tomllib.load(f)
assert s['appearance']['font_size'] == 15.0
PY
stop_app
echo 'PASS missing settings path supports first Save'

missing_clean="$tmp/first-clean-run/config.toml"
launch_settings first-clean-run "$missing_clean"
[[ ! -e "$missing_clean" ]]
check_save_button "$out/first-clean-run.before.png"
click 116 701
sleep .5
capture "$out/first-clean-run.saved.png"
has_text "$out/first-clean-run.saved.png" "Saved to"
python3 - "$missing_clean" <<'PY2'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: s = tomllib.load(f)
assert s['appearance']['font_size'] == 14.0
PY2
stop_app
echo 'PASS first Save works without an edit and does not happen automatically'

for kind in malformed newer; do
    path="$tmp/$kind.toml"
    if [[ "$kind" == malformed ]]; then printf 'version = 1\nfixture = [\n' > "$path"
    else sed 's/^version = 1$/version = 2/' "$tmp/valid-before.toml" > "$path"; fi
    cp "$path" "$tmp/$kind.original"
    launch_settings "$kind" "$path"
    click 875 497
    sleep .4
    capture "$out/$kind.edited.png"
    has_text "$out/$kind.edited.png" "Save unavailable"
    has_text "$out/$kind.edited.png" "are temporary"
    click 116 701
    sleep .3
    cmp "$path" "$tmp/$kind.original"
    [[ ! -e "$tmp/$kind.toml.tmp" ]]
    stop_app
    echo "PASS $kind config kept byte-for-byte; Save unavailable"
done

# A previous window may be stale even if both on-disk versions are valid.
stale="$tmp/stale.toml"
cp "$tmp/valid-before.toml" "$stale"
launch_settings stale "$stale"
click 875 497
sleep .4
# Simulate an editor or another instance completing a valid save first.
sed 's/font_size = 17.0/font_size = 21.0/; s/Saved fixture/Newer fixture/' "$tmp/valid-before.toml" > "$tmp/stale-new.toml"
cp "$tmp/stale-new.toml" "$tmp/external-expected.toml"
mv "$tmp/stale-new.toml" "$stale"
click 116 701
sleep .5
capture "$out/stale.conflict.png"
if ! cmp -s "$stale" "$tmp/external-expected.toml"; then
    echo 'FAIL a stale window overwrote the newer settings' >&2
    exit 1
fi
has_text "$out/stale.conflict.png" "changed on"
has_text "$out/stale.conflict.png" "Restart Purrminal"
reopen_settings "$out/stale.reopened.png"
check_font "$out/stale.reopened.png" 18
check_save_button "$out/stale.reopened.png"
has_text "$out/stale.reopened.png" "Last save failed"
has_text "$out/stale.reopened.png" "Restart Purrminal"
same_failure_after_reopen "$out/stale.conflict.png" "$out/stale.reopened.png"
cmp "$stale" "$tmp/external-expected.toml"
[[ ! -e "$tmp/stale.toml.tmp" ]]
stop_app
launch_settings stale-restart "$stale"
check_font "$out/stale-restart.before.png" 21
stop_app
echo 'PASS stale Save visibly refused, preserved external config byte-for-byte, restart loaded latest'

language="$tmp/language.toml"
cp "$tmp/valid-before.toml" "$language"
launch_settings language "$language"
english_header="$(chrome_header "$out/language.before.png")"
click 75 346
sleep .4
capture "$out/language-selection-english.png"
has_text "$out/language-selection-english.png" "Interface language"
click 854 216
sleep .4
capture "$out/language-selection-chinese.png"
chinese_header="$(chrome_header "$out/language-selection-chinese.png")"
[[ "$chinese_header" != "$english_header" ]]
cmp "$language" "$tmp/valid-before.toml"
reopen_settings "$out/language-reopened-chinese.png"
[[ "$(chrome_header "$out/language-reopened-chinese.png")" == "$chinese_header" ]]
click 116 701
sleep .4
python3 - "$language" 'zh-CN' <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: config = tomllib.load(f)
assert config['appearance']['language'] == sys.argv[2]
assert config['appearance']['font_size'] == 17.0
assert config['profiles'][0]['name'] == 'Saved fixture'
PY
stop_app
launch_settings language-restart "$language" "$chinese_header"
xdotool key --clearmodifiers Escape
sleep .3
xdotool key --clearmodifiers ctrl+shift+p
sleep .4
capture "$out/language-deck-chinese.png"
xdotool key --clearmodifiers Escape
sleep .3
click 1188 18
sleep .4
capture "$out/language-picker-chinese.png"
has_text "$out/language-picker-chinese.png" "Saved fixture"
xdotool key --clearmodifiers Escape
sleep .3
xdotool key --clearmodifiers ctrl+comma
sleep .4
click 75 346
sleep .3
click 785 216
sleep .4
capture "$out/language-selection-english-again.png"
has_text "$out/language-selection-english-again.png" "Interface language"
[[ "$(chrome_header "$out/language-selection-english-again.png")" == "$english_header" ]]
click 116 701
sleep .4
python3 - "$language" <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: config = tomllib.load(f)
assert config['appearance']['language'] == 'en'
PY
stop_app
launch_settings language-restart-english "$language" "$english_header"
stop_app
echo 'PASS interface switches Chinese and English live; a save survives restart in both directions'

# Two distinct localized failure states, without retrying or rewriting automatically.
command -v flock >/dev/null
for lang in en zh-CN; do
    busy="$tmp/busy-$lang.toml"
    sed "/^\[appearance\]/a language = \"$lang\"" "$tmp/valid-before.toml" > "$busy"
    cp "$busy" "$tmp/busy-$lang.original"
    header="$english_header"
    [[ "$lang" != zh-CN ]] || header="$chinese_header"
    launch_settings "busy-$lang" "$busy" "$header"
    click 875 497
    exec 93>>"$busy.lock"
    flock -n -x 93
    if flock -n -x "$busy.lock" true; then
        echo 'The independent lock fixture did not hold the file' >&2; exit 1
    fi
    click 116 701
    xdotool mousemove --window "$window" 335 50
    sleep .45
    capture "$out/busy-$lang.refused.png"
    check_font "$out/busy-$lang.refused.png" 18
    cmp "$busy" "$tmp/busy-$lang.original"
    reopen_settings "$out/busy-$lang.reopened.png"
    same_failure_after_reopen "$out/busy-$lang.refused.png" "$out/busy-$lang.reopened.png"
    if [[ "$lang" == en ]]; then
        has_text "$out/busy-en.reopened.png" "Another Purrminal process"
        has_text "$out/busy-en.reopened.png" "Try again"
    fi
    flock -u 93
    exec 93>&-
    sleep .45
    cmp "$busy" "$tmp/busy-$lang.original"
    click 116 701
    sleep .5
    python3 - "$busy" "$lang" <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: config = tomllib.load(f)
assert config['appearance']['font_size'] == 18.0
assert config['appearance']['language'] == sys.argv[2]
PY
    reopen_settings "$out/busy-$lang.retry-saved.png"
    check_font "$out/busy-$lang.retry-saved.png" 18
    if failure_mask "$out/busy-$lang.retry-saved.png" >/dev/null 2>&1; then
        echo 'Old failure remains visible after a successful retry' >&2; exit 1
    fi
    stop_app
done
[[ "$(failure_mask "$out/busy-en.reopened.png")" != "$(failure_mask "$out/busy-zh-CN.reopened.png")" ]]

stale_zh="$tmp/stale-zh.toml"
sed '/^\[appearance\]/a language = "zh-CN"' "$tmp/valid-before.toml" > "$stale_zh"
launch_settings stale-zh "$stale_zh" "$chinese_header"
click 875 497
sleep .35
sed 's/font_size = 17.0/font_size = 21.0/' "$stale_zh" > "$tmp/stale-zh.replaced"
cp "$tmp/stale-zh.replaced" "$tmp/stale-zh.expected"
mv "$tmp/stale-zh.replaced" "$stale_zh"
click 116 701
sleep .5
capture "$out/stale-zh.refused.png"
reopen_settings "$out/stale-zh.reopened.png"
check_font "$out/stale-zh.reopened.png" 18
same_failure_after_reopen "$out/stale-zh.refused.png" "$out/stale-zh.reopened.png"
[[ "$(failure_mask "$out/stale-zh.reopened.png")" != "$(failure_mask "$out/busy-zh-CN.reopened.png")" ]]
cmp "$stale_zh" "$tmp/stale-zh.expected"
stop_app
launch_settings stale-zh-restart "$stale_zh" "$chinese_header"
check_font "$out/stale-zh-restart.before.png" 21
stop_app
echo 'PASS both locales retain distinct retry/restart guidance and preserve the original disk bytes'
