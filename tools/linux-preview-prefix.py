#!/usr/bin/env python3
"""Verify Linux x64 preview files or manage a private prefix. Never downloads, runs
an ELF, changes PATH or writes settings. Requires an independently trusted
source commit and SHA-256 of the package's SHA256SUMS."""
import argparse
from contextlib import contextmanager
import fcntl
import hashlib
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

FILES = ("purrminal", "build-info.txt", "notices.tar")
MANIFEST = "SHA256SUMS"
MARKER = ".purrminal-preview-prefix"
FORMAT = b"Purrminal private Linux preview prefix 1\n"
VERSION = r"[a-f0-9]{40}-[a-f0-9]{64}"


def require(ok, message):
    if not ok:
        raise ValueError(message)


@contextmanager
def regular(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as f:
        require(stat.S_ISREG(os.fstat(f.fileno()).st_mode), "expected a regular file")
        yield f


def small(path, limit):
    with regular(path) as f:
        data = f.read(limit + 1)
    require(len(data) <= limit, "metadata too large")
    return data


def private(path):
    st = path.lstat()
    require(stat.S_ISDIR(st.st_mode) and st.st_uid == os.geteuid()
            and stat.S_IMODE(st.st_mode) == 0o700, "expected an owner-private directory")


@contextmanager
def locked(prefix):
    private(prefix)
    fd = os.open(prefix, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(os.path.samestat(os.fstat(fd), prefix.lstat()), "prefix changed; retry")
        require(small(prefix / MARKER, len(FORMAT)) == FORMAT, "not a managed preview prefix")
        private(prefix / "versions")
        require({p.name for p in prefix.iterdir()} <= {MARKER, "versions", "current"},
                "unexpected file in prefix; leaving it untouched")
        yield
    finally:
        os.close(fd)


def active(prefix):
    link = prefix / "current"
    if not os.path.lexists(link):
        return None
    target = os.readlink(link)  # Never replace an existing regular file here.
    require(re.fullmatch("versions/" + VERSION, target), "unmanaged current link")
    private(prefix / target)
    return target


def validate(source, commit, digest, stage=None):
    """Hash the package files, copying the checked bytes only when staging."""
    require(stat.S_ISDIR(source.lstat().st_mode), "package must be a directory, not a link")
    require({p.name for p in source.iterdir()} == set(FILES) | {MANIFEST}, "unexpected package contents")
    manifest = small(source / MANIFEST, 1024)
    require(hashlib.sha256(manifest).hexdigest() == digest, "incorrect manifest digest")
    lines = manifest.decode("ascii").splitlines(keepends=True)
    require(len(lines) == len(FILES), "unexpected manifest length")
    for name, line in zip(FILES, lines):
        m = re.fullmatch(r"([a-f0-9]{64})  " + re.escape(name) + r"\n", line)
        require(m, "unexpected manifest entry")
        sha = hashlib.sha256()
        with regular(source / name) as f:
            if name == "purrminal":
                h = f.read(64)
                require(len(h) == 64 and h[:7] == b"\x7fELF\x02\x01\x01" and
                        int.from_bytes(h[16:18], "little") in (2, 3) and h[18:20] == b">\0",
                        "expected an x86-64 little-endian ELF")
                f.seek(0)
            if name == "build-info.txt":
                b = f.read(32769)
                require(len(b) <= 32768, "build information too large")
                info = b.decode("utf-8").splitlines()
                for key, value in {
                    "Commit": commit, "Target": "x86_64-unknown-linux-gnu",
                    "Source": "https://github.com/conefedu/purrminal/tree/" + commit,
                    "Artifact": "Linux X11 focus preview (development build, not a release)",
                }.items():
                    require([x for x in info if x.startswith(key + ":")] == [f"{key}: {value}"],
                            "incorrect or duplicate " + key)
                f.seek(0)
            out = (stage / name).open("xb") if stage is not None else None
            try:
                for block in iter(lambda: f.read(1024 * 1024), b""):
                    sha.update(block)
                    if out is not None:
                        out.write(block)
            finally:
                if out is not None:
                    out.close()
            require(sha.hexdigest() == m.group(1), "digest mismatch for " + name)
        if stage is not None:
            (stage / name).chmod(0o500 if name == "purrminal" else 0o400)
    if stage is not None:
        (stage / MANIFEST).write_bytes(manifest)
        (stage / MANIFEST).chmod(0o400)


def receipt(args):
    commit, digest = args.commit, args.manifest_sha256
    require(re.fullmatch(r"[a-f0-9]{40}", commit) and re.fullmatch(r"[a-f0-9]{64}", digest),
            "expected lowercase, full commit and manifest SHA-256")
    return commit, digest


def operate(args):
    require(sys.platform == "linux" and os.uname().machine == "x86_64" and os.geteuid() != 0,
            "requires non-root Linux x86-64")
    if args.action == "verify":
        commit, digest = receipt(args)
        validate(args.package, commit, digest)
        print(f"Verified Linux x86-64 X11 focus preview bytes: commit={commit} manifest-sha256={digest}")
        return
    prefix = args.prefix.absolute()
    if args.action == "init":
        prefix.mkdir(mode=0o700)  # No existing directories, not even empty ones.
        (prefix / "versions").mkdir(mode=0o700)
        with (prefix / MARKER).open("xb") as f:
            f.write(FORMAT)
        return
    with locked(prefix):
        versions = prefix / "versions"
        current = active(prefix)
        if args.action == "deinit":
            require(current is None and not any(versions.iterdir()), "prefix still has installed versions")
            versions.rmdir()
            (prefix / MARKER).unlink()
            prefix.rmdir()
            return
        commit, digest = receipt(args)
        target = f"versions/{commit}-{digest}"
        directory = prefix / target
        if args.action == "deactivate":
            require(current == target, "that version is not active")
            (prefix / "current").unlink()
            return
        if args.action == "install":
            with tempfile.TemporaryDirectory(prefix=".stage-", dir=versions) as work:
                stage = Path(work) / "payload"
                stage.mkdir(mode=0o700)
                validate(args.package, commit, digest, stage)
                if not os.path.lexists(directory):
                    stage.rename(directory)
        private(directory)
        validate(directory, commit, digest)
        require((directory / "purrminal").lstat().st_mode & stat.S_IXUSR, "installed ELF is not executable")
        if args.action == "remove":
            require(current != target, "cannot remove the active version")
            # No recursive removal of user-added data; only four exact, verified members.
            for name in (*FILES, MANIFEST):
                (directory / name).unlink()
            directory.rmdir()
            return
        if current != target:
            with tempfile.TemporaryDirectory(prefix=".select-", dir=versions) as work:
                link = Path(work) / "next"
                link.symlink_to(target)
                os.replace(link, prefix / "current")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="action", required=True)
    for action in ("verify", "init", "install", "activate", "deactivate", "remove", "deinit"):
        cmd = sub.add_parser(action)
        if action != "verify":
            cmd.add_argument("--prefix", type=Path, required=True, help="dedicated private prefix (new for init)")
        if action not in ("init", "deinit"):
            cmd.add_argument("--commit", required=True)
            cmd.add_argument("--manifest-sha256", required=True, help="independently trusted SHA256SUMS digest")
        if action in ("verify", "install"):
            cmd.add_argument("--package", type=Path, required=True, help="directory with exactly the four build outputs")
    try:
        operate(p.parse_args())
    except (ValueError, OSError) as e:
        p.exit(2, f"preview prefix: {e}\n")


if __name__ == "__main__":
    main()
