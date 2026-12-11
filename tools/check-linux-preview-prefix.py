#!/usr/bin/env python3
"""Disposable fixture tests; optionally repeat the lifecycle with two *real*
preview packages and execute them. Supply independently trusted input digests."""
import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

TOOL = Path(__file__).with_name("linux-preview-prefix.py").absolute()
YAML = b"""profiles:
  - type: split-layout
    options:
      recoveryToken:
        type: app:split-tab
        orientation: h
        ratios: [1, 3]
        children:
          - {type: app:local-tab, profile: {type: local, options: {cwd: /}}}
          - {type: app:local-tab, profile: {type: local, options: {cwd: /tmp}}}
"""


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def run(cmd, env, expected=0):
    p = subprocess.run(cmd, env=env, cwd=env["HOME"], stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE, timeout=60)
    check(p.returncode == expected, f"{Path(cmd[0]).name}: expected {expected}, got {p.returncode}: "
          + p.stderr.decode(errors="replace"))
    return p


def fixture(directory, commit):
    directory.mkdir()
    elf = bytearray(64)
    elf[:7] = b"\x7fELF\x02\x01\x01"
    elf[16:20] = b"\x03\0>\0"
    files = {"purrminal": bytes(elf) + commit.encode(), "build-info.txt": (
        "Artifact: Linux X11 focus preview (development build, not a release)\n"
        f"Source: https://github.com/conefedu/purrminal/tree/{commit}\nCommit: {commit}\n"
        "Target: x86_64-unknown-linux-gnu\n").encode(), "notices.tar": b"fixture; not extracted"}
    manifest = b""
    for name, data in files.items():
        (directory / name).write_bytes(data)
        manifest += f"{hashlib.sha256(data).hexdigest()}  {name}\n".encode()
    (directory / "SHA256SUMS").write_bytes(manifest)
    return directory, commit, hashlib.sha256(manifest).hexdigest()


