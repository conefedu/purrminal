//! End-to-end checks of the remote workflow models against a throwaway
//! OpenSSH server (keys generated at runtime, deleted afterwards).
#[path = "../../purrminal-ssh/tests/common/mod.rs"]
mod common;

use common::*;
use purrminal_remote::flow::{classify, ConnectFlow, ErrorClass, FlowEvent, FlowState, HostKeyView, ReconnectPolicy, Secret};
use purrminal_remote::transfers::{Direction, TransferQueue, TransferState};
use purrminal_ssh::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;

macro_rules! require_sshd {
    () => {
        if !available() {
            eprintln!("skipping: {SSHD} or ssh-keygen not installed");
            return;
        }
    };
}

fn base(s: &TestSshd, unknown: UnknownHostAction) -> SshConfig {
    let mut c = SshConfig::new("127.0.0.1", s.port, s.user.clone());
    c.host_key_policy = HostKeyPolicy::KnownHosts { path: s.path("known_hosts"), unknown };
    c.auth = vec![AuthMethod::key_file(&s.user_key, None)];
    c.agent_socket = Some(s.path("no-agent.sock"));
    c.connect_timeout = Duration::from_secs(20);
    c
}

/// Drives the flow the way the UI does: progress steps and the host key
/// prompt come from the connection thread, the decision from "the user".
#[test]
fn flow_tracks_a_real_connection_with_host_key_prompt() {
    require_sshd!();
    let s = TestSshd::start();
    let flow = Arc::new(Mutex::new(ConnectFlow::new(&s.user, "127.0.0.1", false, ReconnectPolicy::default())));
    flow.lock().unwrap().handle(FlowEvent::Start { now: 0 });
    let f2 = flow.clone();
    let prompt: HostKeyPrompt = Arc::new(move |info: &HostKeyInfo| {
        let view = HostKeyView {
            host: info.host.clone(),
            port: info.port,
            algorithm: info.algorithm.clone(),
            fingerprint: info.fingerprint.clone(),
            changed_line: match info.status {
                HostKeyStatus::Changed { line } => Some(line),
                HostKeyStatus::Unknown => None,
            },
        };
        let mut f = f2.lock().unwrap();
        f.handle(FlowEvent::HostKeyPrompt(view));
        assert!(matches!(f.state, FlowState::VerifyHostKey { .. }));
        f.handle(FlowEvent::HostKeyDecision { accept: true, save: true });
        HostKeyDecision::AcceptAndSave
    });
    let mut cfg = base(&s, UnknownHostAction::Prompt(prompt));
    let f3 = flow.clone();
    let steps = Arc::new(Mutex::new(vec![]));
    let s2 = steps.clone();
    cfg.set_progress(Arc::new(move |step: ConnectStep| {
        s2.lock().unwrap().push(step.clone());
        f3.lock().unwrap().handle(FlowEvent::Step(step));
    }));
    let sess = connect_blocking(cfg).expect("connect");
    flow.lock().unwrap().handle(FlowEvent::Connected { now: 50 });
    let steps = steps.lock().unwrap().clone();
    assert!(matches!(steps.first(), Some(ConnectStep::Transport { .. })), "{steps:?}");
    assert!(steps.iter().any(|s| matches!(s, ConnectStep::Handshake { .. })));
    assert!(steps.iter().any(|s| matches!(s, ConnectStep::Authenticating { .. })));
    assert_eq!(steps.last(), Some(&ConnectStep::OpeningShell));
    assert!(matches!(flow.lock().unwrap().state, FlowState::Connected { .. }));
    // The key was saved: a second connection needs no prompt.
    let strict = base(&s, UnknownHostAction::Reject);
    connect_blocking(strict).expect("known host now");
    drop(sess);
}

