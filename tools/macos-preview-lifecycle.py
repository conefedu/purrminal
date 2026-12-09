#!/usr/bin/env python3
"""Exercise two trusted local preview ZIPs in a disposable home; NOT a user installer."""
import argparse
import hashlib
import importlib.util
import os
from pathlib import Path
import platform
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("mac_preview", Path(__file__).with_name("macos-preview.py"))
preview = importlib.util.module_from_spec(spec)
spec.loader.exec_module(preview)
APP = preview.APP
EXE = "Contents/MacOS/purrminal"
require = preview.require


def tree(root):
    """No symlinks or special files; empty directories aren't evidence of data."""
    require(root.is_dir() and not root.is_symlink(), "expected an ordinary directory")
    files = {}
    for path in root.rglob("*"):
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            continue
        require(stat.S_ISREG(mode), "unexpected non-regular member")
        with path.open("rb") as stream:
            files[path.relative_to(root).as_posix()] = preview.digest(stream)
    return files


def native(*args, env, check=True):
    return subprocess.run(args, cwd=env["HOME"], env=env, capture_output=True,
                          text=True, check=check, timeout=90)


def stage(directory, commit, archive, sha256, env):
    # Check and extract the same private snapshot, not a mutable input path.
    require(archive.is_file() and not archive.is_symlink(), "expected a regular ZIP")
    directory.mkdir()
    saved = directory / "input.zip"
    shutil.copyfile(archive, saved)
    preview.verify(saved, commit, "arm64", sha256)
    with zipfile.ZipFile(saved) as z:
        files = {}
        for name in z.namelist():
            if name.startswith(APP + "/"):
                with z.open(name) as stream:
                    files[name.removeprefix(APP + "/")] = preview.digest(stream)
    extracted = directory / "unpacked"
    native("/usr/bin/ditto", "-x", "-k", saved, extracted, env=env)
    bundle = extracted / APP
    require(tree(bundle) == files, "extracted bundle differs from verified ZIP")
    return bundle, files


def state_fixture(home):
    # No inherited PURRMINAL_CONFIG: prove the installed CLI reads settings at
    # the macOS default path under the disposable HOME. Two IDs intentionally
    # share a random name, yielding a specific diagnostic without opening a GUI.
    state = home / "Library/Application Support/purrminal"
    state.mkdir(parents=True)
    name = "Lifecycle " + secrets.token_hex(8)
    config = "version = 1\n# Preserve formatting through replacement.\n"
    for suffix in ("a", "b"):
        config += (f'\n[[profiles]]\nid = "local:fixture-{suffix}"\nname = "{name}"\n'
                   'type = "local"\n[profiles.options]\ncommand = ""\n')
    (state / "config.toml").write_text(config, encoding="utf-8")
    (state / "session.toml").write_text("version = 1\nwindows = []\n", encoding="utf-8")
    layouts = state / "config.toml.named-layouts"
    layouts.mkdir()
    key = hashlib.sha256(b"purrminal:layout-name:v1\0fixture").hexdigest()
    leaf = '[[nodes]]\nkind = "leaf"\nfingerprint = "' + '0' * 64 + '"\ncwd = "/"\n'
    (layouts / (key + ".toml")).write_text('version = 1\nname = "Fixture"\nfocus = 0\n'
        '[[nodes]]\nkind = "split"\nvertical = true\nratio = 0.5\n' + leaf * 2, encoding="utf-8")
    return state, name


def exercise(root, old, new):
    # main always creates a unique temporary directory, never accepts a user prefix.
    require(not any(root.iterdir()), "lifecycle needs an empty private workspace")
    require(old[0] != new[0], "two distinct reviewed commits are required")
    home = root / "Disposable Home"
    apps = home / "Applications"
    apps.mkdir(parents=True)
    tmp = root / "tmp"
    tmp.mkdir()
    env = {"HOME": str(home), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
           "LANG": "C", "TMPDIR": str(tmp)}
    state, profile = state_fixture(home)
    preserved = tree(state)
    neighbor = apps / "unrelated.txt"
    neighbor.write_bytes(b"leave in place\n")
    installed = apps / APP
    backup = root / "rollback" / APP
    backup.parent.mkdir()

    baseline, a = stage(root / "baseline", *old, env)
    candidate, b = stage(root / "candidate", *new, env)
    require(a[EXE] != b[EXE], "two distinct signed executable digests are required")

    def unchanged():
        require(tree(state) == preserved, "private config, session or named-layout files changed")
        require(neighbor.is_file() and not neighbor.is_symlink()
                and neighbor.read_bytes() == b"leave in place\n", "unrelated local item changed")

    def check_installed(files):
        require(tree(installed) == files, "installed contents do not match the intended revision")
        exe = installed / EXE
        require(os.access(exe, os.X_OK), "installed file is not executable")
        native("/usr/bin/codesign", "--verify", "--strict", installed, env=env)
        help_text = native(exe, "--help", env=env).stdout
        require(help_text.startswith("usage: purrminal ") and "--import-tabby-layout" in help_text,
                "installed CLI help mismatch")
        result = native(exe, "--profile", profile, env=env, check=False)
        require(result.returncode == 2 and f'More than one profile is named "{profile}"; use its ID.'
                in result.stderr.splitlines(), "installed CLI did not resolve the private settings")
        unchanged()

    def receipt(phase, commit, files):
        print(f"macOS lifecycle receipt: {phase} {commit} exe={files[EXE]}; "
              "installed signature, CLI and private settings verified.", flush=True)

    # Whole bundles, no overlay. Roll back to the original installed bytes
    # kept locally, not a second copy re-extracted from the first ZIP.
    native("/usr/bin/ditto", baseline, installed, env=env)
    check_installed(a)
    receipt("installed baseline", old[0], a)
    installed.rename(backup)
    native("/usr/bin/ditto", candidate, installed, env=env)
    check_installed(b)
    receipt("upgraded to candidate", new[0], b)
    shutil.rmtree(installed)  # Checked copy inside this one private tree.
    backup.rename(installed)
    check_installed(a)
    receipt("rolled back to baseline", old[0], a)
    shutil.rmtree(installed)
    require(list(apps.iterdir()) == [neighbor] and not backup.exists(), "private removal incomplete")
    unchanged()
    print("macOS lifecycle receipt: removed private installation; unrelated item and "
          "config/session/named-layout bytes preserved.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("baseline", "candidate"):
        parser.add_argument("--" + key, required=True, nargs=3, metavar=("COMMIT", "ZIP", "TRUSTED_SHA256"))
    args = parser.parse_args()
    try:
        require(sys.platform == "darwin" and platform.machine() == "arm64",
                "requires a native Apple Silicon Mac")
        with tempfile.TemporaryDirectory(prefix="purrminal-mac-lifecycle-") as tmp:
            def inputs(raw):
                return raw[0], Path(raw[1]).absolute(), raw[2]
            exercise(Path(tmp), inputs(args.baseline), inputs(args.candidate))
    except (OSError, RuntimeError, ValueError, KeyError, EOFError, zipfile.BadZipFile,
            subprocess.SubprocessError) as error:
        parser.exit(1, f"local preview lifecycle failed: {error}\n")


if __name__ == "__main__":
    main()