def exercise(root, a, b, *, real):
    home = root / "home"
    home.mkdir(mode=0o700)
    env = {"HOME": str(home), "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "SHELL": "/bin/sh"}
    for key, folder in (("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                        ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "run")):
        path = home / folder
        path.mkdir(mode=0o700)
        env[key] = str(path)
    cfg = home / "config" / "config.toml"
    cfg.write_text("version = 1\n# keep exact spelling across binary upgrades\n")
    original_config = cfg.read_bytes()
    env["PURRMINAL_CONFIG"] = str(cfg)
    src = home / "fixture.yml"
    src.write_bytes(YAML)
    prefix = root / "private prefix"
    exe = prefix / "current" / "purrminal"

    def tool(action, package=None, expected=0, where=prefix):
        args = [sys.executable, str(TOOL), action]
        if action != "verify":
            args.extend(["--prefix", str(where)])
        if package:
            path, commit, digest = package
            args.extend(["--commit", commit, "--manifest-sha256", digest])
            if action in ("verify", "install"):
                args.extend(["--package", str(path)])
        return run(args, env, expected)

    def assert_current(package):
        _, commit, digest = package
        check(os.readlink(prefix / "current") == f"versions/{commit}-{digest}", "wrong active version")
        if real:
            check(b"--import-tabby-layout" in run([str(exe), "--help"], env).stdout, "help not observed")
            check(b"Unknown profile" in run([str(exe), "--profile", "test:absent"], env, 2).stderr,
                  "incorrect missing-profile diagnostic")

    if not real:
        # Capture the disposable package and the user's empty deployment area.
        # This fixture ELF is not executable. Verification must not need a prefix.
        def snapshot():
            return {p.relative_to(root): (p.stat().st_mode, p.read_bytes() if p.is_file() else None)
                    for p in root.rglob("*")}
        before = snapshot()
        verified = tool("verify", a)
        check(a[1].encode() in verified.stdout and a[2].encode() in verified.stdout,
              "verification did not identify the checked receipt")
        tool("verify", (a[0], "0" * 40, a[2]), 2)
        tool("verify", (a[0], a[1], "0" * 64), 2)
        check(snapshot() == before, "verify changed a package, the prefix, or saved data")

    tool("init")
    tool("init", expected=2)
    tool("install", a)
    assert_current(a)
    # Receipt parsing/counts and saved data are verified, not merely the child's exit status.
    layout = [str(exe), "--import-tabby-layout", str(src), "1", "Durable work", "--default-shell"]
    if real:
        preview = run(layout, env).stdout.decode()
        check("Side by side (25.0%)" in preview, "no expected 25% split")
        token, = [l.removeprefix("Plan SHA-256: ") for l in preview.splitlines() if l.startswith("Plan SHA-256: ")]
        run(layout + ["--save", token], env)
        saved, = cfg.with_suffix(".toml.named-layouts").glob("*.toml")
        record = saved.read_bytes()

    tool("remove", a, 2)
    tool("deactivate", b, 2)
    tool("install", (b[0], b[1], "0" * 64), 2)
    tool("install", (b[0], "0" * 40, b[2]), 2)
    # A busy prefix must fail without replacing the current link.
    fd = os.open(prefix, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        tool("activate", a, 2)
    finally:
        os.close(fd)
    assert_current(a)
    tool("install", b)
    assert_current(b)
    if real:
        duplicate = run(layout + ["--save", token], env, 2)
        check(b"already" in duplicate.stderr and saved.read_bytes() == record, "upgraded binary lost old layout")
    if not real:
        for kind in ("modified", "symlink", "unexpected"):
            bad = root / kind
            shutil.copytree(a[0], bad)
            if kind == "modified":
                (bad / "notices.tar").write_bytes(b"changed")
            elif kind == "symlink":
                (bad / "purrminal").unlink()
                (bad / "purrminal").symlink_to(a[0] / "purrminal")
            else:
                (bad / "extra").touch()
            tool("verify", (bad, a[1], a[2]), 2)
            tool("install", (bad, a[1], a[2]), 2)
            assert_current(b)
        # A valid manifest alone is not a matching Linux build. Independently
        # pin these altered fixtures' digests to exercise metadata/ELF gates.
        for kind in ("wrong-target", "wrong-elf", "duplicate-revision"):
            bad = root / kind
            shutil.copytree(a[0], bad)
            info = bad / "build-info.txt"
            if kind == "wrong-target":
                info.write_text(info.read_text().replace("x86_64", "aarch64"))
            elif kind == "wrong-elf":
                data = bytearray((bad / "purrminal").read_bytes())
                data[18:20] = (183).to_bytes(2, "little")
                (bad / "purrminal").write_bytes(data)
            else:
                with info.open("a") as f:
                    f.write("Commit: " + a[1] + "\n")
            manifest = "".join(hashlib.sha256((bad / n).read_bytes()).hexdigest() + "  " + n + "\n"
                               for n in ("purrminal", "build-info.txt", "notices.tar")).encode()
            (bad / "SHA256SUMS").write_bytes(manifest)
            receipt = (bad, a[1], hashlib.sha256(manifest).hexdigest())
            tool("verify", receipt, 2)
            tool("install", receipt, 2)
            assert_current(b)
        check(len(list((prefix / "versions").iterdir())) == 2, "failed update left an installed version")
        alien = root / "foreign directory"
        alien.mkdir(mode=0o700)
        (alien / "existing-file").write_bytes(b"untouched")
        tool("init", expected=2, where=alien)
        tool("install", b, 2, where=alien)
        check((alien / "existing-file").read_bytes() == b"untouched", "foreign prefix changed")
        # A modified local version must not be activated or removed.
        old = prefix / "versions" / f"{a[1]}-{a[2]}"
        note = old / "user-note"
        note.write_bytes(b"keep")
        tool("activate", a, 2)
        tool("remove", a, 2)
        check(note.read_bytes() == b"keep", "extra installed file lost")
        note.unlink()

    tool("activate", a)
    assert_current(a)
    if real:
        duplicate = run(layout + ["--save", token], env, 2)
        check(b"already" in duplicate.stderr and saved.read_bytes() == record, "rollback lost old layout")
    tool("remove", b)
    tool("deactivate", a)
    check(not os.path.lexists(prefix / "current"), "deactivate left launcher")
    tool("remove", a)
    tool("deinit")
    check(not prefix.exists() and cfg.read_bytes() == original_config and src.read_bytes() == YAML,
          "uninstall affected saved settings/source or left prefix")
    if real:
        check(saved.read_bytes() == record, "uninstall touched the user's saved layout")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ("old", "new"):
        p.add_argument("--" + flag, nargs=3, metavar=("PACKAGE", "COMMIT", "MANIFEST_SHA256"))
    a = p.parse_args()
    if bool(a.old) != bool(a.new):
        p.error("supply both real package receipts or neither")
    with tempfile.TemporaryDirectory(prefix="purrminal-prefix-fixture-") as temp:
        root = Path(temp)
        exercise(root, fixture(root / "v1", "a" * 40), fixture(root / "v2", "b" * 40), real=False)
    print("PASS: receipt-pinned read-only check (no prefix or execution)")
    print("PASS: synthetic activation, failed upgrade, rollback and guarded removal (no fake ELF executed)")
    if a.old:
        with tempfile.TemporaryDirectory(prefix="purrminal-prefix-real-") as temp:
            versions = [(Path(path).absolute(), commit, digest) for path, commit, digest in (a.old, a.new)]
            check(versions[0][1] != versions[1][1] and versions[0][2] != versions[1][2],
                  "real upgrade test needs two distinct commits and manifest digests")
            exercise(Path(temp), *versions, real=True)
        print("PASS: two native preview executables ran; layout and config survived upgrade, rollback and removal")


if __name__ == "__main__":
    main()
