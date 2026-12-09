//! Native release check, not a cached-size or host-terminal check. The child
//! sees only query tags; it must read the dimensions from its own terminal.
use super::*;

const READY: &str = "PTY-SIZE-READY";

#[cfg(unix)]
fn probe() -> LaunchSpec {
    LaunchSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), r#"
set -eu
test -t 0
printf 'PTY-SIZE-READY\n'
while IFS= read -r tag; do
    size=$(stty size) || exit 1
    printf 'PTY-SIZE:%s:%s!\n' "$tag" "$size"
done
"#.into()],
        cwd: None,
        env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
    }
}

#[cfg(windows)]
fn probe() -> LaunchSpec {
    // No PowerShell profile, prompts, GUI or external host. Console.Window*
    // measures the child's console in character cells (not the Rust grid).
    let root = std::env::var_os("SystemRoot").expect("Windows system directory");
    let exe = std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    LaunchSpec {
        program: exe.into_os_string().into_string().expect("Unicode PowerShell path"),
        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", r#"
$ErrorActionPreference = 'Stop'
if ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected) { exit 1 }
[Console]::WriteLine('PTY-SIZE-READY')
while ($null -ne ($tag = [Console]::ReadLine())) {
    [Console]::WriteLine(('PTY-SIZE:{0}:{1} {2}!' -f $tag, [Console]::WindowHeight, [Console]::WindowWidth))
}
"#].map(str::to_owned).to_vec(),
        cwd: None,
        env: BTreeMap::new(),
    }
}

// Require the entire fresh, tagged line including two strictly positive
// decimal dimensions. Echoed requests, stale reports, and partial VT writes
// are not geometry replies. The final marker also prevents a partial width
// (e.g. 104 read so far from 1040) from falsely satisfying the assertion.
fn report(screen: &str, tag: &str) -> Option<(usize, usize)> {
    let prefix = format!("PTY-SIZE:{tag}:");
    screen.lines().filter_map(|line| {
        let payload = line.trim_end_matches(' ').strip_prefix(&prefix)?.strip_suffix('!')?;
        let (rows, cols) = payload.split_once(' ')?;
        let positive = |v: &str| {
            if v.is_empty() || !v.bytes().all(|c| c.is_ascii_digit()) { return None; }
            v.parse::<usize>().ok().filter(|n| *n > 0)
        };
        Some((positive(rows)?, positive(cols)?))
    }).next()
}

fn check_child(s: &mut Session, phase: &str, cols: usize, rows: usize, deadline: Instant) {
    let ending = if cfg!(windows) { '\r' } else { '\n' };
    // A resize signal may be observed asynchronously. Ask again after an
    // actual stale response, never accept an echoed request or a prior phase.
    let mut last = None;
    for sequence in 0u32.. {
        assert!(Instant::now() < deadline, "missing {phase} child geometry {cols}x{rows}, last: {last:?}");
        let tag = format!("{phase}{sequence}");
        assert!(matches!(s.write(format!("{tag}{ending}").as_bytes()), InputAdmission::Accepted));
        loop {
            let text = screen_text(&s.term);
            if let Some(observed) = report(&text, &tag) {
                if observed == (rows, cols) { return; }
                last = Some(observed);
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no complete child report for {tag} (last {last:?}): {text}");
            match s.events.recv_timeout(left) {
                Ok(SessionEvent::Exited | SessionEvent::InputFailed) | Err(_) => {
                    // The reader may have delivered the final complete line just before EOF.
                    assert_eq!(report(&screen_text(&s.term), &tag), Some((rows, cols)), "missing child report for {tag}");
                    return;
                }
                Ok(_) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    unreachable!("exhausted query tags");
}

fn drive() {
    let deadline = Instant::now() + INPUT_PROBE_TIMEOUT;
    let mut s = Session::spawn(&probe(), GridSize { cols: 80, rows: 16 }, test_options(100)).unwrap();
    wait_for_pty_line(&s, READY, deadline);
    check_child(&mut s, "start", 80, 16, deadline);
    for (tag, cols, rows) in [("grow", 103, 27), ("shrink", 43, 9)] {
        s.resize(GridSize { cols, rows }, 8, 16);
        assert_eq!(s.size(), GridSize { cols, rows });
        {
            let grid = s.term.lock().unwrap();
            assert_eq!((grid.columns(), grid.screen_lines()), (cols, rows));
        }
        check_child(&mut s, tag, cols, rows, deadline);
    }
}

pub(super) fn exercise() {
    // Session::write, OS resize and teardown may be synchronous. A broken OS
    // interaction must fail the test rather than hang the packaging process.
    let (done, rx) = std::sync::mpsc::channel();
    let driver = std::thread::spawn(move || { drive(); let _ = done.send(()); });
    match rx.recv_timeout(INPUT_PROBE_TIMEOUT + Duration::from_secs(5)) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("native geometry driver did not finish"),
        _ => driver.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
    }
}

#[test]
fn geometry_receipts_require_fresh_tag_and_complete_line() {
    let text = "grow1\nPTY-SIZE:start0:16 80!\nPTY-SIZE:grow10:9 43!\nPTY-SIZE:grow1:27 103! \n";
    assert_eq!(report(text, "grow1"), Some((27, 103)));
    assert_eq!(report(text, "shrink0"), None);
    for line in ["grow1", "PTY-SIZE:grow1:27 103", "PTY-SIZE:grow1:27 10", "PTY-SIZE:grow1:0 103!",
                 "PTY-SIZE:grow1:27 103! extra", "PTY-SIZE:grow1:27 -103!"] {
        assert_eq!(report(line, "grow1"), None, "{line}");
    }
}
