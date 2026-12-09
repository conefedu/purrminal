//! Throwaway OpenSSH server for integration tests.
//!
//! Everything (host key, user keys, authorized_keys, sshd_config, agent
//! socket) is generated in a temp dir at test time and deleted afterwards.
//! sshd runs unprivileged as the current user on 127.0.0.1:<random port>,
//! so only public-key/agent auth can be exercised here; password auth is
//! covered by the in-process russh server test and `tools/ssh-password-check.sh`.
#![allow(dead_code)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const SSHD: &str = "/usr/sbin/sshd";

pub struct TestSshd {
    pub dir: tempfile::TempDir,
    pub port: u16,
    pub user: String,
    pub user_key: PathBuf,
    pub enc_key: PathBuf,
    pub enc_pass: String,
    pub host_pub: PathBuf,
    child: Child,
}

pub fn available() -> bool {
    Path::new(SSHD).exists() && which("ssh-keygen")
}

fn which(bin: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {bin}"))
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn keygen(path: &Path, kind: &str, pass: &str) {
    let st = Command::new("ssh-keygen")
        .args(["-q", "-t", kind, "-N", pass, "-C", "purrminal-ssh-test", "-f"])
        .arg(path)
        .status()
        .unwrap();
    assert!(st.success());
}

/// Keep the *client* port of an established loopback pair occupied. It has
/// no listener for a fresh connection. A bound-only socket is not equivalent:
/// Darwin can silently drop packets matching a socket in the CLOSED state.
pub struct RefusedPort {
    addr: std::net::SocketAddr,
    _client: socket2::Socket,
    _peer: std::net::TcpStream,
}

impl RefusedPort {
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Observe a real OS refusal while the guard is live. Give the TCP stack
    /// the same budget as the tested SSH connection: a short fixture deadline
    /// can expire before Winsock reports the negative connect result.
    pub fn assert_refused_within(&self, timeout: Duration) {
        let error = std::net::TcpStream::connect_timeout(&self.addr, timeout)
            .expect_err("client port was listening");
        assert!(
            error.raw_os_error().is_some(),
            "no OS refusal within {timeout:?}: {error}"
        );
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused,
            "{error:?}"
        );
    }
}

pub fn reserved_refused_port() -> RefusedPort {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::net::{Ipv4Addr, SocketAddrV4};

    let any = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let listener = TcpListener::bind(any).unwrap();
    let client = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    client.bind(&SockAddr::from(any)).unwrap();
    let setup_timeout = Duration::from_secs(2);
    client
        .connect_timeout(&listener.local_addr().unwrap().into(), setup_timeout)
        .unwrap();
    let (peer, addr) = listener.accept().unwrap();
    assert_eq!(Some(addr), client.local_addr().unwrap().as_socket());

    RefusedPort {
        addr,
        _client: client,
        _peer: peer,
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl TestSshd {
    pub fn start() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("purrminal-ssh-test")
            .tempdir()
            .unwrap();
        let d = dir.path();
        let host_key = d.join("host_ed25519");
        let user_key = d.join("user_ed25519");
        let enc_key = d.join("user_rsa_enc");
        let enc_pass = "correct horse battery".to_string();
        keygen(&host_key, "ed25519", "");
        keygen(&user_key, "ed25519", "");
        keygen(&enc_key, "rsa", &enc_pass);
        let mut auth = std::fs::read_to_string(user_key.with_extension("pub")).unwrap();
        auth += &std::fs::read_to_string(d.join("user_rsa_enc.pub")).unwrap();
        std::fs::write(d.join("authorized_keys"), auth).unwrap();
        let user = std::env::var("USER")
            .ok()
            .or_else(|| String::from_utf8(Command::new("id").arg("-un").output().ok()?.stdout).ok())
            .unwrap()
            .trim()
            .to_string();
        let port = free_port();
        let conf = d.join("sshd_config");
        std::fs::write(
            &conf,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {hk}\nPidFile {d}/sshd.pid\n\
                 AuthorizedKeysFile {d}/authorized_keys\nStrictModes no\nUsePAM no\n\
                 PasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication yes\n\
                 AllowAgentForwarding yes\nAllowTcpForwarding yes\nX11Forwarding no\nPrintMotd no\n\
                 AcceptEnv PURRMINAL_*\nSubsystem sftp internal-sftp\nLogLevel ERROR\nBanner {d}/banner\n",
                hk = host_key.display(),
                d = d.display()
            ),
        )
        .unwrap();
        std::fs::write(d.join("banner"), "purrminal-ssh test server\n").unwrap();
        let child = Command::new(SSHD)
            .args(["-D", "-e", "-f"])
            .arg(&conf)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn sshd");
        let deadline = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < deadline, "sshd did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            port,
            user,
            user_key,
            enc_key,
            enc_pass,
            host_pub: host_key.with_extension("pub"),
            dir,
            child,
        }
    }

    /// A known_hosts line for this server, as OpenSSH would write it.
    pub fn known_hosts_line(&self) -> String {
        let pubkey = std::fs::read_to_string(&self.host_pub).unwrap();
        let mut parts = pubkey.split_whitespace();
        format!(
            "[127.0.0.1]:{} {} {}\n",
            self.port,
            parts.next().unwrap(),
            parts.next().unwrap()
        )
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

impl Drop for TestSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A private ssh-agent holding `key`; killed on drop.
pub struct TestAgent {
    pub socket: PathBuf,
    pid: u32,
}

impl TestAgent {
    pub fn start(dir: &Path, key: &Path) -> Self {
        let socket = dir.join("agent.sock");
        let out = Command::new("ssh-agent")
            .arg("-a")
            .arg(&socket)
            .arg("-s")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let pid: u32 = text
            .split(';')
            .find_map(|p| p.trim().strip_prefix("SSH_AGENT_PID="))
            .and_then(|p| p.parse().ok())
            .expect("agent pid");
        let st = Command::new("ssh-add")
            .env("SSH_AUTH_SOCK", &socket)
            .arg("-q")
            .arg(key)
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        Self { socket, pid }
    }
}

impl Drop for TestAgent {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.pid.to_string()).status();
    }
}

/// Reads from `r` until `needle` shows up (or panics after `secs`).
pub fn read_until(r: &mut purrminal_ssh::SshReader, needle: &str, secs: u64) -> String {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut acc = Vec::new();
    loop {
        if let Some(chunk) = r.try_recv() {
            acc.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&acc).contains(needle) {
                return String::from_utf8_lossy(&acc).into_owned();
            }
            continue;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {needle:?}; got {:?}",
            String::from_utf8_lossy(&acc)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