#[test]
fn locked_key_routes_to_passphrase_prompt_then_connects() {
    require_sshd!();
    let s = TestSshd::start();
    let mut flow = ConnectFlow::new(&s.user, "127.0.0.1", false, ReconnectPolicy::default());
    flow.handle(FlowEvent::Start { now: 0 });
    let mut cfg = base(&s, UnknownHostAction::AcceptNew);
    cfg.auth = vec![AuthMethod::key_file(&s.enc_key, None)];
    let err = connect_blocking(cfg.clone()).err().expect("locked key must fail");
    let fe = classify(&err);
    assert_eq!(fe.class, ErrorClass::KeyLocked, "{err}");
    flow.handle(FlowEvent::Failed(fe));
    let FlowState::NeedSecret { secret: Secret::Passphrase { key_path }, .. } = flow.state.clone() else { panic!("{:?}", flow.state) };
    assert_eq!(key_path, s.enc_key.display().to_string());
    // Wrong passphrase stays in the prompt with an error.
    flow.handle(FlowEvent::SecretSubmitted { now: 1 });
    cfg.auth = vec![AuthMethod::key_file(&s.enc_key, Some("nope".into()))];
    let err = connect_blocking(cfg.clone()).err().expect("wrong passphrase");
    flow.handle(FlowEvent::Failed(classify(&err)));
    let FlowState::NeedSecret { error, .. } = &flow.state else { panic!("{:?} after {err}", flow.state) };
    assert_eq!(error.as_deref(), Some("Wrong passphrase. Try again."));
    flow.handle(FlowEvent::SecretSubmitted { now: 2 });
    cfg.auth = vec![AuthMethod::key_file(&s.enc_key, Some(s.enc_pass.clone()))];
    connect_blocking(cfg).expect("right passphrase");
    flow.handle(FlowEvent::Connected { now: 3 });
    assert!(matches!(flow.state, FlowState::Connected { .. }));
}

#[test]
fn refused_port_is_a_network_error() {
    let endpoint = reserved_refused_port();
    let mut c = SshConfig::new("127.0.0.1", endpoint.port(), "nobody");
    endpoint.assert_refused_within(c.connect_timeout);
    c.host_key_policy = HostKeyPolicy::AcceptAny;
    let fe = classify(&connect_blocking(c).err().unwrap());
    assert_eq!((fe.class, fe.title.as_str()), (ErrorClass::Network, "Connection refused"));
    assert!(fe.transient());
}

#[test]
fn sftp_browse_upload_download_with_progress_rows() {
    require_sshd!();
    let s = TestSshd::start();
    let sess = connect_blocking(base(&s, UnknownHostAction::AcceptNew)).expect("connect");
    let ctl = sess.control();
    let sftp = block_on(async move { purrminal_sftp::Sftp::open(&ctl).await }).expect("sftp subsystem");
    let local_dir = tempfile::tempdir().unwrap();
    let src = local_dir.path().join("payload.bin");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let remote_dir = s.path("remote");
    std::fs::create_dir_all(&remote_dir).unwrap();
    let remote = format!("{}/payload.bin", remote_dir.display());

    let queue = Arc::new(Mutex::new(TransferQueue::default()));
    let id = queue.lock().unwrap().push(Direction::Upload, src.clone(), remote.clone());
    let t0 = std::time::Instant::now();
    let (q, sf, r, l) = (queue.clone(), sftp.clone(), remote.clone(), src.clone());
    let res = block_on(async move {
        sf.upload(&l, &r, move |p| {
            q.lock().unwrap().progress(id, t0.elapsed().as_millis() as u64, &p.path, p.transferred, p.total, p.files_done);
            true
        })
        .await
    });
    queue.lock().unwrap().finish(id, t0.elapsed().as_millis() as u64, res.map_err(|e| e.to_string()));
    let t = queue.lock().unwrap().get(id).unwrap().clone();
    assert!(matches!(t.state, TransferState::Done { .. }), "{:?}", t.state);
    assert_eq!((t.transferred, t.total), (300_000, 300_000));
    assert_eq!(std::fs::read(&remote).unwrap(), data);

    let (sf, d) = (sftp.clone(), remote_dir.display().to_string());
    let list = block_on(async move { sf.list(&d).await }).unwrap();
    assert_eq!(list.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["payload.bin"]);
    assert_eq!(list[0].size, 300_000);

    let back = local_dir.path().join("back.bin");
    let did = queue.lock().unwrap().push(Direction::Download, back.clone(), remote.clone());
    let (q, sf, r, l) = (queue.clone(), sftp.clone(), remote.clone(), back.clone());
    let res = block_on(async move {
        sf.download(&r, &l, move |p| {
            q.lock().unwrap().progress(did, 1, &p.path, p.transferred, p.total, p.files_done);
            true
        })
        .await
    });
    queue.lock().unwrap().finish(did, 2, res.map_err(|e| e.to_string()));
    assert_eq!(std::fs::read(&back).unwrap(), data);

    // Cancelling mid-transfer leaves a Cancelled row and no partial file.
    let cid = queue.lock().unwrap().push(Direction::Download, local_dir.path().join("c.bin"), remote.clone());
    let (sf, r, l) = (sftp.clone(), remote.clone(), local_dir.path().join("c.bin"));
    let res = block_on(async move { sf.download(&r, &l, |p| p.transferred == 0).await });
    queue.lock().unwrap().finish(cid, 3, res.map_err(|e| e.to_string()));
    assert_eq!(queue.lock().unwrap().get(cid).unwrap().state, TransferState::Cancelled);
    assert!(!local_dir.path().join("c.bin").exists());
}

