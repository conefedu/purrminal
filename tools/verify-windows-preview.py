#!/usr/bin/env python3
"""Offline package checks; never extract or execute the Windows preview."""
import argparse
import hashlib
from pathlib import Path
import re
import struct
import subprocess
import sys
import zipfile


ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "https://github.com/conefedu/purrminal"
TARGET = "x86_64-pc-windows-msvc"
# Archive path -> path at the reviewed commit.
SOURCE_FILES = {
    "windows-preview.md": "docs/windows-preview.md",
    **{p: p for p in (
        "LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES",
        "crates/purrminal-themes/README.md", "patches/LICENSE-GPUI-APACHE-2.0.txt",
        "patches/xattr-0.2.3/LICENSE-MIT", "patches/xattr-0.2.3/LICENSE-APACHE",
    )},
}


def git(*args):
    return subprocess.check_output(["git", "-C", ROOT, *args])


def digest(stream):
    h = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1024 * 1024), b""):
        h.update(chunk)
    return h.hexdigest()


def check_image(z):
    # Only identify the image type, not the validity/behavior of a Windows program.
    # https://learn.microsoft.com/en-us/windows/win32/debug/pe-format
    with z.open("purrminal.exe") as image:
        dos = image.read(64)
        if len(dos) != 64 or not dos.startswith(b"MZ"):
            raise ValueError("missing EXE header")
        offset = int.from_bytes(dos[60:64], "little")
        size = z.getinfo("purrminal.exe").file_size
        if not 64 <= offset <= size - 26:
            raise ValueError("invalid PE header offset")
        image.seek(offset)
        header = image.read(26)
        signature, machine, opt_size, flags, magic = struct.unpack("<4sH14xHHH", header)
        if (signature != b"PE\0\0" or machine != 0x8664 or magic != 0x20B
                or not 2 <= opt_size <= size - offset - 24
                or not flags & 0x0002 or flags & 0x2000):
            raise ValueError("expected an AMD64 PE32+ executable, not a DLL")


def verify(path, commit, sha256):
    if not re.fullmatch("[0-9a-f]{40}", commit) or not re.fullmatch("[0-9a-f]{64}", sha256):
        raise ValueError("provide a full reviewed commit and independently trusted ZIP SHA-256")
    if git("rev-parse", "--verify", f"{commit}^{{commit}}").decode().strip() != commit:
        raise ValueError("expected object is not the reviewed commit")
    with path.open("rb") as src:
        if digest(src) != sha256:
            raise ValueError("ZIP SHA-256 does not match the expected digest")
        src.seek(0)
        with zipfile.ZipFile(src) as z:
            if sorted(z.namelist()) != sorted([*SOURCE_FILES, "purrminal.exe", "build-info.txt"]):
                raise ValueError("unexpected, duplicate or missing ZIP member")
            if z.getinfo("build-info.txt").file_size > 65536:
                raise ValueError("build-info.txt is too large")
            lines = z.read("build-info.txt").decode("utf-8-sig").splitlines()
            check_image(z)
            with z.open("purrminal.exe") as image:
                exe_hash = digest(image)
            for key, expected in (("Repository", REPOSITORY), ("Commit", commit),
                                  ("Source revision", f"{REPOSITORY}/tree/{commit}"),
                                  ("Target", TARGET), ("EXE SHA-256", exe_hash)):
                prefix = key + ": "
                values = [line[len(prefix):] for line in lines if line.startswith(prefix)]
                if key == "EXE SHA-256":
                    values = [v.lower() for v in values]
                if values != [expected]:
                    raise ValueError(f"missing, ambiguous or mismatched build-info field: {key}")
            for name, source in SOURCE_FILES.items():
                blob = git("cat-file", "blob", f"{commit}:{source}")
                # The packager copies text from a native checkout: Git may convert EOLs.
                lf = blob.replace(b"\r\n", b"\n")
                crlf = lf.replace(b"\n", b"\r\n")
                if z.getinfo(name).file_size > max(len(blob), len(crlf)) or z.read(name) not in (blob, lf, crlf):
                    raise ValueError(f"{name} differs from the reviewed commit")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--commit", required=True, help="reviewed full commit, present in this checkout")
    parser.add_argument("--sha256", required=True, help="trusted digest obtained independently of the ZIP")
    args = parser.parse_args()
    try:
        verify(args.zip, args.commit.lower(), args.sha256.lower())
    except (OSError, ValueError, RuntimeError, struct.error, zipfile.BadZipFile, subprocess.CalledProcessError) as e:
        print(f"Windows preview verification failed: {e}", file=sys.stderr)
        return 1
    print(f"Windows x64 preview package checks passed for {args.commit.lower()} (not a native run).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
