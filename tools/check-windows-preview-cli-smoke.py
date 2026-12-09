#!/usr/bin/env python3
"""Run the staged CLI gate using locally compiled native fixtures (PowerShell 7.2+ and rustc)."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

GATE = Path(__file__).with_name("windows-preview-cli-smoke.ps1").resolve()
SOURCE = r'''
use std::{env, path::PathBuf, process, thread, time::Duration};
fn main() {
    let exe = env::current_exe().unwrap();
    let bin = exe.parent().unwrap().canonicalize().unwrap();
    let state = bin.parent().unwrap().join("state");
    assert_eq!(bin.file_name().unwrap(), "bin");
    assert_eq!(env::current_dir().unwrap().canonicalize().unwrap(), bin);
    assert_eq!(PathBuf::from(env::var_os("USERPROFILE").unwrap()).canonicalize().unwrap(), state);
    assert_eq!(PathBuf::from(env::var_os("PURRMINAL_CONFIG").unwrap()).file_name().unwrap(), "empty.toml");
    assert!(env::var_os("PURRMINAL_PREVIEW_CANARY").is_none());
    assert!(!env::var("PATH").unwrap().contains("PURRMINAL_PREVIEW_BUILD_DLL_DIRECTORY"));
    let case = env!("PURRMINAL_STAGE_FIXTURE");
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--help"] {
        if case == "hang" { thread::sleep(Duration::from_secs(60)); }
        if case == "wrong-help" { println!("some tool"); } else {
            println!("usage: purrminal [--help]\n       purrminal --import-tabby-layout");
        }
        return;
    }
    if args == ["--profile", "preview:absent"] {
        if case == "wrong-message" { eprintln!("a different error"); } else {
            eprintln!(r#"Unknown profile "preview:absent"."#);
        }
        process::exit(if case == "wrong-exit" { 0 } else { 2 });
    }
    process::exit(3);
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pwsh", default="pwsh")
    parser.add_argument("--rustc", default="rustc")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="purrminal staged cli ") as tmp:
        root = Path(tmp)
        src = root / "fixture.rs"
        src.write_text(SOURCE, encoding="utf-8")
        work = root / "output"
        work.mkdir()
        marker = work / "keep.txt"
        marker.write_bytes(b"do not delete caller files")
        for case, error in (("good", None), ("bad-hash", "bytes did not match"),
                            ("wrong-help", "did not return Purrminal help"),
                            ("wrong-exit", "did not reject"), ("wrong-message", "did not reject"),
                            ("hang", "timed out")):
            exe = root / ("fixture-" + case + ".exe")
            subprocess.run([args.rustc, "--edition=2021", src, "-o", exe], check=True, timeout=120,
                           env=dict(os.environ, PURRMINAL_STAGE_FIXTURE=case))
            env = dict(os.environ, PURRMINAL_PREVIEW_CANARY="synthetic", PATH=os.environ["PATH"] +
                       os.pathsep + str(root / "PURRMINAL_PREVIEW_BUILD_DLL_DIRECTORY"))
            h = "0" * 64 if case == "bad-hash" else hashlib.sha256(exe.read_bytes()).hexdigest()
            run = subprocess.run([args.pwsh, "-NoLogo", "-NoProfile", "-NonInteractive", "-File", GATE,
                                  "-Executable", exe, "-ExpectedSha256", h, "-TemporaryParent", work],
                                 cwd=root, env=env, text=True, capture_output=True, timeout=35)
            if error is None and run.returncode != 0:
                raise RuntimeError(f"valid staged fixture failed: {run.stderr}")
            if error is not None and (run.returncode == 0 or error not in run.stderr):
                raise RuntimeError(f"incorrect result for {case}: {run.returncode} {run.stderr}")
            if list(work.iterdir()) != [marker] or marker.read_bytes() != b"do not delete caller files":
                raise RuntimeError("staged directory was leaked or caller files were touched")
            print(f"{case}: passed")
    print("6 staged-CLI gate cases passed (native fixtures, not Windows Purrminal or GUI acceptance).")


if __name__ == "__main__":
    main()
