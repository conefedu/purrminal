#!/usr/bin/env python3
"""Builder-only Windows x64 portable-ZIP lifecycle; no system install or GUI."""
import argparse
import hashlib
import importlib.util
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("preview", Path(__file__).with_name("verify-windows-preview.py"))
preview = importlib.util.module_from_spec(spec)
spec.loader.exec_module(preview)
BASELINE = "faee5cada6962fddd8b6d090ee2226c6682398a5"
EXE = "purrminal.exe"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def ordinary(path, kind):
    info = path.lstat()
    return (kind(info.st_mode)
            and not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def inventory(root):
    """Compare every directory (including empty ones) and every regular file's bytes."""
    require(ordinary(root, stat.S_ISDIR), "expected a private directory")
    result = {}
    pending = [root]
    while pending:
        for child in pending.pop().iterdir():
            key = child.relative_to(root).as_posix()
            if ordinary(child, stat.S_ISDIR):
                result[key] = None
                pending.append(child)
            else:
                require(ordinary(child, stat.S_ISREG), "unexpected link, reparse point or special file")
                with child.open("rb") as f:
                    result[key] = preview.digest(f)
    return result


def stage(directory, commit, archive, expected):
    require(ordinary(archive, stat.S_ISREG), "expected a regular ZIP from this build")
    directory.mkdir()
    snapshot = directory / "input.zip"
    shutil.copyfile(archive, snapshot)
    # Verify the same private snapshot we extract, including build-info and pinned source notices.
    require(preview.verify(snapshot, commit, expected, "staged-cli") == "staged-cli",
            "missing pinned staged CLI receipt")
    unpacked = directory / "unpacked"
    unpacked.mkdir()
    entries = {}
    with zipfile.ZipFile(snapshot) as z:
        # Fixed member names from the verifier, never extract an arbitrary archive path.
        for name in [*preview.SOURCE_FILES, EXE, "build-info.txt"]:
            dest = unpacked / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            for folder in Path(name).parents:
                if folder != Path("."):
                    entries[folder.as_posix()] = None
            with z.open(name) as src:
                entries[name] = preview.digest(src)
            with z.open(name) as src, dest.open("xb") as out:
                shutil.copyfileobj(src, out)
    require(inventory(unpacked) == entries, "unpacked files differ from verified ZIP")
    return unpacked, entries


def private_state(root, system_root):
    home = root / "Disposable Home"
    roam = home / "AppData" / "Roaming"
    local = home / "AppData" / "Local"
    app = roam / "purrminal"
    layouts = app / "config.toml.named-layouts"
    layouts.mkdir(parents=True)
    state = local / "purrminal"
    state.mkdir(parents=True)
    tmp = local / "Temp"
    tmp.mkdir()
    name = "Lifecycle " + secrets.token_hex(12)
    cfg = "version = 1\n# Preserve formatting.\n"
    for suffix in ("a", "b"):
        cfg += (f'\n[[profiles]]\nid = "local:lifecycle-{suffix}"\nname = "{name}"\n'
                'type = "local"\n[profiles.options]\ncommand = ""\n')
    (app / "config.toml").write_text(cfg, encoding="utf-8")
    key = hashlib.sha256(b"purrminal:layout-name:v1\0fixture").hexdigest()
    leaf = '[[nodes]]\nkind = "leaf"\nfingerprint = "' + '0' * 64 + '"\ncwd = "C:/"\n'
    (layouts / (key + ".toml")).write_text('version = 1\nname = "Fixture"\nfocus = 0\n'
        '[[nodes]]\nkind = "split"\nvertical = true\nratio = 0.5\n' + leaf * 2, encoding="utf-8")
    session = state / "session.toml"
    session.write_bytes(b"version = 1\r\nwindows = []\r\n")
    # The profile diagnostic must find APPDATA/purrminal/config.toml itself.
    # Explicit session override avoids a machine-wide known-folder lookup.
    system = system_root / "System32"
    env = {"SystemRoot": str(system_root), "WINDIR": str(system_root),
           "ComSpec": str(system / "cmd.exe"), "PATH": f"{system};{system_root}",
           "HOME": str(home), "USERPROFILE": str(home), "APPDATA": str(roam),
           "LOCALAPPDATA": str(local), "TEMP": str(tmp), "TMP": str(tmp),
           "PURRMINAL_SESSION": str(session), "PURRMINAL_NO_RESTORE": "1"}
    return env, name, (app, state)


def run_cli(image, args, env):
    # Absolute installed EXE, private working directory, no build PATH or credentials.
    return subprocess.run([str(image), *args], cwd=image.parent, env=env, capture_output=True,
                          timeout=20, text=True, encoding="utf-8", errors="replace",
                          creationflags=subprocess.CREATE_NO_WINDOW)


def exercise(root, old, new, system_root, *, invoke=run_cli, emit=print):
    require(not any(root.iterdir()), "lifecycle needs an empty private workspace")
    require(old[0] != new[0], "two distinct reviewed commits are required")
    a, files_a = stage(root / "baseline", *old)
    b, files_b = stage(root / "candidate", *new)
    require(files_a[EXE] != files_b[EXE], "two distinct executable digests are required")

    env, name, state = private_state(root, system_root)
    preserved = [inventory(p) for p in state]
    apps = Path(env["LOCALAPPDATA"]) / "Programs"
    apps.mkdir()
    neighbor = apps / "unrelated.txt"
    neighbor.write_bytes(b"leave this unrelated item alone\r\n")
    unrelated = inventory(apps)
    installed = apps / "Purrminal Preview"
    backup = root / "rollback" / "Purrminal Preview"
    backup.parent.mkdir()

    def unchanged():
        require([inventory(p) for p in state] == preserved, "config, named layouts or session changed")
        require(ordinary(neighbor, stat.S_ISREG) and neighbor.read_bytes() == b"leave this unrelated item alone\r\n",
                "unrelated file changed")

    def check(phase, commit, files):
        require(set(apps.iterdir()) == {installed, neighbor}, "unexpected install prefix entries")
        require(inventory(installed) == files, "installed contents do not match the pinned revision")
        image = installed / EXE
        help_result = invoke(image, ["--help"], env)
        require(help_result.returncode == 0 and help_result.stdout.startswith("usage: purrminal ")
                and "--import-tabby-layout" in help_result.stdout, "installed CLI help mismatch")
        diag = invoke(image, ["--profile", name], env)
        require(diag.returncode == 2 and f'More than one profile is named "{name}"; use its ID.'
                in diag.stderr.splitlines(), "installed CLI did not resolve the private APPDATA config")
        require(inventory(installed) == files, "installation changed while checking the CLI")
        unchanged()
        emit(f"Windows portable ZIP: {phase} {commit} exe={files[EXE]}; installed CLI and private config verified.")

    a.rename(installed)
    check("installed baseline", old[0], files_a)
    installed.rename(backup)
    b.rename(installed)
    check("replaced with candidate", new[0], files_b)
    shutil.rmtree(installed)  # Verified private installation; never a caller-selected destination.
    backup.rename(installed)  # Restore the actual original installed bytes, not a second extraction.
    check("rolled back to baseline", old[0], files_a)
    shutil.rmtree(installed)
    require(inventory(apps) == unrelated and not backup.exists(), "private removal incomplete")
    unchanged()
    emit("Windows portable ZIP: removed installation; neighbor and config/session/named-layout bytes preserved.")


def build_zip(root, commit):
    return root / f"purrminal-preview-{commit[:12]}-windows-x64.zip"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-sha256", required=True)
    parser.add_argument("--candidate-sha256", required=True)
    args = parser.parse_args()
    try:
        require(sys.platform == "win32" and platform.machine().upper() in ("AMD64", "X86_64")
                and sys.maxsize > 2**32, "requires native Windows x64")
        current = os.environ.get("GITHUB_SHA", "")
        require(os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("GITHUB_REPOSITORY") == "conefedu/purrminal"
                and os.environ.get("GITHUB_EVENT_NAME") == "push"
                and os.environ.get("GITHUB_REF") == "refs/heads/dot/named-split-readiness"
                and re.fullmatch("[0-9a-f]{40}", current)
                and preview.git("rev-parse", "HEAD").decode().strip() == current,
                "requires the reviewed same-run build on the pilot branch")
        runner = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
        # Accept digests from the previous builder steps, never user-selected ZIPs or install roots.
        old = (BASELINE, build_zip(runner / "purrminal-old-preview", BASELINE), args.baseline_sha256.lower())
        new = (current, build_zip(runner / "purrminal-preview", current), args.candidate_sha256.lower())
        with tempfile.TemporaryDirectory(prefix="purrminal-portable-", dir=runner) as private:
            exercise(Path(private), old, new, Path(os.environ["SystemRoot"]))
    except (OSError, ValueError, KeyError, RuntimeError, zipfile.BadZipFile, subprocess.SubprocessError) as e:
        parser.exit(1, f"Windows portable ZIP check failed: {e}\n")


if __name__ == "__main__":
    main()
