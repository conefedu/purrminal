#!/usr/bin/env bash
# Round-2 captures: Chinese UI, ~/.ssh/config import + ssh-agent, picker →
# connect card, status-bar segments, SFTP file sheets, live telnet and serial.
# Throwaway sshd / agent / telnetd / socat pty, all in a temp dir.
# Every key is generated at runtime in a temp dir and deleted on exit.
# Usage: BIN=target/debug/purrminal tools/remote-shots.sh OUT_DIR
set -euo pipefail
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
out="${1:?usage: $0 OUT_DIR}"
mkdir -p "$out"; out="$(realpath "$out")"
bin="$(realpath "${BIN:-$repo/target/debug/purrminal}")"
if [[ "${PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env BIN="$bin" PURRMINAL_SCREENSHOT_ISOLATED_DISPLAY=1 \
        xvfb-run -a -e "$out/display.log" -s '-screen 0 1440x900x24 -nolisten tcp' "$script" "$out"
fi
: "${DISPLAY:?}"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/purrminal-remote-shots.XXXXXX")"
app_pid=""; sshd_pid=""; agent_pid=""; telnetd_pid=""; socat_pid=""; device_pid=""
cleanup() {
    [[ -n "$app_pid" ]] && { kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; }
    for p in "$sshd_pid" "$agent_pid" "$telnetd_pid" "$device_pid" "$socat_pid"; do
        [[ -n "$p" ]] && { kill "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; }
    done
    rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{home/.ssh,config,cache,data,runtime,srv,home/Downloads}
chmod 700 "$tmp/runtime" "$tmp/home/.ssh"
d="$tmp/srv"
ssh-keygen -q -t ed25519 -N '' -C purrminal-shots -f "$d/host_ed25519"
ssh-keygen -q -t ed25519 -N '' -C purrminal-shots -f "$tmp/home/.ssh/id_ed25519"
ssh-keygen -q -t ecdsa -N '' -C ci-deploy@purrminal -f "$tmp/home/.ssh/id_ecdsa"
ssh-keygen -q -t rsa -b 2048 -N 'correct horse battery' -C purrminal-shots -f "$d/locked_rsa"
cat "$tmp/home/.ssh/id_ed25519.pub" "$tmp/home/.ssh/id_ecdsa.pub" "$d/locked_rsa.pub" > "$d/authorized_keys"
port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
closed="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
cat > "$d/sshd_config" <<EOF
Port $port
ListenAddress 127.0.0.1
ListenAddress 127.0.0.2
HostKey $d/host_ed25519
PidFile $d/sshd.pid
AuthorizedKeysFile $d/authorized_keys
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
Subsystem sftp internal-sftp
PrintMotd no
LogLevel ERROR
EOF
/usr/sbin/sshd -D -e -f "$d/sshd_config" 2> "$out/sshd.log" &
sshd_pid=$!
for _ in {1..100}; do (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null && break; sleep 0.1; done
# A remote tree worth browsing.
mkdir -p "$tmp/remote/deploy/releases/2026.12.06" "$tmp/remote/deploy/logs" "$tmp/remote/deploy/.cache"
head -c 48M /dev/urandom > "$tmp/remote/deploy/releases/2026.12.06/app.tar.zst"
head -c 3M /dev/urandom > "$tmp/remote/deploy/logs/api.log"
printf 'listen 443;\n' > "$tmp/remote/deploy/nginx.conf"
printf '#!/bin/sh\necho ok\n' > "$tmp/remote/deploy/healthcheck.sh"; chmod +x "$tmp/remote/deploy/healthcheck.sh"
head -c 900K /dev/urandom > "$tmp/remote/deploy/backup-2026-11.sql.gz"

# ssh-agent holding two throwaway keys.
ssh-agent -D -a "$tmp/agent.sock" > /dev/null &
agent_pid=$!
for _ in {1..50}; do [[ -S "$tmp/agent.sock" ]] && break; sleep 0.1; done
SSH_AUTH_SOCK="$tmp/agent.sock" ssh-add -q "$tmp/home/.ssh/id_ed25519" "$tmp/home/.ssh/id_ecdsa" 2>/dev/null
# Tiny telnetd: IAC negotiation, banner, echo, fake switch prompt.
tport="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
cat > "$tmp/telnetd.py" <<'PY'
import socket, sys, threading
IAC, WILL, DO, SB, SE = 255, 251, 253, 250, 240
def serve(c):
    c.sendall(bytes([IAC, WILL, 1, IAC, WILL, 3, IAC, DO, 31]))
    c.sendall(b"\r\ncore-switch  (Purrminal test telnetd)\r\nUser Access Verification\r\n\r\ncore-switch# ")
    line, st = b"", 0
    while True:
        d = c.recv(512)
        if not d: return
        for b in d:
            if st == 0 and b == IAC: st = 1; continue
            if st == 1: st = 3 if b == SB else (2 if b >= 251 else 0); continue
            if st == 2: st = 0; continue
            if st == 3: st = 4 if b == IAC else 3; continue
            if st == 4: st = 0 if b == SE else 3; continue
            if b in (0, 10): continue
            if b == 13:
                cmd = line.decode(errors="replace").strip(); line = b""
                out = {"show version": "Purrminal NetOS 4.2.1, uptime 41 days\r\n", "show ip int brief": "Vlan10   10.20.0.2   up  up\r\nVlan20   10.30.0.1   up  up\r\nGi0/1    unassigned  up  up\r\n"}.get(cmd, ("% Unknown command\r\n" if cmd else ""))
                c.sendall(b"\r\n" + out.encode() + b"core-switch# ")
            elif b in (8, 127):
                if line: line = line[:-1]; c.sendall(b"\b \b")
            else:
                line += bytes([b]); c.sendall(bytes([b]))
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", int(sys.argv[1]))); s.listen()
while True:
    c, _ = s.accept(); threading.Thread(target=serve, args=(c,), daemon=True).start()
PY
python3 "$tmp/telnetd.py" "$tport" &
telnetd_pid=$!
# Serial: socat pty pair; a python "board" on the far end.
socat "pty,raw,echo=0,link=$tmp/ttyV0" "pty,raw,echo=0,link=$tmp/ttyV1" &
socat_pid=$!
for _ in {1..50}; do [[ -e "$tmp/ttyV1" ]] && break; sleep 0.1; done
cat > "$tmp/board.py" <<'PY'
import os, sys, time, termios, tty
fd = os.open(sys.argv[1], os.O_RDWR | os.O_NOCTTY)
tty.setraw(fd)
boot = ["", "U-Boot 2026.10 (Dec 06 2026)", "DRAM:  512 MiB", "Loading kernel from mmc0 ... OK", "Starting kernel ...", "", "esp32-lab login: (auto) root", ""]
said = False
buf = b""
os.set_blocking(fd, False)
while True:
    try:
        d = os.read(fd, 256)
    except BlockingIOError:
        d = b""
    if d and not said:
        for l in boot: os.write(fd, (l + "\r\n").encode()); time.sleep(0.03)
        os.write(fd, b"root@esp32:~# "); said = True; d = b""
    for b in d:
        if b == 13:
            cmd = buf.decode(errors="replace").strip(); buf = b""
            out = {"uptime": " 12:04:11 up 3 days,  load average: 0.08, 0.03, 0.01", "cat /proc/cpuinfo | head -2": "processor\t: 0\r\nmodel name\t: Xtensa LX7"}.get(cmd, "")
            os.write(fd, b"\r\n" + (out.encode() + b"\r\n" if out else b"") + b"root@esp32:~# ")
        else:
            buf += bytes([b]); os.write(fd, bytes([b]))
    time.sleep(0.02)
PY
python3 "$tmp/board.py" "$tmp/ttyV1" &
device_pid=$!
# ~/.ssh/config the manager should offer to import.
cat > "$tmp/home/.ssh/config" <<SSHCFG
Host build-mirror
    HostName localhost
    Port $port
    User $(id -un)
    IdentityFile ~/.ssh/id_ed25519

Host db-replica
    HostName 127.0.0.2
    Port $port
    User $(id -un)
    ProxyJump build-mirror
    LocalForward 15433 db.internal:5432

Host gpu-train-07
    HostName 10.99.0.7
    User ml
    ForwardAgent yes

Host *.corp
    User ops

Host *
    ServerAliveInterval 30
SSHCFG
chmod 600 "$tmp/home/.ssh/config"

export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" XDG_DOWNLOAD_DIR="$tmp/home/Downloads"
export PURRMINAL_CONFIG="$tmp/config/purrminal.toml" PURRMINAL_SIZE=1400x860
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE SSH_AUTH_SOCK
me="$(id -un)"
export SSH_AUTH_SOCK="$tmp/agent.sock"
cat > "$PURRMINAL_CONFIG" <<TOML
version = 1
default_profile = "local:sh"

[appearance]
language = "${UI_LANG:-zh-CN}"
font = "DejaVu Sans Mono"
font_size = 15.0

[[groups]]
id = "prod"
name = "Production"

[[groups]]
id = "prod-eu"
name = "eu-central"
parent_group_id = "prod"

[[groups]]
id = "lab"
name = "Lab bench"

[[profiles]]
id = "local:sh"
name = "Local shell"
type = "local"
[profiles.options]
command = "/bin/bash"
args = ["--noprofile", "--norc"]

[[profiles]]
id = "ssh:box"
name = "build-box (local sshd)"
type = "ssh"
group = "prod-eu"
tags = ["ci", "prod"]
favorite = true
[profiles.options]
host = "127.0.0.1"
port = $port
user = "$me"
auth = "public-key"
private_keys = ["$tmp/home/.ssh/id_ed25519"]

[[profiles]]
id = "ssh:vault-locked"
name = "secrets-01 (locked key)"
type = "ssh"
group = "prod-eu"
tags = ["prod", "pci"]
[profiles.options]
host = "127.0.0.1"
port = $port
user = "$me"
auth = "public-key"
private_keys = ["$d/locked_rsa"]
jump_host = "ssh:bastion"

[[profiles.options.forwarded_ports]]
type = "local"
host = "127.0.0.1"
port = 15432
target_address = "db.internal"
target_port = 5432
description = "postgres"

[[profiles.options.forwarded_ports]]
type = "dynamic"
host = "127.0.0.1"
port = 1080
description = "socks"

[[profiles]]
id = "ssh:bastion"
name = "bastion-eu"
type = "ssh"
group = "prod"
tags = ["edge"]
favorite = true
[profiles.options]
host = "127.0.0.1"
port = $port
user = "$me"
auth = "public-key"
private_keys = ["$tmp/home/.ssh/id_ed25519"]

[[profiles]]
id = "ssh:ci-runner"
name = "ci-runner (agent)"
type = "ssh"
group = "prod-eu"
tags = ["ci"]
[profiles.options]
host = "127.0.0.1"
port = $port
user = "$me"
auth = "agent"

[[profiles]]
id = "ssh:api-pw"
name = "api-03 (password)"
type = "ssh"
group = "prod-eu"
tags = ["api"]
[profiles.options]
host = "127.0.0.1"
port = $port
user = "deploy"
auth = "password"

[[profiles]]
id = "ssh:staging"
name = "staging-db (offline)"
type = "ssh"
tags = ["db", "staging"]
[profiles.options]
host = "127.0.0.1"
port = $closed
user = "postgres"

[[profiles]]
id = "serial:esp32"
name = "ESP32 console"
type = "serial"
group = "lab"
tags = ["iot"]
[profiles.options]
port = "$tmp/ttyV0"
baudrate = 115200

[[profiles]]
id = "telnet:switch"
name = "core-switch"
type = "telnet"
group = "lab"
tags = ["net"]
[profiles.options]
host = "127.0.0.1"
port = $tport
TOML

"$bin" > "$out/app.log" 2>&1 &
app_pid=$!
window=""
for _ in {1..120}; do
    window="$(xdotool search --onlyvisible --name 'Purrminal' 2>/dev/null | head -n1 || true)"
    [[ -n "$window" ]] && break
    kill -0 "$app_pid" 2>/dev/null || { cat "$out/app.log" >&2; exit 1; }
    sleep 0.25
done
[[ -n "$window" ]] || { echo 'window not found' >&2; exit 1; }
xdotool windowfocus --sync "$window" || true
key() { xdotool key --clearmodifiers "$@"; }
typ() { xdotool type --clearmodifiers --delay 25 -- "$1"; }
shot() { sleep "${2:-0.6}"; import -window "$window" -strip "$out/$1.png"; echo "$out/$1.png"; }

sleep 1.5
if [[ "${UI_LANG:-zh-CN}" == en ]]; then
    key ctrl+shift+o;                      shot en-01-manager-imports 1.2
    key ctrl+u; typ 'db-replica';          shot en-02-import-detail 0.8
    exit 0
fi
# Manager in Chinese with ~/.ssh/config imports + agent chip.
key ctrl+shift+o;                          shot 01-manager-zh 1.2
typ 'build-mirror';                        shot 02-import-detail 0.8
key ctrl+i;                                shot 03-imported-toast 0.8
key ctrl+u; typ 'ci-runner';               shot 04-agent-keys 0.6
key ctrl+u; typ 'is:fav';                  shot 05-favorites-dedup 0.6
key ctrl+u; key Escape; sleep 0.4
# Old profile picker → connect card (host key prompt).
key ctrl+shift+e; sleep 0.6; typ 'build-box'; shot 06-picker 0.6
key Return;                                shot 07-picker-to-connect-card 1.6
key Return;                                shot 08-connected 2.0
# Status-bar segments: state · RTT · cipher · in/out (after a few pings).
typ 'seq 1 2000 | tail -3'; key Return
shot 09-status-bar 4.0
# SFTP sheets.
typ "cd $tmp/remote/deploy && printf '\\033]0;$me@box: %s\\007' \"\$PWD\" && clear"; key Return
sleep 2.0
key ctrl+shift+b; sleep 2.0
# Focus the panel explicitly (click its header strip).
eval "$(xdotool getwindowgeometry --shell "$window")"
xdotool mousemove --window "$window" $((WIDTH - 150)) 50 click 1; sleep 0.3
xdotool mousemove --window "$window" $((WIDTH / 2)) $((HEIGHT / 2))
shot 10-sftp-toolbar 0.6
key Down; key Down; key Down; key Down          # nginx.conf (from logs)
key space;                                 shot 11-sftp-preview-text 1.2
key Escape; sleep 0.3
key Up; key Up                                     # backup-2026-11.sql.gz
key space;                                 shot 12-sftp-preview-binary 1.2
key Escape; sleep 0.3
key Down                                           # healthcheck.sh
key ctrl+i;                                shot 13-sftp-chmod 0.8
key Right; key space; key Down; key Left; key space; shot 14-sftp-chmod-edited 0.6
key Return;                                shot 15-sftp-chmod-applied 1.0
key F2; key ctrl+u; typ 'healthcheck';     shot 16-sftp-rename-error 0.6
key ctrl+u; typ 'nginx.conf';              shot 17-sftp-rename-exists 0.6
key ctrl+u; typ 'probe.sh'; key Return;    shot 18-sftp-renamed 1.2
key F7; typ 'releases-old';                shot 19-sftp-mkdir 0.6
key Return;                                shot 20-sftp-mkdir-done 1.0
key Delete;                                shot 21-sftp-delete-confirm 0.6
key Return;                                shot 22-sftp-deleted 1.0
key ctrl+u;                                shot 23-sftp-upload 1.5
key Escape; sleep 0.3; key Escape; sleep 0.5
# Telnet: live against the test telnetd.
key ctrl+shift+o; sleep 0.6; typ 'core-switch'; key Return
sleep 2.0; typ 'show version'; key Return; sleep 0.4; typ 'show ip int brief'; key Return
shot 24-telnet-live 1.0
# Serial: live over the socat pty pair.
key ctrl+shift+o; sleep 0.6; typ 'ESP32'; key Return
sleep 1.5; key Return; sleep 0.8; typ 'uptime'; key Return; sleep 0.4; typ 'cat /proc/cpuinfo | head -2'; key Return
shot 25-serial-live 1.0
# Manager again: recents populated, favorites not repeated under Recent.
key ctrl+shift+o;                          shot 26-manager-recents-zh 1.0
key Escape
