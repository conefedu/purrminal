//! Transport for local authentication and listing. This does not enable agent forwarding.
use crate::SshError;
use russh::keys::agent::client::AgentClient;
use std::path::Path;

#[cfg(unix)]
pub(super) async fn connect(
    socket: Option<&Path>,
) -> Result<AgentClient<tokio::net::UnixStream>, SshError> {
    match socket {
        Some(path) => AgentClient::connect_uds(path).await,
        None => AgentClient::connect_env().await,
    }
    .map_err(|e| SshError::Agent(e.to_string()))
}

#[cfg(windows)]
pub(super) async fn connect(
    socket: Option<&Path>,
) -> Result<AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>, SshError> {
    let path = windows_pipe(socket, || std::env::var_os("SSH_AUTH_SOCK"))?;
    // russh retries indefinitely when a pipe is busy. Don't stall the
    // authentication chain or the background inventory if the agent is hung.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        AgentClient::connect_named_pipe(path.as_os_str()),
    )
    .await
    .map_err(|_| SshError::Agent("local agent pipe is busy".into()))?
    .map_err(|e| SshError::Agent(e.to_string()))
}

#[cfg(any(windows, test))]
fn windows_pipe(
    configured: Option<&Path>,
    environment: impl FnOnce() -> Option<std::ffi::OsString>,
) -> Result<std::path::PathBuf, SshError> {
    // Keep the existing selection policy: configured endpoint, otherwise the
    // process environment. Do not discover or contact any other agent.
    let path = configured
        .map(Path::to_path_buf)
        .or_else(|| environment().map(std::path::PathBuf::from))
        .ok_or_else(|| SshError::Agent("SSH_AUTH_SOCK is not set".into()))?;
    let bytes = path.as_os_str().as_encoded_bytes();
    let prefix = br"\\.\pipe\";
    let valid = bytes.len() > prefix.len()
        && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
        && {
            let name = &bytes[prefix.len()..];
            name != b"." && name != b".." && !name.iter().any(|b| matches!(b, 0 | b'/' | b'\\'))
        };
    if !valid {
        return Err(SshError::Agent(
            r"Windows agent endpoint must be a local \\.\pipe\name".into(),
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_pipe_selection_is_local_and_never_guesses_an_agent() {
        let custom = Path::new(r"\\.\PIPE\purrminal-demo");
        assert_eq!(
            windows_pipe(Some(custom), || panic!("unexpected fallback")).unwrap(),
            custom
        );
        let from_env = r"\\.\pipe\openssh-ssh-agent";
        assert_eq!(
            windows_pipe(None, || Some(from_env.into())).unwrap(),
            Path::new(from_env)
        );
        assert!(windows_pipe(None, || None).is_err());
        for value in [
            "",
            "agent",
            "/tmp/agent.sock",
            r"C:\agent",
            r"\\server\pipe\ssh",
            r"\\?\UNC\server\pipe\ssh",
            r"\\?\pipe\ssh",
            r"\\.\pipe\",
            r"\\.\pipe\..",
            r"\\.\pipe\..\other",
            r"\\.\pipe\/other",
            "\\\\.\\pipe\\name\0suffix",
        ] {
            assert!(
                windows_pipe(Some(Path::new(value)), || panic!("unexpected fallback")).is_err()
            );
            assert!(windows_pipe(None, || Some(value.into())).is_err());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_explicit_unix_socket_fails_without_contacting_another_agent() {
        let empty = tempfile::tempdir().unwrap();
        let missing = empty.path().join("missing-agent.sock");
        assert!(matches!(
            connect(Some(&missing)).await,
            Err(SshError::Agent(_))
        ));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn lists_empty_synthetic_windows_agent() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::windows::named_pipe::ServerOptions;

        let pipe = format!(r"\\.\pipe\purrminal-empty-agent-test-{}", std::process::id());
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&pipe)
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let serve = async {
                server.connect().await.unwrap();
                let mut request = [0; 5];
                server.read_exact(&mut request).await.unwrap();
                // SSH_AGENTC_REQUEST_IDENTITIES; respond with an empty identity list.
                assert_eq!(request, [0, 0, 0, 1, 11]);
                server
                    .write_all(&[0, 0, 0, 5, 12, 0, 0, 0, 0])
                    .await
                    .unwrap();
            };
            let list = super::super::agent_keys(Some(Path::new(&pipe)));
            let (_, keys) = tokio::join!(serve, list);
            assert!(keys.unwrap().is_empty());
        })
        .await
        .expect("synthetic local agent timed out");
    }
}
