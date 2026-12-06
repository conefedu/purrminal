#!/usr/bin/env bash
# Capture the remote-workflow UI (connection manager, connect flow, SFTP,
# editor, reconnect) against a throwaway local sshd on a dedicated Xvfb display.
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
app_pid=""; sshd_pid=""
cleanup() {
    [[ -n "$app_pid" ]] && { kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; }
    [[ -n "$sshd_pid" ]] && { kill "$sshd_pid" 2>/dev/null || true; wait "$sshd_pid" 2>/dev/null || true; }
    rm -rf -- "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{home/.ssh,config,cache,data,runtime,srv,home/Downloads}
chmod 700 "$tmp/runtime" "$tmp/home/.ssh"
d="$tmp/srv"
ssh-keygen -q -t ed25519 -N '' -C purrminal-shots -f "$d/host_ed25519"
ssh-keygen -q -t ed25519 -N '' -C purrminal-shots -f "$tmp/home/.ssh/id_ed25519"
ssh-keygen -q -t rsa -b 2048 -N 'correct horse battery' -C purrminal-shots -f "$d/locked_rsa"
cat "$tmp/home/.ssh/id_ed25519.pub" "$d/locked_rsa.pub" > "$d/authorized_keys"
port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
closed="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
cat > "$d/sshd_config" <<EOF
Port $port
ListenAddress 127.0.0.1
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

export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache"
export XDG_DATA_HOME="$tmp/data" XDG_RUNTIME_DIR="$tmp/runtime" XDG_DOWNLOAD_DIR="$tmp/home/Downloads"
export PURRMINAL_CONFIG="$tmp/config/purrminal.toml" PURRMINAL_SIZE=1400x860
unset WAYLAND_DISPLAY PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE SSH_AUTH_SOCK
me="$(id -un)"
cat > "$PURRMINAL_CONFIG" <<TOML
version = 1
default_profile = "local:sh"

[appearance]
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
port = "/dev/ttyUSB0"
baudrate = 115200

[[profiles]]
id = "telnet:switch"
name = "core-switch"
type = "telnet"
group = "lab"
tags = ["net"]
[profiles.options]
host = "10.20.0.2"
port = 23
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
key ctrl+shift+o;                          shot 01-manager 1.0
typ '#prod';                               shot 02-search-tag
key ctrl+u; typ 'type:serial';             shot 03-search-kind
key ctrl+u; key Tab; typ 'root@db.example.org:2222'; shot 04-quick-connect
key ctrl+u; key Tab
# Host key verification against the real sshd.
typ 'build-box'; key Return;               shot 05-hostkey 1.6
key Return;                                shot 06-connected 2.0
# SFTP: open, walk into the test tree, start a download.
typ "cd $tmp/remote/deploy && printf '\\033]0;$me@box: %s\\007' \"\$PWD\" && ls -la"; key Return
sleep 0.8
key ctrl+shift+b;                          shot 07-sftp 1.8
key Down; key Down; key Return; sleep 0.6   # releases/
key Down; key Return; sleep 0.6              # 2026.12.06/
key Down; key Return; sleep 0.1              # download app.tar.zst (48 MiB)
key BackSpace; sleep 0.4; key BackSpace; sleep 0.6
key Down; key Down; key Down; key Return     # download backup-2026-11.sql.gz
shot 08-sftp-transfers 0.3
shot 09-sftp-transfers-done 2.5
key Escape
# Passphrase-locked key: prompt, wrong, right.
key ctrl+shift+o; sleep 0.5; typ 'secrets'; key Return
shot 10-passphrase 2.0
typ 'wrong guess'; key Return;             shot 11-passphrase-retry 2.5
typ 'correct horse battery'; key Return;   shot 12-locked-connected 3.0
# Password profile (sshd refuses passwords → prompt with vault toggle).
key ctrl+shift+o; sleep 0.5; typ 'api-03'; key Return
shot 13-password 2.5
key Escape; sleep 0.3
# Offline host → classified error card.
typ 'staging'; key Return;                 shot 14-error 2.5
key Escape; sleep 0.3; key ctrl+u
# Editor: existing profile with tunnels + jump host, then a new serial draft.
typ 'secrets'; key ctrl+e;                 shot 15-editor-ssh 1.0
key Escape; sleep 0.3; key ctrl+u
key ctrl+shift+n;                          shot 16-editor-serial 0.8
key Escape; sleep 0.3; key Escape; sleep 0.3; key Escape
# Recents/latency now populated.
key ctrl+shift+o;                          shot 17-manager-recents 1.0
key Escape; sleep 0.3
# Take the server down: live links drop, reconnect attempts fail with backoff.
pkill -P "$sshd_pid" || true; kill "$sshd_pid"; wait "$sshd_pid" 2>/dev/null || true
shot 18-reconnecting 2.5
shot 19-reconnect-backoff 3.0
/usr/sbin/sshd -D -e -f "$d/sshd_config" 2>> "$out/sshd.log" &
sshd_pid=$!
shot 20-reconnected 12