/// The SFTP panel's file operations against a real server: mkdir, rename
/// (with the panel's name validation), chmod through the permissions model,
/// preview via a bounded read, and recursive delete.
#[test]
fn sftp_file_operations_for_the_panel() {
    require_sshd!();
    let s = TestSshd::start();
    let sess = connect_blocking(base(&s, UnknownHostAction::AcceptNew)).expect("connect");
    let ctl = sess.control();
    let sftp = block_on(async move { purrminal_sftp::Sftp::open(&ctl).await }).expect("sftp subsystem");
    check_panel_file_operations(&s, sftp);
}

#[test]
fn sftp_file_operations_without_requesting_a_terminal() {
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    check_panel_file_operations(&server, sftp);
}

fn check_panel_file_operations(s: &TestSshd, sftp: purrminal_sftp::Sftp) {
    use purrminal_remote::fileops::{classify, validate_name, ModeBits, NameError, Preview, PREVIEW_BYTES};
    let root = s.path("ops");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.display().to_string();
    // mkdir
    let d = format!("{root}/logs");
    let d2 = d.clone();
    { let sf = sftp.clone(); block_on(async move { sf.mkdir(&d2).await }).unwrap(); }
    assert!(std::path::Path::new(&d).is_dir());
    // a text file and a binary file
    std::fs::write(format!("{d}/app.log"), "boot ok\nlistening on :8080\n").unwrap();
    std::fs::write(format!("{d}/core.bin"), [0u8, 159, 146, 150, 1, 2, 3]).unwrap();
    // rename with validation
    let (sf, dd) = (sftp.clone(), d.clone());
    let names: Vec<String> = block_on(async move { sf.list(&dd).await }).unwrap().into_iter().map(|e| e.name).collect();
    let siblings: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(validate_name("core.bin", &siblings, Some("app.log")), Err(NameError::Exists));
    assert_eq!(validate_name("a/b", &siblings, Some("app.log")), Err(NameError::Slash));
    assert_eq!(validate_name("server.log", &siblings, Some("app.log")), Ok("server.log".into()));
    let (from, to) = (format!("{d}/app.log"), format!("{d}/server.log"));
    { let sf = sftp.clone(); block_on(async move { sf.rename(&from, &to).await }).unwrap(); }
    assert!(std::path::Path::new(&format!("{d}/server.log")).exists());
    // chmod 640 via the grid model
    let mut bits = ModeBits(0o644);
    bits.toggle(1, 1); // group write on: 664
    assert_eq!(bits.octal(), "664");
    bits.toggle(1, 1); // and off again: 644
    bits.toggle(2, 0); // others read off: 640
    assert_eq!(bits.octal(), "640");
    let (sf, p) = (sftp.clone(), format!("{d}/server.log"));
    let attrs = block_on(async move {
        sf.chmod(&p, bits.0).await?;
        sf.stat(&p).await
    }).expect("read back the server's attributes after chmod");
    assert_eq!(attrs.mode & 0o777, 0o640);
    // preview: text and binary
    let (sf, p) = (sftp.clone(), format!("{d}/server.log"));
    let head = block_on(async move { sf.read_head(&p, PREVIEW_BYTES).await }).unwrap();
    match classify(&head, head.len() as u64) {
        Preview::Text { lines, truncated } => {
            assert_eq!(lines, vec!["boot ok".to_string(), "listening on :8080".to_string()]);
            assert!(!truncated);
        }
        other => panic!("{other:?}"),
    }
    let (sf, p) = (sftp.clone(), format!("{d}/core.bin"));
    let head = block_on(async move { sf.read_head(&p, 4).await }).unwrap();
    assert_eq!(head.len(), 4, "read_head honours the byte cap");
    assert!(matches!(classify(&head, 7), Preview::Binary { .. }));
    // recursive delete
    let dd = d.clone();
    { let sf = sftp.clone(); block_on(async move { sf.delete(&dd).await }).unwrap(); }
    assert!(!std::path::Path::new(&d).exists());
}

