#!/usr/bin/env python3
"""Compare our GPUI source with the exact crate + focus patch, or write a new copy."""
import argparse
from hashlib import sha256
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "gpui-0.2.2"
ARCHIVE_SHA = "979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707"
PATCH = ROOT / "patches" / f"{PACKAGE}-x11-focus.patch"
PATCH_SHA = "7d287571c095844b5cd620a7e81eebb24368890e997684e2137783bbeeeb546d"
TREE_SHA = "e9506a1df1014081c41e2bcc7eca534160b461d4c8c3edf815bb918f44648643"
VENDOR = ROOT / "patches" / PACKAGE
MODIFIED = ("src/platform.rs", "src/window.rs", "src/platform/linux/x11/window.rs",
            "src/platform/linux/x11/client.rs")
NOTICE = b"// Modified by Purrminal: cancel X11 composition on logical focus changes.\n"


def check(value, message):
    if not value:
        raise ValueError(message)


def replay(archive, tmp):
    patch = PATCH.read_bytes()
    check(sha256(patch).hexdigest() == PATCH_SHA, "wrong focus patch SHA-256")
    check(archive.is_file() and archive.stat().st_size == 5_291_873,
          "wrong gpui crate type or byte length")
    with archive.open("rb") as f:
        check(sha256(f.read()).hexdigest() == ARCHIVE_SHA, "wrong gpui crate SHA-256")
        f.seek(0)
        with tarfile.open(fileobj=f, mode="r:gz") as tar:
            # The authenticated archive contains only ordinary 0644 files.
            for item in tar:
                parts = item.name.split("/")
                check(len(parts) > 1 and parts[0] == PACKAGE and
                      not {"", ".", ".."}.intersection(parts) and
                      item.isfile() and item.mode == 0o644,
                      f"unexpected crate entry: {item.name}")
                dest = tmp.joinpath(*parts)
                dest.parent.mkdir(parents=True, exist_ok=True)
                with dest.open("xb") as out, tar.extractfile(item) as src:
                    shutil.copyfileobj(src, out)
                dest.chmod(0o644)
    source = tmp / PACKAGE
    subprocess.run(["patch", "--batch", "--forward", "--fuzz=0", "-p1"],
                   input=patch, cwd=source, check=True)
    # Apache-2.0 section 4(b): leave a prominent notice in each modified file.
    for name in MODIFIED:
        path = source / name
        path.write_bytes(NOTICE + path.read_bytes())
    return source


def inventory(root):
    check(root.is_dir() and not root.is_symlink(), f"not a source directory: {root}")
    files = {}
    for path in root.rglob("*"):
        rel = path.relative_to(root).as_posix()
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            continue
        check(stat.S_ISREG(mode) and (os.name == "nt" or not mode & 0o111),
              f"unexpected file type or executable: {rel}")
        files[rel] = sha256(path.read_bytes()).hexdigest()
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True, help="original crates.io .crate")
    parser.add_argument("--write-new", type=Path, metavar="DIR",
                        help="instead of checking the vendor directory, recreate it at a NEW path")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        reference = replay(args.archive, Path(tmp))
        expected = inventory(reference)
        digest = sha256(b"".join(name.encode("utf-8") + b"\0" + bytes.fromhex(blob)
                                 for name, blob in sorted(expected.items()))).hexdigest()
        check(digest == TREE_SHA, "unexpected replayed source inventory SHA-256")
        if args.write_new:
            # copytree refuses pre-existing destinations, including symlinks.
            shutil.copytree(reference, args.write_new)
        actual = inventory(args.write_new or VENDOR)
        for name in sorted(set(expected) | set(actual)):
            check(expected.get(name) == actual.get(name), f"source mismatch: {name}")
    print(f"Verified {len(expected)} files: {PACKAGE} + X11 focus fix and change notices.")
    print(f"Source inventory SHA-256: {digest}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as err:
        raise SystemExit(f"GPUI source verification failed: {err}")
