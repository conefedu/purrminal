"""Static recipient preflight for one trusted dynamic x86-64 GNU/Linux ELF."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import stat
import struct
import subprocess
import sys
from collections import defaultdict
from dataclasses import dataclass


CLEAN = {"LC_ALL": "C", "PATH": "/usr/bin:/bin"}
INTERP = "/lib64/ld-linux-x86-64.so.2"
DIRS = tuple(Path(p) for p in ("/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu",
                               "/lib64", "/usr/lib64", "/lib", "/usr/lib"))
NAME = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.+-]*\Z")


class Reject(ValueError):
    pass


def check(ok, message):
    if not ok:
        raise Reject(message)


def tool(argv, fds=()):
    proc = subprocess.run(argv, env=CLEAN, stdin=subprocess.DEVNULL, capture_output=True,
                          pass_fds=fds, timeout=30, cwd="/")
    check(proc.returncode == 0 and not proc.stderr.strip(), f"{argv[0]} could not inspect input cleanly")
    return proc.stdout.decode("utf-8", errors="strict")


def host_baseline():
    check(sys.platform == "linux" and platform.machine() == "x86_64", "need native Linux x86_64")
    release = platform.freedesktop_os_release()
    libc = (os.confstr("CS_GNU_LIBC_VERSION") or "").split()
    check(release.get("ID") in ("debian", "ubuntu") and len(libc) == 2 and libc[0] == "glibc",
          "only Debian/Ubuntu x86-64 glibc recipients are modeled")
    return f"{release['ID']}:{release['VERSION_ID']}:{libc[1]}"


@dataclass
class Object:
    needed: list
    soname: list
    interp: list
    versions: dict           # provider -> [(version, weak version requirement)]
    definitions: set


def metadata(file, digest=None):
    fd = os.open(file, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        before = os.fstat(fd)
        check(stat.S_ISREG(before.st_mode), "input is not a regular file")
        if digest is not None:
            h = hashlib.sha256()
            for chunk in iter(lambda: stream.read(1 << 20), b""):
                h.update(chunk)
            check(h.hexdigest() == digest, "artifact SHA-256 differs from trusted digest")
            stream.seek(0)
        header = stream.read(24)
        check(header[:7] == b"\x7fELF\x02\x01\x01" and len(header) == 24
              and header[7] in (0, 3), "expected little-endian Linux ELF64")
        kind, machine = struct.unpack_from("<HH", header, 16)
        check(machine == 62 and (kind in (2, 3) if digest else kind == 3), "wrong ELF type or architecture")
        output = tool(["/usr/bin/readelf", "-WldV", "--", f"/proc/self/fd/{fd}"], (fd,))
        after = os.fstat(fd)
        check((before.st_ctime_ns, before.st_size) == (after.st_ctime_ns, after.st_size),
              "ELF changed during inspection")
    tags = defaultdict(list)
    for key, value in re.findall(r"^\s*0x[0-9a-fA-F]+ \((\w+)\)\s+(.*)$", output, re.M):
        tags[key].append(value)
    check("STRTAB" in tags and "NULL" in tags, "expected a dynamic ELF")
    unsupported = set(tags) & {"RPATH", "RUNPATH", "AUDIT", "DEPAUDIT", "FILTER", "AUXILIARY", "CONFIG"}
    check(not unsupported, f"embedded search path or nonstandard loader tag: {sorted(unsupported)}")
    check(not any("NODEFLIB" in f.split() for f in tags["FLAGS_1"]), "NODEFLIB not supported")

    def names(tag, label):
        out = []
        for value in tags[tag]:
            match = re.fullmatch(re.escape(label) + r": \[([^\]]+)\]", value)
            check(match and NAME.fullmatch(match[1]), f"nonstandard {tag} (not a plain SONAME)")
            out.append(match[1])
        return out

    needed = names("NEEDED", "Shared library")
    versions, counts, definitions = {}, {}, set()
    current = None
    for line in output.splitlines():
        if match := re.fullmatch(r"\s*\w+: Version: 1\s+File: (\S+)\s+Cnt: (\d+)", line):
            current = match[1]
            check(current in needed and current not in versions, "unrecognised/duplicate version provider")
            versions[current] = []
            counts[current] = int(match[2])
        elif match := re.fullmatch(r"\s*\w+:\s+Name: (\S+)\s+Flags: (\S+)\s+Version: \d+", line):
            check(current is not None and match[2] in ("none", "WEAK"), "unknown version requirement")
            versions[current].append((match[1], match[2] == "WEAK"))
        elif match := re.fullmatch(r"\s*\w+: Rev: 1\s+Flags: .+?\s+Index: \d+\s+Cnt: \d+\s+Name: (\S+)", line):
            definitions.add(match[1])
    for tag, data in (("VERNEED", versions), ("VERDEF", definitions)):
        check((tag in tags) == bool(data) and tags.get(tag + "NUM", ["0"]) == [str(len(data))],
              f"incomplete {tag} metadata")
    check(all(len(versions[p]) == n for p, n in counts.items()), "incomplete version requirement list")
    interp = re.findall(r"^\s*\[Requesting program interpreter: ([^\]]+)\]$", output, re.M)
    return Object(needed, names("SONAME", "Library soname"), interp, versions, definitions)


def provider_map():
    preload = Path("/etc/ld.so.preload")
    check(not preload.exists() or not any(line.partition("#")[0].strip()
          for line in preload.read_text().splitlines()), "baseline has a system preload")
    providers = defaultdict(list)
    for line in tool(["/sbin/ldconfig", "-p"]).splitlines():
        if match := re.fullmatch(r"\s*(\S+) \(([^)]+)\) => (/.+)", line):
            if "x86-64" in [x.strip() for x in match[2].split(",")]:
                providers[match[1]].append((match[2], Path(match[3])))
    check("libc.so.6" in providers, "no compatible x86-64 system cache")
    return providers


def resolve(name, providers):
    # Strict base system directories only. Never search cwd, LD_* or build trees.
    allowed = {d.resolve() for d in DIRS}
    paths = set()
    check(providers.get(name), f"missing or ambiguous system provider for {name}")
    for flags, path in providers[name]:
        check(flags == "libc6,x86-64" and path.parent in DIRS and path.name == name,
              f"nonstandard or hwcaps cache entry for {name}")
        paths.add(path.resolve(strict=True))
    for directory in DIRS:
        check(not any((directory / "glibc-hwcaps").glob("*/" + name)), f"hwcaps override for {name}")
        candidate = directory / name
        if candidate.exists():
            paths.add(candidate.resolve(strict=True))
    check(len(paths) == 1, f"missing or ambiguous system provider for {name}")
    path = paths.pop()
    check(path.parent in allowed, f"provider for {name} points outside system library directories")
    return path


def numeric(name):
    match = re.fullmatch(r"GLIBC_(\d+(?:\.\d+)+)", name)
    return tuple(map(int, match[1].split("."))) if match else ()


def version_check(consumer, provider, wanted, available):
    missing_weak = []
    for name, weak in wanted:
        if name not in available:
            check(weak, f"{consumer} needs unavailable {name} from {provider}")
            missing_weak.append(f"{consumer}:{provider}:{name}")
    return missing_weak


def inspect(path, digest, baseline, revision, profile):
    check(re.fullmatch(r"[0-9a-f]{64}", digest), "expected a full lowercase trusted SHA-256")
    check((revision is None and profile != "normal-release") or
          re.fullmatch(r"[0-9a-f]{40}", revision or ""), "expected a full trusted source revision")
    actual = host_baseline()
    check(baseline == actual, f"recipient differs from requested baseline (actual {actual})")
    main = metadata(path, digest)
    check(main.interp == [INTERP] and main.needed and not main.soname, "not a normal dynamic application ELF")
    providers = provider_map()
    names = [Path(INTERP).name] + main.needed
    objects = {}
    locations = {}
    while names:
        name = names.pop()
        if name in objects:
            continue
        check(len(objects) < 256, "dependency closure exceeds preflight limit")
        lib = resolve(name, providers)
        if name == Path(INTERP).name:
            check(lib == Path(INTERP).resolve(strict=True), "interpreter/provider mismatch")
        obj = metadata(lib)
        check(obj.soname == [name] and obj.interp in ([], [INTERP]), f"unexpected ELF provider for {name}")
        objects[name] = obj
        locations[name] = str(lib)
        names.extend(obj.needed)
    missing_weak = []
    for consumer, obj in [("artifact", main), *objects.items()]:
        for provider, wanted in obj.versions.items():
            missing_weak.extend(version_check(consumer, provider, wanted, objects[provider].definitions))
    versions = {strength: sorted({v for wants in main.versions.values() for v, w in wants
                                  if w == is_weak and numeric(v)}, key=numeric)
                for strength, is_weak in (("required", False), ("weak", True))}
    return {"result": "static-needed-and-version-preflight-only", "baseline": actual,
            "source_commit_as_supplied": revision, "profile_as_supplied": profile, "sha256": digest,
            "direct_needed": main.needed, "artifact_numeric_glibc_nodes": versions,
            "missing_optional_version_nodes": sorted(missing_weak), "system_providers": locations}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("elf", type=Path)
    p.add_argument("--sha256", required=True)
    p.add_argument("--commit", help="Trusted release-receipt revision (required for normal-release)")
    p.add_argument("--profile", choices=("normal-release", "development-control", "fixture"), required=True)
    p.add_argument("--baseline", required=True, help="Expected OS ID:VERSION_ID:glibc, e.g. debian:13:2.41")
    args = p.parse_args()
    try:
        report = inspect(args.elf, args.sha256, args.baseline, args.commit, args.profile)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
        p.exit(1, f"Linux ELF preflight rejected: {e}\n")
    print(json.dumps(report, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