// SFTP opens its own subsystem channel. Cover hosts used for file operations
// without asking for a terminal; the earlier PTY-based panel tests stay intact.
fn file_transfer_session(s: &TestSshd) -> (purrminal_ssh::SshSession, purrminal_sftp::Sftp) {
    let mut cfg = base(s, UnknownHostAction::AcceptNew);
    cfg.pty = false;
    let session = connect_blocking(cfg).expect("non-PTY SSH session");
    let control = session.control();
    let sftp = block_on(async move { purrminal_sftp::Sftp::open(&control).await }).unwrap();
    (session, sftp)
}

// Simulate a cancellation requested after the final data callback has already
// returned, while the copy is finishing. The final publication checkpoint must
// still be able to veto the rename, including for empty files.
fn check_cancel_before_publication(sftp: &purrminal_sftp::Sftp, server: &TestSshd, direction: Direction) {
    let local = tempfile::tempdir().unwrap();
    let remote = server.path("late-cancel");
    std::fs::create_dir(&remote).unwrap();
    let (src, dst) = match direction {
        Direction::Upload => (local.path().join("src"), remote.join("dst")),
        Direction::Download => (remote.join("src"), local.path().join("dst")),
    };
    for payload in [b"new contents".as_slice(), b"".as_slice()] {
        std::fs::write(&src, payload).unwrap();
        for prior_file in [true, false] {
            if prior_file {
                std::fs::write(&dst, b"original").unwrap();
            }
            let (sf, src, to) = (sftp.clone(), src.clone(), dst.clone());
            let result = block_on(async move {
                let mut reached_total = false;
                let on_progress = |p: &purrminal_sftp::Progress| {
                    let keep_going = !reached_total;
                    reached_total = p.transferred == payload.len() as u64;
                    keep_going
                };
                match direction {
                    Direction::Upload => sf.upload(&src, to.to_str().unwrap(), on_progress).await,
                    Direction::Download => sf.download(src.to_str().unwrap(), &to, on_progress).await,
                }
            });
            if prior_file {
                assert_eq!(std::fs::read(&dst).unwrap(), b"original",
                    "{direction:?} replaced the previous file despite cancellation: {result:?}");
                std::fs::remove_file(&dst).unwrap();
            }
            assert!(matches!(result, Err(purrminal_sftp::SftpError::Cancelled)),
                "{direction:?} did not report cancellation after the final data callback: {result:?}");
            assert_eq!(std::fs::read_dir(dst.parent().unwrap()).unwrap().count(), 0,
                "{direction:?} left a destination or staging file");
        }
    }
}

#[test]
fn staged_sftp_upload_keeps_the_old_file_until_completion() {
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    check_cancel_before_publication(&sftp, &server, Direction::Upload);
    let source = server.path("source");
    let payload = vec![0xa7; 104_397];
    std::fs::write(&source, &payload).unwrap();
    let dir = server.path("uploads");
    std::fs::create_dir(&dir).unwrap();
    let dest = dir.join("report");
    std::fs::write(&dest, b"original").unwrap();
    for cancel in [true, false] {
        let (sf, src, path) = (sftp.clone(), source.clone(), dest.clone());
        let (result, observed_old, reached_chunk) = block_on(async move {
            let mut old = true;
            let mut chunk = false;
            let result = sf.upload(&src, path.to_str().unwrap(), |progress| {
                old &= std::fs::read(&path).ok().as_deref() == Some(b"original");
                chunk |= progress.transferred > 0;
                !cancel || !chunk
            }).await;
            (result, old, chunk)
        });
        assert!(reached_chunk, "the transfer should exercise a real write");
        if cancel {
            assert!(matches!(result, Err(purrminal_sftp::SftpError::Cancelled)));
            assert_eq!(std::fs::read(&dest).ok().as_deref(), Some(b"original".as_slice()));
        } else {
            assert_eq!(result.unwrap(), payload.len() as u64);
            assert_eq!(std::fs::read(&dest).unwrap(), payload);
        }
        assert!(observed_old, "partial bytes became visible at the destination");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "upload staging file leaked");
    }
    // A failed publication never removes a directory or its contents.
    let blocked = dir.join("folder");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("keep"), b"keep").unwrap();
    let (sf, src, p) = (sftp, source, blocked.clone());
    assert!(block_on(async move { sf.upload(&src, p.to_str().unwrap(), |_| true).await }).is_err());
    assert_eq!(std::fs::read(blocked.join("keep")).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
}

