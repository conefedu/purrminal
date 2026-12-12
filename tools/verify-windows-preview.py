#!/usr/bin/env python3
"""Offline package checks; never extract or execute the Windows preview."""
import argparse
import hashlib
from pathlib import Path
import re
import stat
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


# build-info is a claim made by the builder, not a signature on test execution.
# Determine the supported receipt format from the independent, pinned source,
# never from the candidate ZIP (and don't require older commits in a shallow clone).
IO_OLD = "ConPTY: 1 native startup/output and child-acknowledged input test passed; resize not tested"
IO = "ConPTY: native startup/output and child-acknowledged input test passed"
SIZE = "ConPTY geometry: native child reported 80x16, 103x27, 43x9 with post-resize input"
CLI = "Staged CLI: release EXE returned help and rejected an unknown profile with exit 2"
NO_GUI = "Interactive desktop and IME: not tested by this script"
RECEIPT_KEYS = {"conpty", "conpty geometry", "staged cli", "interactive desktop and ime"}
FORMATS = (("io", (IO_OLD, NO_GUI)), ("geometry", (IO, SIZE, NO_GUI)),
           ("staged-cli", (IO, SIZE, CLI, NO_GUI)))


def labeled_lines(lines, keys):
    return [line for line in lines if ":" in line and
            line.partition(":")[0].strip().casefold() in keys]


def check_field(lines, key, expected):
    matches = labeled_lines(lines, {key.casefold()})
    prefix = key + ": "
    if len(matches) == 1 and matches[0].startswith(prefix):
        value = matches[0][len(prefix):]
        if (value.lower() if key == "EXE SHA-256" else value) == expected:
            return
    raise ValueError(f"missing, ambiguous or mismatched build-info field: {key}")


def check_receipts(builder, metadata, minimum):
    # Only accept recognized literal build-info formats in the reviewed recipe.
    # Detect missing, duplicate, upgraded, conflicting or unfamiliar assertions.
    literals = [line[1:-1] for line in (s.strip() for s in builder.splitlines())
                if line.startswith("'") and line.endswith("'")]
    from_source = sorted(labeled_lines(literals, RECEIPT_KEYS))
    for rank, (name, expected) in enumerate(FORMATS):
        if from_source != sorted(expected):
            continue
        if sorted(labeled_lines(metadata, RECEIPT_KEYS)) != from_source:
            raise ValueError("missing, ambiguous or mismatched native acceptance receipt")
        if rank < [fmt for fmt, _ in FORMATS].index(minimum):
            raise ValueError(f"reviewed builder does not provide requested {minimum} receipt")
        return name
    raise ValueError("unrecognized acceptance format in reviewed Windows builder")


def check_installed_exe(path, size, expected_hash):
    try:
        info = path.lstat()
    except FileNotFoundError:
        raise ValueError("installed EXE is not a regular file") from None
    if (not stat.S_ISREG(info.st_mode) or
            getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError("installed EXE is not a regular file")
    if info.st_size == size:
        with path.open("rb") as image:
            if digest(image) == expected_hash:
                return
    raise ValueError("installed EXE differs from the verified ZIP")


def verify(path, commit, sha256, minimum="io", *, installed_exe=None):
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
            receipt = check_receipts(git("cat-file", "blob", f"{commit}:tools/build-windows-preview.ps1")
                                     .decode("utf-8-sig"), lines, minimum)
            check_image(z)
            with z.open("purrminal.exe") as image:
                exe_hash = digest(image)
            for key, expected in (("Repository", REPOSITORY), ("Commit", commit),
                                  ("Source revision", f"{REPOSITORY}/tree/{commit}"),
                                  ("Target", TARGET), ("EXE SHA-256", exe_hash)):
                check_field(lines, key, expected)
            for name, source in SOURCE_FILES.items():
                blob = git("cat-file", "blob", f"{commit}:{source}")
                # The packager copies text from a native checkout: Git may convert EOLs.
                lf = blob.replace(b"\r\n", b"\n")
                crlf = lf.replace(b"\n", b"\r\n")
                if z.getinfo(name).file_size > max(len(blob), len(crlf)) or z.read(name) not in (blob, lf, crlf):
                    raise ValueError(f"{name} differs from the reviewed commit")
            # Compare the optional local file only after the entire ZIP passed.
            if installed_exe is not None:
                check_installed_exe(installed_exe, z.getinfo("purrminal.exe").file_size, exe_hash)
            return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--commit", required=True, help="reviewed full commit, present in this checkout")
    parser.add_argument("--sha256", required=True, help="trusted digest obtained independently of the ZIP")
    parser.add_argument("--require-receipt", choices=[name for name, _ in FORMATS], default="io",
                        help="minimum builder record: child I/O, plus geometry, or also staged release CLI")
    parser.add_argument("--installed-exe", type=Path, metavar="PATH",
                        help="also compare a regular local EXE with the verified ZIP, without running it")
    args = parser.parse_args()
    try:
        receipt = verify(args.zip, args.commit.lower(), args.sha256.lower(), args.require_receipt,
                         installed_exe=args.installed_exe)
    except (OSError, ValueError, RuntimeError, struct.error, zipfile.BadZipFile, subprocess.CalledProcessError) as e:
        print(f"Windows preview verification failed: {e}", file=sys.stderr)
        return 1
    print(f"Windows x64 preview package checks passed for {args.commit.lower()}; "
          f"pinned builder receipt level: {receipt} (not a native run).")
    if args.installed_exe is not None:
        print("Installed EXE matches the verified ZIP (bytes only; no files installed or executed).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
