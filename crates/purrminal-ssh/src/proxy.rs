//! Transports under the SSH connection: direct TCP, SOCKS5, HTTP CONNECT,
//! a `ProxyCommand`, plus the SOCKS5 *server* side used by dynamic port
//! forwarding.

use std::ffi::OsString;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};
use tokio::net::TcpStream;

/// Any byte stream russh can run over.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Io for T {}
pub type BoxedIo = Box<dyn Io>;

/// How to reach the SSH server (when there is no jump host).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Transport {
    #[default]
    Direct,
    /// SOCKS5 proxy (no auth; the target hostname is resolved by the proxy).
    Socks5 { host: String, port: u16 },
    /// HTTP proxy with `CONNECT host:port`.
    HttpConnect { host: String, port: u16 },
    /// Shell command whose stdin/stdout is the connection; `%h`, `%p`, `%%`
    /// expand like OpenSSH's ProxyCommand.
    Command(String),
}

pub(crate) async fn tcp(host: &str, port: u16) -> io::Result<TcpStream> {
    let s = TcpStream::connect((host, port)).await?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

pub(crate) async fn open(
    t: &Transport,
    host: &str,
    port: u16,
    excluded_env: &[OsString],
) -> io::Result<BoxedIo> {
    Ok(match t {
        Transport::Direct => Box::new(tcp(host, port).await?),
        Transport::Socks5 { host: ph, port: pp } => {
            let mut s = tcp(ph, *pp).await?;
            socks5_connect(&mut s, host, port).await?;
            Box::new(s)
        }
        Transport::HttpConnect { host: ph, port: pp } => {
            let s = tcp(ph, *pp).await?;
            Box::new(http_connect(s, host, port).await?)
        }
        Transport::Command(cmd) => Box::new(proxy_command(cmd, host, port, excluded_env)?),
    })
}

fn proto_err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, msg.into())
}

/// Client side of SOCKS5 CONNECT (RFC 1928), no authentication.
pub async fn socks5_connect<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    host: &str,
    port: u16,
) -> io::Result<()> {
    s.write_all(&[5, 1, 0]).await?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await?;
    if r != [5, 0] {
        return Err(proto_err(
            "SOCKS5 proxy requires unsupported authentication",
        ));
    }
    let mut req = vec![5, 1, 0];
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => {
            req.push(1);
            req.extend(a.octets());
        }
        Ok(std::net::IpAddr::V6(a)) => {
            req.push(4);
            req.extend(a.octets());
        }
        Err(_) => {
            let h = host.as_bytes();
            if h.len() > 255 {
                return Err(proto_err("hostname too long for SOCKS5"));
            }
            req.push(3);
            req.push(h.len() as u8);
            req.extend(h);
        }
    }
    req.extend(port.to_be_bytes());
    s.write_all(&req).await?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[1] != 0 {
        return Err(proto_err(format!(
            "SOCKS5 connect to {host}:{port} failed (reply {})",
            head[1]
        )));
    }
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => s.read_u8().await? as usize,
        _ => return Err(proto_err("bad SOCKS5 reply")),
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await?;
    Ok(())
}

/// Sends `CONNECT`; on `2xx` returns the stream (with any bytes the proxy
/// sent after the header still buffered).
pub async fn http_connect(s: TcpStream, host: &str, port: u16) -> io::Result<BufReader<TcpStream>> {
    let mut s = BufReader::new(s);
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    s.get_mut()
        .write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await?;
    let mut status = String::new();
    s.read_line(&mut status).await?;
    let code = status.split_whitespace().nth(1).unwrap_or("");
    if !code.starts_with('2') {
        return Err(proto_err(format!(
            "HTTP proxy refused CONNECT: {}",
            status.trim()
        )));
    }
    loop {
        let mut line = String::new();
        if s.read_line(&mut line).await? == 0 {
            return Err(proto_err("HTTP proxy closed during CONNECT"));
        }
        if line == "\r\n" || line == "\n" {
            return Ok(s);
        }
    }
}

/// OpenSSH-style `%h` / `%p` / `%%` expansion.
pub fn expand_proxy_command(cmd: &str, host: &str, port: u16) -> String {
    let mut out = String::new();
    let mut it = cmd.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('h') => out.push_str(host),
            Some('p') => out.push_str(&port.to_string()),
            Some('%') => out.push('%'),
            Some(o) => {
                out.push('%');
                out.push(o);
            }
            None => out.push('%'),
        }
    }
    out
}

/// A child process's stdout+stdin as one stream; the child is killed on drop.
pub struct CommandStream {
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stdin: tokio::process::ChildStdin,
}

fn proxy_command(
    cmd: &str,
    host: &str,
    port: u16,
    excluded_env: &[OsString],
) -> io::Result<CommandStream> {
    let line = expand_proxy_command(cmd, host, port);
    #[cfg(unix)]
    let mut c = {
        let mut c = tokio::process::Command::new("/bin/sh");
        c.arg("-c").arg(&line);
        c
    };
    #[cfg(windows)]
    let mut c = {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(&line);
        c
    };
    for key in excluded_env {
        c.env_remove(key);
    }
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("proxy command {line:?}: {e}")))?;
    let stdout = child.stdout.take().expect("piped");
    let stdin = child.stdin.take().expect("piped");
    Ok(CommandStream {
        child,
        stdout,
        stdin,
    })
}

impl Drop for CommandStream {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl AsyncRead for CommandStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for CommandStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stdin).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stdin).poll_shutdown(cx)
    }
}