#[test]
fn staged_sftp_download_does_not_use_someone_elses_partial_file() {
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    check_cancel_before_publication(&sftp, &server, Direction::Download);
    let src = server.path("source");
    let payload = vec![0x5a; 106_019];
    std::fs::write(&src, &payload).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("report");
    let unrelated = dir.path().join(".report.part");
    std::fs::write(&dest, b"original").unwrap();
    std::fs::write(&unrelated, b"owned by another transfer").unwrap();
    for cancel in [true, false] {
        let (sf, path, to) = (sftp.clone(), src.clone(), dest.clone());
        let result = block_on(async move {
            sf.download(path.to_str().unwrap(), &to, |p| !cancel || p.transferred == 0).await
        });
        if cancel {
            assert!(matches!(result, Err(purrminal_sftp::SftpError::Cancelled)));
            assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        } else {
            assert_eq!(result.unwrap(), payload.len() as u64);
            assert_eq!(std::fs::read(&dest).unwrap(), payload);
        }
        assert_eq!(std::fs::read(&unrelated).ok().as_deref(), Some(b"owned by another transfer".as_slice()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
    let blocked = dir.path().join("folder");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("keep"), b"keep").unwrap();
    assert!(block_on(async move { sftp.download(src.to_str().unwrap(), &blocked, |_| true).await }).is_err());
    assert_eq!(std::fs::read(dir.path().join("folder/keep")).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
}

fn check_changing_sftp_source(direction: Direction) {
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    let local = tempfile::tempdir().unwrap();
    let remote = server.path("transfer");
    std::fs::create_dir(&remote).unwrap();
    let (source, destination) = match direction {
        Direction::Upload => (local.path().join("source"), remote.join("destination")),
        Direction::Download => (remote.join("source"), local.path().join("destination")),
    };
    for (before, after) in [(100_000, 71), (9, 150_000), (0, 1), (0, 0)] {
        std::fs::write(&source, vec![0x42; before]).unwrap();
        std::fs::write(&destination, b"keep my prior file").unwrap();
        let (sf, src, dst) = (sftp.clone(), source.clone(), destination.clone());
        let (result, started) = block_on(async move {
            let mut started = false;
            let on_progress = |p: &purrminal_sftp::Progress| {
                if !started {
                    assert_eq!((p.transferred, p.total), (0, before as u64));
                    // The real source is already open and the transfer size
                    // is known. Change it before its first read, without races.
                    std::fs::OpenOptions::new().write(true).open(&src).unwrap()
                        .set_len(after).unwrap();
                    started = true;
                } else {
                    assert!(p.transferred <= p.total, "reported progress beyond announced size");
                }
                true
            };
            let result = match direction {
                Direction::Upload => sf.upload(&src, dst.to_str().unwrap(), on_progress).await,
                Direction::Download => sf.download(src.to_str().unwrap(), &dst, on_progress).await,
            };
            (result, started)
        });
        assert!(started, "must run the real transfer");
        if before == 0 && after == 0 {
            assert_eq!(result.unwrap(), 0, "a genuinely empty file must still succeed");
            assert!(std::fs::read(&destination).unwrap().is_empty());
        } else {
            let Err(purrminal_sftp::SftpError::SourceSizeMismatch { expected, observed }) = result else {
                panic!("{direction:?} did not report a size change from {before} to {after}: {result:?}");
            };
            assert_eq!(expected, before as u64);
            if after < expected {
                assert_eq!(observed, after);
            } else {
                assert!(observed > expected && observed <= after);
            }
            assert_eq!(std::fs::read(&destination).unwrap(), b"keep my prior file");
        }
        assert_eq!(std::fs::read_dir(destination.parent().unwrap()).unwrap().count(), 1,
            "only the destination may remain after {direction:?}");
    }
}

#[test]
fn staged_sftp_upload_rejects_source_size_changes() {
    check_changing_sftp_source(Direction::Upload);
}

#[test]
fn staged_sftp_download_rejects_source_size_changes() {
    check_changing_sftp_source(Direction::Download);
}

fn check_recursive_sftp_directory_cancel(direction: Direction) {
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    let local = tempfile::tempdir().unwrap();
    let remote = server.path("tree");
    std::fs::create_dir(&remote).unwrap();
    let (source, destination) = match direction {
        Direction::Upload => (local.path().join("source"), remote.join("destination")),
        Direction::Download => (remote.join("source"), local.path().join("destination")),
    };
    for name in ["a-first", "b-stop/empty", "c-later"] {
        std::fs::create_dir_all(source.join(name)).unwrap();
    }
    let remote_path = match direction {
        Direction::Upload => &destination,
        Direction::Download => &source,
    };
    let run = |mut stop: Option<(std::path::PathBuf, usize, usize)>| {
        let (sf, src, dst) = (sftp.clone(), source.clone(), destination.clone());
        block_on(async move {
            let on_progress = |p: &purrminal_sftp::Progress| {
                if let Some((path, completed, allow)) = &mut stop {
                    if std::path::Path::new(&p.path) == path.as_path() {
                        assert_eq!((p.transferred, p.total, p.files_done), (0, 0, *completed));
                        if *allow == 0 {
                            return false;
                        }
                        *allow -= 1;
                    }
                }
                true
            };
            match direction {
                Direction::Upload => sf.upload(&src, dst.to_str().unwrap(), on_progress).await,
                Direction::Download => sf.download(src.to_str().unwrap(), &dst, on_progress).await,
            }
        })
    };

    // No regular files at all: previously the callback never ran and the
    // entire directory tree was created despite the cancellation request.
    for allow in [0, 1] {
        // Cancel at entry, or allow listing and cancel at the next checkpoint.
        let result = run(Some((remote_path.to_path_buf(), 0, allow)));
        assert!(matches!(result, Err(purrminal_sftp::SftpError::Cancelled)), "{direction:?}: {result:?}");
        assert!(!destination.exists(), "cancelled root must not be created");
    }

    std::fs::create_dir(&destination).unwrap();
    std::fs::write(destination.join("unrelated"), b"leave alone").unwrap();
    std::fs::write(source.join("a-first/payload"), b"first complete").unwrap();
    let result = run(Some((remote_path.join("b-stop"), 1, 0)));
    assert!(matches!(result, Err(purrminal_sftp::SftpError::Cancelled)), "{direction:?}: {result:?}");
    assert_eq!(std::fs::read(destination.join("a-first/payload")).unwrap(), b"first complete");
    assert_eq!(std::fs::read(destination.join("unrelated")).unwrap(), b"leave alone");
    assert!(!destination.join("b-stop").exists(), "cancel before creating the current directory");
    assert!(!destination.join("c-later").exists(), "no later siblings after cancellation");

    // A normal transfer still creates every empty directory, counts only
    // file bytes and keeps a previously unrelated destination entry intact.
    assert_eq!(run(None).unwrap(), b"first complete".len() as u64);
    assert!(destination.join("b-stop/empty").is_dir());
    assert!(destination.join("c-later").is_dir());
    assert_eq!(std::fs::read(destination.join("unrelated")).unwrap(), b"leave alone");
}

#[test]
fn recursive_sftp_upload_honors_cancel_at_directories() {
    check_recursive_sftp_directory_cancel(Direction::Upload);
}

#[test]
fn recursive_sftp_download_honors_cancel_at_directories() {
    check_recursive_sftp_directory_cancel(Direction::Download);
}

fn check_sftp_directory_destination(direction: Direction) {
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    let local = tempfile::tempdir().unwrap();
    let remote = server.path("tree");
    std::fs::create_dir(&remote).unwrap();
    let (source, destination) = match direction {
        Direction::Upload => (local.path().join("source"), remote.join("destination")),
        Direction::Download => (remote.join("source"), local.path().join("destination")),
    };
    let run = || {
        let (sf, src, dst) = (sftp.clone(), source.clone(), destination.clone());
        block_on(async move {
            match direction {
                Direction::Upload => sf.upload(&src, dst.to_str().unwrap(), |_| true).await,
                Direction::Download => sf.download(src.to_str().unwrap(), &dst, |_| true).await,
            }
        })
    };

    // Empty source: no child operation can incidentally catch a collision.
    std::fs::create_dir(&source).unwrap();
    std::fs::write(&destination, b"old file").unwrap();
    let error = run().expect_err("cannot copy an empty directory onto a file");
    assert!(error.to_string().contains(destination.to_str().unwrap()), "{error}");
    assert_eq!(std::fs::read(&destination).unwrap(), b"old file");

    std::fs::rename(&destination, destination.with_file_name("saved")).unwrap();
    std::fs::create_dir(&destination).unwrap();
    for name in ["a-first", "b-blocked", "c-later"] {
        std::fs::create_dir(source.join(name)).unwrap();
    }
    std::fs::write(source.join("a-first/file"), b"completed").unwrap();
    let blocked = destination.join("b-blocked");
    std::fs::write(&blocked, b"keep").unwrap();
    let error = run().expect_err("must stop at the first directory/file collision");
    assert!(error.to_string().contains(blocked.to_str().unwrap()), "{error}");
    assert_eq!(std::fs::read(destination.join("a-first/file")).unwrap(), b"completed");
    assert_eq!(std::fs::read(&blocked).unwrap(), b"keep");
    assert!(!destination.join("c-later").exists());

    // Retry after moving the conflicting file: merge into real directories,
    // leave unrelated files alone, and create missing empty directories.
    std::fs::rename(&blocked, destination.join("unrelated")).unwrap();
    std::fs::create_dir(&blocked).unwrap();
    assert_eq!(run().unwrap(), b"completed".len() as u64);
    assert!(blocked.is_dir() && destination.join("c-later").is_dir());
    assert_eq!(std::fs::read(destination.join("unrelated")).unwrap(), b"keep");
}

#[test]
fn recursive_sftp_upload_requires_a_directory_destination() {
    check_sftp_directory_destination(Direction::Upload);
}

#[test]
fn recursive_sftp_download_requires_a_directory_destination() {
    check_sftp_directory_destination(Direction::Download);
}

// A Linux directory can contain distinct byte names that both become the
// same replacement character through lossy conversion. A literal U+FFFD,
// however, is a valid name and must remain uploadable.
#[cfg(target_os = "linux")]
#[test]
fn recursive_sftp_upload_rejects_unrepresentable_child_names_without_replacement() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    require_sshd!();
    let server = TestSshd::start();
    let (_session, sftp) = file_transfer_session(&server);
    let source = tempfile::tempdir().unwrap();
    let dest = server.path("uploads");
    std::fs::create_dir(&dest).unwrap();
    let alias = "report-\u{fffd}";
    std::fs::write(dest.join(alias), b"original").unwrap();
    let bad = [OsStr::from_bytes(b"report-\xfe"), OsStr::from_bytes(b"report-\xff")];
    for name in bad {
        std::fs::write(source.path().join(name), b"invalid name").unwrap();
    }
    std::fs::write(source.path().join("a-first"), b"first").unwrap();
    std::fs::write(source.path().join(alias), b"literal").unwrap();

    let upload = |target: &std::path::Path| {
        let (sf, src, dst) = (sftp.clone(), source.path().to_owned(), target.to_owned());
        block_on(async move { sf.upload(&src, dst.to_str().unwrap(), |_| true).await })
    };
    let result = upload(&dest);
    assert_eq!(std::fs::read(dest.join(alias)).unwrap(), b"original",
        "lossy conversion overwrote the pre-existing file; result: {result:?}");
    let error = result.unwrap_err().to_string();
    assert!(error.contains("UTF-8") && error.contains("rename"), "{error}");
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1, "no sibling or staging file created");
    let absent = server.path("absent");
    assert!(upload(&absent).is_err());
    assert!(!absent.exists(), "reject this directory's invalid names before creating it");

    // Rename the two invalid components, then verify every name and payload
    // on the actual server, including the valid literal replacement character.
    for (before, after) in bad.into_iter().zip(["日志", "résumé"]) {
        std::fs::rename(source.path().join(before), source.path().join(after)).unwrap();
    }
    assert_eq!(upload(&dest).unwrap(), (5 + 7 + 2 * 12) as u64);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 4);
    for (name, contents) in [("a-first", "first"), (alias, "literal"), ("日志", "invalid name"), ("résumé", "invalid name")] {
        assert_eq!(std::fs::read(dest.join(name)).unwrap(), contents.as_bytes());
    }
}
