#!/usr/bin/env bash
# Test runtime profile identity with disposable local programs on an isolated X11 display.
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [OUT_DIR]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-profile-proof.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
test -x "$bin"
for tool in xdpyinfo xdotool import convert tesseract python3 xauth; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_PROFILE_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_PROFILE_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' \
        "$script" "$out"
fi
: "${DISPLAY:?Provide a dedicated X11 test display}"
: "${XAUTHORITY:?Provide authentication for this X11 test display}"
test -s "$XAUTHORITY"
xdpyinfo >/dev/null
windows() { xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null || true; }
[[ -z "$(windows)" ]] || { echo 'Use a fresh display.' >&2; exit 2; }
umask 077
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-profile-fixture.XXXXXX")"
app=""
stop_app() {
    if [[ -n "$app" ]]; then
        kill "$app" 2>/dev/null || true
        wait "$app" 2>/dev/null || true
        app=""
    fi
}
trap 'stop_app; rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{home,config,data,cache,runtime}
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
export XDG_CACHE_HOME="$tmp/cache" XDG_RUNTIME_DIR="$tmp/runtime"
export SHELL="$tmp/recorder" PURRMINAL_SIZE=1280x740
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
cat > "$SHELL" <<'SH'
#!/bin/sh
printf '%s\n' "${1:-BUILTIN}" >> "$PURRMINAL_PROFILE_TEST_LOG"
printf 'Fixture %s\r\n' "${1:-BUILTIN}"
exec /bin/cat
SH
chmod 700 "$SHELL"
launch() {
    local test="$1" default="$2" first="$3" second="$4"
    export PURRMINAL_CONFIG="$tmp/$test.toml" PURRMINAL_PROFILE_TEST_LOG="$tmp/$test.launches"
    : > "$PURRMINAL_PROFILE_TEST_LOG"
    python3 - "$PURRMINAL_CONFIG" "$SHELL" "$default" "$first" "$second" <<'PY'
import json
import pathlib
import sys
path, shell, default, first, second = sys.argv[1:]
s = f'version = 1\ndefault_profile = "{default}"\n'
for id, mark in (("local:default", first), ("local:default", second), ("local:unique", "UNIQUE")):
    s += f"""
[[profiles]]
id = "{id}"
name = "Fixture {mark}"
type = "local"
[profiles.options]
command = {json.dumps(shell)}
args = ["{mark}"]
"""
pathlib.Path(path).write_text(s)
PY
    cp "$PURRMINAL_CONFIG" "$tmp/config.before"
    "$bin" > "$out/$test.app.log" 2>&1 & app=$!
    for _ in {1..60}; do
        window="$(windows | head -1)"
        [[ -n "$window" && -s "$PURRMINAL_PROFILE_TEST_LOG" ]] && break
        kill -0 "$app" || { cat "$out/$test.app.log"; return 1; }
        sleep .2
    done
    [[ -n "$window" && -s "$PURRMINAL_PROFILE_TEST_LOG" ]]
    xdotool windowfocus --sync "$window"
    sleep .4
}
click() {
    [[ "$(xdotool getwindowfocus)" == "$window" ]]
    xdotool mousemove --window "$window" "$1" "$2" click 1
    sleep .35
}
expect() {
    local expected actual
    expected="$(printf '%s\n' "$@")"
    for _ in {1..30}; do
        [[ "$(wc -l < "$PURRMINAL_PROFILE_TEST_LOG")" -ge "$#" ]] && break
        sleep .15
    done
    actual="$(cat "$PURRMINAL_PROFILE_TEST_LOG")"
    [[ "$actual" == "$expected" ]] || {
        printf 'Expected launch markers [%s], got [%s]\n' "$expected" "$actual" >&2
        return 1
    }
}
capture() { import -window "$window" -strip "$1"; }
for order in AB BA; do
    launch "$order" "local:default" "${order:0:1}" "${order:1:1}"
    expect BUILTIN
    click 157 18
    expect BUILTIN BUILTIN
    xdotool key --clearmodifiers ctrl+shift+s
    expect BUILTIN BUILTIN BUILTIN
    capture "$out/$order.warning.png"
    convert "$out/$order.warning.png" -crop 620x36+0+36 +repage -resize 300% \
        -colorspace Gray -negate png:- | tesseract stdin stdout --psm 7 2>/dev/null | grep -Fi 'Default profile ID is duplicated'
    if [[ "$order" == AB ]]; then
        xdotool key --clearmodifiers ctrl+comma
        sleep .4
        capture "$out/settings.png"
        read -r x y < <(tesseract "$out/settings.png" stdout --psm 11 tsv 2>/dev/null |
            awk -F '\t' '$12=="Profiles" && $7<200 {print $7+int($9/2),$8+int($10/2); exit}')
        click "$x" "$y"
        capture "$out/duplicates.png"
        tesseract "$out/duplicates.png" stdout --psm 11 2>/dev/null > "$tmp/duplicates.txt"
        [[ "$(grep -Fic 'Duplicate ID' "$tmp/duplicates.txt")" == 2 ]]
        [[ "$(grep -Fic 'Make default' "$tmp/duplicates.txt")" == 1 ]]
    fi
    cmp "$PURRMINAL_CONFIG" "$tmp/config.before"
    stop_app
done

launch missing "not-configured" A B
expect UNIQUE
cmp "$PURRMINAL_CONFIG" "$tmp/config.before"
echo 'PASS both duplicate orders, startup, physical +, split, Settings badges, and unique fallback'