/// Server side of a SOCKS5 (no auth, CONNECT only) or SOCKS4/4a handshake.
/// Returns the requested target; the caller then calls
/// [`socks_reply`] with the outcome.
pub async fn socks_accept<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
) -> io::Result<(String, u16, SocksVersion)> {
    let ver = s.read_u8().await?;
    match ver {
        5 => {
            let n = s.read_u8().await? as usize;
            let mut methods = vec![0u8; n];
            s.read_exact(&mut methods).await?;
            if !methods.contains(&0) {
                s.write_all(&[5, 0xFF]).await?;
                return Err(proto_err("SOCKS5 client offers no usable auth method"));
            }
            s.write_all(&[5, 0]).await?;
            let mut head = [0u8; 4];
            s.read_exact(&mut head).await?;
            if head[1] != 1 {
                s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                return Err(proto_err("only SOCKS5 CONNECT is supported"));
            }
            let host = match head[3] {
                1 => {
                    let mut a = [0u8; 4];
                    s.read_exact(&mut a).await?;
                    std::net::Ipv4Addr::from(a).to_string()
                }
                4 => {
                    let mut a = [0u8; 16];
                    s.read_exact(&mut a).await?;
                    std::net::Ipv6Addr::from(a).to_string()
                }
                3 => {
                    let n = s.read_u8().await? as usize;
                    let mut h = vec![0u8; n];
                    s.read_exact(&mut h).await?;
                    String::from_utf8(h).map_err(|_| proto_err("bad hostname"))?
                }
                _ => return Err(proto_err("bad SOCKS5 address type")),
            };
            let port = s.read_u16().await?;
            Ok((host, port, SocksVersion::V5))
        }
        4 => {
            let cmd = s.read_u8().await?;
            let port = s.read_u16().await?;
            let mut ip = [0u8; 4];
            s.read_exact(&mut ip).await?;
            read_cstr(s).await?; // user id
            if cmd != 1 {
                s.write_all(&[0, 91, 0, 0, 0, 0, 0, 0]).await?;
                return Err(proto_err("only SOCKS4 CONNECT is supported"));
            }
            let host = if ip[..3] == [0, 0, 0] && ip[3] != 0 {
                read_cstr(s).await? // SOCKS4a
            } else {
                std::net::Ipv4Addr::from(ip).to_string()
            };
            Ok((host, port, SocksVersion::V4))
        }
        v => Err(proto_err(format!("unknown SOCKS version {v}"))),
    }
}

async fn read_cstr<S: AsyncRead + Unpin>(s: &mut S) -> io::Result<String> {
    let mut v = vec![];
    loop {
        match s.read_u8().await? {
            0 => break,
            b if v.len() < 1024 => v.push(b),
            _ => return Err(proto_err("SOCKS4 field too long")),
        }
    }
    String::from_utf8(v).map_err(|_| proto_err("bad SOCKS4 string"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocksVersion {
    V4,
    V5,
}

pub async fn socks_reply<S: AsyncWrite + Unpin>(
    s: &mut S,
    v: SocksVersion,
    ok: bool,
) -> io::Result<()> {
    match v {
        SocksVersion::V5 => {
            s.write_all(&[5, if ok { 0 } else { 5 }, 0, 1, 0, 0, 0, 0, 0, 0])
                .await
        }
        SocksVersion::V4 => {
            s.write_all(&[0, if ok { 90 } else { 91 }, 0, 0, 0, 0, 0, 0])
                .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn proxy_command_env_fixture() {
        const RUN_FIXTURE: &str = "PURRMINAL_PROXY_TEST_CHILD";
        const EXCLUDE: &str = "PURRMINAL_PROXY_TEST_APP_ONLY";
        const KEEP: &str = "PURRMINAL_PROXY_TEST_NORMAL";
        if std::env::var_os(RUN_FIXTURE).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "proxy::tests::proxy_command_env_fixture"])
                .env(RUN_FIXTURE, "1")
                .env(EXCLUDE, "test-only-placeholder")
                .env(KEEP, "ordinary")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert!(std::env::var_os(EXCLUDE).is_some());
        crate::runtime().block_on(async {
            // An isolated local process, no SSH handshake or real user settings.
            let line = r#"test -z "${PURRMINAL_PROXY_TEST_APP_ONLY+x}" &&
                test "$PURRMINAL_PROXY_TEST_NORMAL" = ordinary && printf 'OK'"#;
            let mut helper = proxy_command(line, "fixture.invalid", 22, &[OsString::from(EXCLUDE)])
                .unwrap();
            let mut output = Vec::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                helper.read_to_end(&mut output),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(output, b"OK");
        });
    }

    #[test]
    fn expands_proxy_command() {
        assert_eq!(
            expand_proxy_command("nc %h %p %% %x", "h", 22),
            "nc h 22 % %x"
        );
    }

    #[tokio::test]
    async fn socks5_client_and_server_agree() {
        for host in ["example.com", "10.1.2.3", "::1"] {
            let (mut a, mut b) = tokio::io::duplex(1024);
            let server = tokio::spawn(async move {
                let r = socks_accept(&mut b).await.unwrap();
                socks_reply(&mut b, r.2, true).await.unwrap();
                r
            });
            socks5_connect(&mut a, host, 8022).await.unwrap();
            let (h, p, v) = server.await.unwrap();
            assert_eq!((h.as_str(), p, v), (host, 8022, SocksVersion::V5));
        }
    }

    #[tokio::test]
    async fn socks4a_server() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&[4, 1, 0, 80, 0, 0, 0, 1, b'u', 0, b'h', b'o', b's', b't', 0])
            .await
            .unwrap();
        let (h, p, v) = socks_accept(&mut b).await.unwrap();
        assert_eq!((h.as_str(), p, v), ("host", 80, SocksVersion::V4));
    }
}
