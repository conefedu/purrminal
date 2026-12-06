#!/usr/bin/env bash
# Verifies purrminal-ssh password + keyboard-interactive auth against a real,
# root-run OpenSSH server. Needs sudo. Creates a throwaway user with a
# random password and a temporary sshd on 127.0.0.1:<high port>, runs the
# ignored tests in crates/purrminal-ssh/tests/openssh_password.rs, then removes
# the user, the sshd process and every generated file. Nothing is committed.
set -euo pipefail
cd "$(dirname "$0")/.."
USER_NAME="purrminalsshtest$RANDOM"
PASS="$(head -c 18 /dev/urandom | base64 | tr -d '/+=')"
PORT=$(( 40000 + RANDOM % 20000 ))
TMP="$(mktemp -d /tmp/purrminal-ssh-pw.XXXXXX)"
SSHD_PID=""
cleanup() {
  [ -n "$SSHD_PID" ] && sudo kill "$SSHD_PID" 2>/dev/null || true
  sudo userdel -r "$USER_NAME" 2>/dev/null || true
  sudo rm -rf "$TMP"
}
trap cleanup EXIT

sudo useradd -m -s /bin/sh "$USER_NAME"
echo "$USER_NAME:$PASS" | sudo chpasswd
ssh-keygen -q -t ed25519 -N '' -f "$TMP/host_ed25519"
sudo mkdir -p /run/sshd
cat > "$TMP/sshd_config" <<CONF
Port $PORT
ListenAddress 127.0.0.1
HostKey $TMP/host_ed25519
PidFile $TMP/sshd.pid
AllowUsers $USER_NAME
UsePAM yes
PasswordAuthentication yes
KbdInteractiveAuthentication yes
PubkeyAuthentication no
PermitRootLogin no
X11Forwarding no
AllowTcpForwarding no
PrintMotd no
LogLevel ERROR
CONF
sudo chown root:root "$TMP/host_ed25519"
sudo /usr/sbin/sshd -D -e -f "$TMP/sshd_config" &
SSHD_PID=$!
for _ in $(seq 100); do (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null && break; sleep 0.1; done
echo "[127.0.0.1]:$PORT $(cut -d' ' -f1,2 "$TMP/host_ed25519.pub")" > "$TMP/known_hosts"

PURRMINAL_SSH_PW_PORT=$PORT PURRMINAL_SSH_PW_USER=$USER_NAME PURRMINAL_SSH_PW_PASS=$PASS \
PURRMINAL_SSH_PW_KNOWN_HOSTS=$TMP/known_hosts \
  nice -n 10 cargo test -p purrminal-ssh --test openssh_password -- --ignored --test-threads=1
