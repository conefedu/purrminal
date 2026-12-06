#!/usr/bin/env bash
# Native X11: read-only saved connection previews with no destination launches.
# BIN=/path/to/purrminal tools/check-profile-preview.sh [output-directory]
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
set -Eeuo pipefail
script="$(realpath "$0")"; repo="$(dirname "$(dirname "$script")")"
(( $# <= 1 )) || { echo "usage: $0 [output-directory]" >&2; exit 2; }
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-profile-preview.XXXXXX")}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"; test -x "$bin"
for tool in xdpyinfo xauth xdotool xset import convert tesseract python3 gcc; do command -v "$tool" >/dev/null; done
if [[ "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?Use an isolated X11 display}"; : "${XAUTHORITY:?Use isolated X11 authority}"
xdpyinfo > "$out/display-info.txt"
xset r on; xset r rate 220 32
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE SSH_AUTH_SOCK
export OMP_THREAD_LIMIT=1
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-profile-plan-fixture.XXXXXX")"
pid=""
stop() { if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; pid=""; fi; }
trap 'stop; rm -rf -- "$tmp"' EXIT
trap 'echo "FAIL ${label:-setup} line $LINENO: $BASH_COMMAND" >&2' ERR

# Restrict socket connects to this X11 display and block DNS for the app and
# test children. Capture attempted I/O, not just connector error messages.
cat > "$tmp/net-guard.c" <<'C'
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static void mark(const char *message) {
    const char *path = getenv("PROFILE_PREVIEW_NET_GUARD_LOG");
    if (!path) return;
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (fd >= 0) { (void)write(fd, message, strlen(message)); close(fd); }
}

__attribute__((constructor)) static void report_loaded(void) { mark("guard loaded\n"); }

int getaddrinfo(const char *name, const char *service, const struct addrinfo *h, struct addrinfo **r) {
    int (*next)(const char *, const char *, const struct addrinfo *, struct addrinfo **) = dlsym(RTLD_NEXT, "getaddrinfo");
    if (name && strcmp(name, "127.0.0.1") && strcmp(name, "::1") && strcmp(name, "localhost")) {
        mark("unexpected resolver request\n");
        return EAI_NONAME;
    }
    return next(name, service, h, r);
}

int connect(int fd, const struct sockaddr *addr, socklen_t n) {
    int (*next)(int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "connect");
    const char *display = getenv("DISPLAY");
    const char *num = display ? strrchr(display, ':') : NULL;
    long screen = num ? strtol(num + 1, NULL, 10) : -6000;
    if (!addr || n < sizeof(addr->sa_family) || addr->sa_family == AF_UNSPEC)
        return next(fd, addr, n);
    if (addr->sa_family == AF_INET && n >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *a = (const void *)addr;
        if (ntohl(a->sin_addr.s_addr) == INADDR_LOOPBACK && ntohs(a->sin_port) == 6000 + screen)
            return next(fd, addr, n);
    } else if (addr->sa_family == AF_INET6 && n >= sizeof(struct sockaddr_in6)) {
        const struct sockaddr_in6 *a = (const void *)addr;
        if (IN6_IS_ADDR_LOOPBACK(&a->sin6_addr) && ntohs(a->sin6_port) == 6000 + screen)
            return next(fd, addr, n);
    } else if (addr->sa_family == AF_UNIX && n > offsetof(struct sockaddr_un, sun_path)) {
        const struct sockaddr_un *a = (const void *)addr;
        const char *p = a->sun_path;
        size_t k = n - offsetof(struct sockaddr_un, sun_path);
        const char x[] = "/tmp/.X11-unix/X";
        if (k && !*p) { p++; k--; }
        if (k >= sizeof(x)-1 && !memcmp(p, x, sizeof(x)-1)) return next(fd, addr, n);
        // Desktop probes may be present even on the isolated X11 session.
        // Deny them; count a consult of the exact synthetic private socket.
        if (k >= 16 && memmem(p, k, "HIDEAGENTCONTACT", 16)) mark("unexpected agent socket request\n");
        errno = EACCES;
        return -1;
    }
    mark("unexpected socket connect\n");
    errno = EACCES;
    return -1;
}

ssize_t sendto(int fd, const void *buf, size_t len, int flags, const struct sockaddr *addr, socklen_t n) {
    ssize_t (*next)(int, const void *, size_t, int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "sendto");
    if (addr && n >= sizeof(addr->sa_family) && (addr->sa_family == AF_INET || addr->sa_family == AF_INET6)) {
        mark("unexpected addressed network datagram\n");
        errno = EACCES;
        return -1;
    }
    return next(fd, buf, len, flags, addr, n);
}
C
gcc -shared -fPIC -Wall -Wextra "$tmp/net-guard.c" -o "$tmp/net-guard.so" -ldl
mkdir "$tmp/fake-bin"
cat > "$tmp/fake-bin/refuse-exec" <<'SENTINEL'
#!/bin/sh
printf 'unexpected process launch\n' >> "$PROFILE_PREVIEW_EXEC_LOG"
exit 71
SENTINEL
chmod +x "$tmp/fake-bin/refuse-exec"
ln -s refuse-exec "$tmp/fake-bin/ssh"
ln -s refuse-exec "$tmp/fake-bin/HIDEPROXYSECRET"
ln -s refuse-exec "$tmp/fake-bin/HIDELOCALPROGRAM"

cat > "$tmp/probe.py" <<'PY'
import os, pathlib, select, tty
directory = pathlib.Path(os.environ["PROFILE_PREVIEW_PTY"])
for num in (1, 2):
    try:
        raw = (directory / (str(num) + ".raw")).open("xb", buffering=0)
    except FileExistsError:
        continue
    break
else:
    (directory / "unexpected-pty").touch()
    raise RuntimeError("unexpected extra test PTY")
tty.setraw(0)
os.write(1, f"\x1b]0;Local fixture {num}\aLOCAL FIXTURE {num}\r\n".encode())
(directory / (str(num) + ".ready")).touch()
while not (directory / (str(num) + ".exit")).exists():
    if select.select([0], [], [], .10)[0]:
        chunk = os.read(0, 128)
        if not chunk:
            break
        raw.write(chunk)
PY

write_config() {
    python3 - "$fixture" "$(command -v python3)" "$tmp" > "$PURRMINAL_CONFIG" <<'PY'
import json, sys
root, command, common = sys.argv[1:]
def q(x): return json.dumps(x)
print('version = 1\ndefault_profile = "local:fixture"')
print('[ssh]\nverify_host_keys = true')
print(f'known_hosts_file = {q(root + "/HIDEHOSTTRUST")}\nagent_socket = {q(root + "/HIDEAGENTCONTACT")}')
for gid, name in (('alpha', 'Alpha Lab'), ('beta', 'Beta Lab')):
    print(f'[[groups]]\nid = {q(gid)}\nname = {q(name)}')

def profile(pid, name, group, kind, **options):
    print(f'[[profiles]]\nid = {q(pid)}\nname = {q(name)}\ntype = {q(kind)}')
    if group: print(f'group = {q(group)}')
    print('[profiles.options]')
    for k, v in options.items(): print(f'{k} = {q(v)}')

profile('local:fixture', 'Local fixture', None, 'local', command=command, args=[common+'/probe.py'])
profile('ssh:alpha', 'Shared Gateway', 'alpha', 'ssh', host='target.invalid', port=2222,
        user='HIDEUSERNAME', private_keys=[root+'/HIDEPRIVATEKEY'],
        cwd=root+'/HIDEWORKDIR', jump_host='ssh:middle', socks_proxy_host='hidden-target-proxy.invalid')
print('[[profiles.options.forwarded_ports]]\ntype = "local"\nhost = "127.0.0.1"\nport = 4444\ntarget_address = "hideforwardtarget.invalid"\ntarget_port = 3333')
profile('ssh:beta', 'Shared Gateway', 'beta', 'ssh', host='backup.invalid', port=2223)
profile('ssh:edge', 'Edge Gateway', 'alpha', 'ssh', host='edge.invalid', port=2291,
        socks_proxy_host='entry.invalid', http_proxy_host='ignored-http.invalid',
        proxy_command=common+'/fake-bin/HIDEPROXYSECRET')
profile('ssh:middle', 'Relay Gateway', 'alpha', 'ssh', host='relay.invalid', port=2292,
        jump_host='ssh:edge', http_proxy_host='hidden-relay-proxy.invalid')
profile('ssh:duplicate', 'Conflict Alpha', 'alpha', 'ssh', host='conflict-alpha.invalid')
profile('ssh:duplicate', 'Conflict Beta', 'beta', 'ssh', host='conflict-beta.invalid')
profile('ssh:bad-route', 'Bad route', 'beta', 'ssh', host='bad-route.invalid', jump_host='ssh:missing')
profile('plain:telnet', 'Plain protocol', 'beta', 'telnet', host='plain.invalid', port=2323)
profile('device:hidden', 'Disconnected serial', 'beta', 'serial', port=root+'/HIDESERIALDEVICE', baudrate=115200)
profile('local:hidden', 'Configured tool', None, 'local', command=common+'/fake-bin/HIDELOCALPROGRAM',
        args=['HIDELOCALARGUMENT'], cwd=root+'/HIDELOCALDIR')
print('[profiles.options.env]\nHIDEENVKEY = "HIDEENVVALUE"')
PY
}

key() { xdotool key --clearmodifiers "$1"; sleep .33; }
type_text() { xdotool type --clearmodifiers --delay 28 "$1"; sleep .35; }
shot() {
    import -window "$window" -strip "$out/$label-$1.png"
    tesseract "$out/$label-$1.png" "$fixture/ocr" --psm 11 2>/dev/null
    convert "$out/$label-$1.png" -colorspace Gray -negate -contrast-stretch 1x1 -resize 205% "$fixture/enlarged.png"
    tesseract "$fixture/enlarged.png" stdout --psm 11 2>/dev/null >> "$fixture/ocr.txt"
}
has() { tr -d '[:space:]' < "$fixture/ocr.txt" | grep -Fi -- "${1//[[:space:]]/}" >/dev/null; }
need() { has "$1" || { echo "$label: missing '$1'" >&2; return 1; }; }
absent() { if has "$1"; then echo "$label: unexpectedly visible '$1'" >&2; return 1; fi; }
button_coordinates() {
    # Only exact bigrams/trigrams on one OCR line can be a button; the list
    # names/IDs use a disjoint vocabulary and are never clicked.
    tesseract "$fixture/enlarged.png" stdout --psm 11 tsv 2>/dev/null |
        awk -F '\t' -v phrase="$1" '
            BEGIN { n=split(phrase, terms, " ") }
            $1==5 {
                line=$2 FS $3 FS $4 FS $5; word=tolower($12)
                if (i && (line != prev || word != terms[i+1])) i=0
                if (word==terms[i+1]) {
                    if (!i) { left=$7; top=$8; height=$10 }
                    i++; prev=line
                    if (i==n) { printf "%d %d\n", (left+$7+$9)/4.10, (top+height/2)/2.05; exit }
                }
            }'
}
click_button() {
    local x y
    read -r x y < <(button_coordinates "$1") || { echo "$label: cannot locate safe button '$1'" >&2; return 1; }
    xdotool mousemove --window "$window" "$x" "$y"; sleep .16
    xdotool mousedown 1; sleep .08; xdotool mouseup 1; sleep .36
}
set_query() { key ctrl+BackSpace; type_text "$1"; }
open_picker() { key ctrl+shift+e; }
plan() { key F2; shot "$1"; need 'Connection plan'; need 'no connection attempted'; absent 'Back to terminal'; }
wait_for_file() {
    for _ in {1..75}; do [[ -f "$1" ]] && return; kill -0 "$pid"; sleep .16; done
    echo "Fixture did not create $1" >&2; return 1
}
no_io() {
    cmp "$fixture/config.before" "$PURRMINAL_CONFIG"
    test ! -e "$PURRMINAL_CONFIG.lock"
    test ! -s "$fixture/exec.log"; test ! -e "$fixture/unexpected-pty"
    grep -Fx 'guard loaded' "$fixture/net.log" >/dev/null
    if grep -vFx 'guard loaded' "$fixture/net.log"; then
        echo "$label: network/resolver attempt in local preview" >&2; return 1
    fi
}
pty_bytes() {
    local pane="$1" expected="$2"
    for _ in {1..12}; do
        if printf '%s' "$expected" | cmp -s - "$fixture/$pane.raw"; then return; fi
        sleep .08
    done
    od -An -tx1 "$fixture/$pane.raw" >&2
    return 1
}

run_size() {
    label="$1"; fixture="$tmp/$label"
    mkdir -p "$fixture"/{home,config,cache,data,runtime}; chmod 700 "$fixture/runtime"
    export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config" XDG_CACHE_HOME="$fixture/cache"
    export XDG_DATA_HOME="$fixture/data" XDG_RUNTIME_DIR="$fixture/runtime"
    export PURRMINAL_CONFIG="$fixture/config.toml" PURRMINAL_SIZE="$2" PROFILE_PREVIEW_PTY="$fixture"
    export PROFILE_PREVIEW_NET_GUARD_LOG="$fixture/net.log" PROFILE_PREVIEW_EXEC_LOG="$fixture/exec.log"
    write_config; cp "$PURRMINAL_CONFIG" "$fixture/config.before"
    env PATH="$tmp/fake-bin:$PATH" LD_PRELOAD="$tmp/net-guard.so" "$bin" > "$out/$label-app.log" 2>&1 & pid=$!
    window=""
    for _ in {1..80}; do
        window="$(xdotool search --onlyvisible --name 'Purrminal$' 2>/dev/null | head -n1 || true)"
        [[ -n "$window" ]] && break
        kill -0 "$pid"; sleep .2
    done
    test -n "$window"; xdotool windowfocus --sync "$window"
    wait_for_file "$fixture/1.ready"
    [[ "$(xdotool getwindowgeometry "$window")" == *"Geometry: $2"* ]]

    if [[ "${PURRMINAL_PREVIEW_RESIZE_ONLY:-0}" == 1 ]]; then
        # Fixed isolated fixture size, confirm the exact button before pressing.
        [[ "$2" == "1280x760" ]]
        local x=1000 y=414
        open_picker; type_text 'local:fixture'
        shot resize-wide
        need 'Viewing does not connect'
        convert "$out/$label-resize-wide.png" -crop '110x32+946+398' +repage -resize 350% png:- |
            tesseract stdin stdout --psm 7 2>/dev/null | grep -Fi 'Open selected'
        xdotool mousemove --window "$window" "$x" "$y"; sleep .18; xdotool mousedown 1
        xdotool windowsize --sync "$window" 680 560; sleep .55
        shot resize-compact; need 'Open a profile'; absent 'Connection plan'
        xdotool windowsize --sync "$window" "${2%x*}" "${2#*x}"; sleep .55
        shot resize-returned; need 'Open a profile'; need 'Viewing does not connect'
        xdotool mousemove --window "$window" "$x" "$y"; sleep .15; xdotool mouseup 1; sleep .5
        shot resize-release; need 'Open a profile'
        test ! -e "$fixture/2.ready"; pty_bytes 1 ''; no_io
        xdotool mousemove --window "$window" "$x" "$y" click 1
        wait_for_file "$fixture/2.ready"
        key z
        pty_bytes 1 ''; pty_bytes 2 z; no_io
        echo "PASS $label: resizing while pressed disarms the action; fresh click opens one exact local PTY"
        stop
        return
    fi

    open_picker
    key Right; type_text 'shared gateway'
    shot passive
    if (( ${2%x*} >= 840 && ${2#*x} >= 540 )); then
        need 'Viewing does not connect'
        need '2 jump hosts'
        need 'Host-key verification required'
        need '1 target port forward configured'
    else
        absent 'Connection plan'
    fi
    absent 'Back to profiles'; absent 'no connection attempted'
    for hidden in target.invalid edge.invalid relay.invalid entry.invalid HIDEUSERNAME HIDEPRIVATEKEY HIDEHOSTTRUST HIDEPROXYSECRET HIDEAGENTCONTACT HIDEWORKDIR hideforwardtarget; do
        absent "$hidden"
    done
    pty_bytes 1 ''; no_io
    plan ssh-chain
    need 'Shared Gateway'; need 'Alpha Lab'; need 'target.invalid'
    need 'edge.invalid:2291'; need 'relay.invalid:2292'; need 'entry.invalid:1080'
    need 'target.invalid:2222'
    if ! has 'Entry: SOCKS5'; then need 'Entry: SOCKSS'; fi # small-font OCR 5/S
    need 'Back to profiles'
    local hidden
    local -a hidden_route=(HIDEUSERNAME HIDEPRIVATEKEY HIDEHOSTTRUST HIDEPROXYSECRET HIDEAGENTCONTACT
        HIDEWORKDIR hideforwardtarget ignored-http hidden-target-proxy hidden-relay-proxy)
    for hidden in "${hidden_route[@]}"; do absent "$hidden"; done
    # Confirm the UI presents the actual hop order, not the config's reverse
    # traversal order. The target also appears in its own earlier section.
    python3 - "$fixture/ocr.txt" <<'PY'
import pathlib, re, sys
text = re.sub(r'\s+', '', pathlib.Path(sys.argv[1]).read_text().lower())
start = text.index('edge.invalid')
assert text.index('relay.invalid', start) < text.index('target.invalid', start), text
PY
    xdotool mousemove --window "$window" "$(("${2%x*}"/2))" 360
    xdotool click --repeat 6 5; sleep .38
    shot ssh-safety
    need 'Back to profiles'; need 'New tab'
    need 'Host-key verification required'; need 'host trust were not tested'
    need '1 target port forward configured'
    for hidden in "${hidden_route[@]}"; do absent "$hidden"; done
    key Return
    shot inert-enter; need 'Connection plan'
    # The toolbar's plus is centered 165px from the right in these two
    # fixture sizes. Clicking it during review must not create a local tab.
    xdotool mousemove --window "$window" "$(("${2%x*}"-165))" 18 click 1; sleep .38
    shot inert-plus; need 'Connection plan'; need 'no connection attempted'
    test ! -e "$fixture/2.ready"; pty_bytes 1 ''; no_io

    xdotool keydown Escape; sleep 1.02; xdotool keyup Escape; sleep .4
    shot held-back
    need 'Open a profile'; need 'shared gateway'; need 'Alpha Lab'; absent 'Back to profiles'; absent 'no connection attempted'
    pty_bytes 1 ''; test ! -e "$fixture/2.ready"; no_io
    # Switch only the group. Same-name profile binds to the exact other ID.
    key Right
    shot beta-picker
    need 'Beta Lab'; need 'Shared Gateway'
    click_button 'preview plan'
    shot mouse-plan
    need 'Connection plan'; need 'backup.invalid'; absent 'target.invalid'
    click_button 'back to profiles'
    shot mouse-back
    need 'Open a profile'; need 'Beta Lab'; need 'shared gateway'; absent 'Back to profiles'; absent 'no connection attempted'
    set_query 'conflict beta'
    key F2
    shot duplicate
    need 'Duplicate ID'; absent 'Back to profiles'; absent 'no connection attempted'; absent 'Conflict Alpha'
    set_query 'bad route'
    plan invalid-route
    need 'Jump route invalid'
    key Escape

    set_query 'plain protocol'
    plan telnet
    need 'plain.invalid'; need 'Not encrypted'
    key Escape
    set_query 'disconnected serial'
    plan serial
    need '115200'; need 'path hidden'; absent HIDESERIALDEVICE
    key Escape; open_picker
    open_picker; type_text 'configured tool'
    plan local
    need 'Configured local program'
    for hidden in HIDELOCALPROGRAM HIDELOCALARGUMENT HIDELOCALDIR HIDEENVKEY HIDEENVVALUE; do absent "$hidden"; done
    test ! -e "$fixture/2.ready"; pty_bytes 1 ''; no_io
    key Escape; open_picker

    key ctrl+shift+s
    wait_for_file "$fixture/2.ready"
    open_picker; type_text 'ssh:beta'; key Tab
    plan split
    need 'Right of Tab'; need 'backup.invalid'
    touch "$fixture/2.exit"; sleep 1.40
    shot split-stale
    if ! has 'Target pane closed'; then
        # The short standalone warning is easy for whole-window sparse OCR to skip.
        local x=$(( ("${2%x*}" - 620) / 2 + 18 ))
        convert "$out/$label-split-stale.png" -crop "446x40+${x}+149" +repage \
            -colorspace Gray -negate -contrast-stretch 1x1 -resize 330% png:- |
            tesseract stdin stdout --psm 7 2>/dev/null >> "$fixture/ocr.txt"
    fi
    need 'Target pane closed'; absent 'backup.invalid'
    key Escape
    shot stale-picker
    need 'Target pane closed'; need 'Open a profile'
    # Explicitly switch placement after going Back, rather than silently
    # selecting a neighboring pane when the captured split target exits.
    key Tab
    plan split-new-tab
    need 'New tab'; need 'backup.invalid'; absent 'Target pane closed'
    key Escape; open_picker
    shot terminal-restored; need 'LOCAL FIXTURE'; absent 'Open a profile'
    key z
    pty_bytes 1 z; pty_bytes 2 ''
    no_io
    cp "$fixture/net.log" "$out/$label-network-attempts.log"
    echo "PASS $label ($2): no I/O or terminal input; F2/mouse Back, held Escape, exact identity and placement, redaction, and stale targets"
    stop
}
if [[ "${PURRMINAL_PREVIEW_ONLY:-both}" != compact ]]; then run_size wide "${PURRMINAL_PREVIEW_WIDE_SIZE:-1280x760}"; fi
if [[ "${PURRMINAL_PREVIEW_ONLY:-both}" != wide ]]; then run_size compact "${PURRMINAL_PREVIEW_COMPACT_SIZE:-680x560}"; fi
