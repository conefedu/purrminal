#!/usr/bin/env bash
# Pilot wrapper. Both legacy receipt labels require the same two real focus resets.
# Never fall back to Cargo's target directory, a previous run, or an ambient display.
check_receipts() {
    local out=$1 log=$2 mode=$3 bin=$4 sha=$5 status=$6
    local replay key
    # Recompute the full, ordered per-PTY evidence independently from the saved native trace.
    replay=0
    python3 -IB tools/pinyin-pane-receipt.py verify "$out/pinyin-trace.jsonl" "$mode" "$bin" > "$out.replay" || replay=$?
    grep -E '^(PTY_BYTES|X11_PINYIN) ' "$log" > "$out.seen" || :
    key="X11_PINYIN $mode sha256=$sha phases=16"
    if [[ $status != "$replay" || $(grep -c "^PTY_BYTES $mode " "$log") != 16 || $(grep -c '^X11_PINYIN ' "$log") != 1 ]] \
            || ! cmp -s "$out.seen" "$out.replay"; then
        echo "::error::$mode: missing or inconsistent two-PTY evidence (driver $status, replay $replay)"
        return 1
    elif [[ $status == 0 && $(grep -Fxc "$key mouse=reset keyboard=reset result=pass" "$log") == 1 ]]; then
        echo "PASS $mode: both native focus transfers reset Pinyin on $GITHUB_SHA"
    elif [[ $status == 3 && $(grep -Ec "^$key mouse=(cross-pane-commit keyboard=(reset|cross-pane-commit)|reset keyboard=cross-pane-commit) result=focus-failure$" "$log") == 1 ]]; then
        echo "::error::$mode: a held Pinyin candidate committed into another PTY"
        return 1
    else
        echo "::error::$mode: incomplete native evidence (exit $status)"
        return 1
    fi
}
# Sourcing defines only the pure receipt checker for offline fixtures.
if [[ "${BASH_SOURCE[0]}" != "$0" ]]; then return 0; fi
set -euo pipefail
umask 077
unset DISPLAY XAUTHORITY WAYLAND_DISPLAY SSH_AUTH_SOCK SSH_AGENT_PID
[[ $# == 1 && "$GITHUB_SHA" =~ ^[0-9a-f]{40}$ && "$(git rev-parse HEAD)" == "$GITHUB_SHA" ]]
mode=$1
case "$mode" in
    stock) bin="$RUNNER_TEMP/purrminal-installed/bin/purrminal"; class=0 ;;
    patched) bin="$RUNNER_TEMP/purrminal-preview/purrminal"; class=1 ;;
    *) exit 2 ;;
esac
[[ -f "$bin" && -x "$bin" && "$(realpath "$bin")" == "$bin" ]]
read -r sha _ < <(sha256sum "$bin")
if [[ "$mode" == patched ]]; then
    if [[ -f "$RUNNER_TEMP/purrminal-installed.sha256" ]]; then
        read -r ordinary _ < "$RUNNER_TEMP/purrminal-installed.sha256"
        [[ "$ordinary" =~ ^[0-9a-f]{64}$ && "$ordinary" != "$sha" ]]
    fi
    echo "X11_PINYIN_SOURCE patched commit=$GITHUB_SHA sha256=$sha method=staged-preview profile=dev features=default gpui=focus-plus-repeat"
fi
icds=(/usr/share/vulkan/icd.d/lvp_icd*.json)
[[ ${#icds[@]} == 1 && -f "${icds[0]}" ]]
export VK_ICD_FILENAMES="${icds[0]}"
out="$RUNNER_TEMP/purrminal-xim-$mode"
log="$RUNNER_TEMP/purrminal-xim-$mode.log"
[[ ! -e "$out" && ! -L "$out" && ! -e "$log" && ! -L "$log" ]]
status=0
BIN="$bin" PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET="$class" \
    timeout -k 5s 150s tools/check-linux-pinyin.sh "$out" > "$log" 2>&1 || status=$?
cat "$log"
check_receipts "$out" "$log" "$mode" "$bin" "$sha" "$status"
