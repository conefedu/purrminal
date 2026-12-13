#!/usr/bin/env python3
"""Build a local macOS preview, or inspect its ZIP offline without running anything."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import posixpath
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
REPO = "https://github.com/conefedu/purrminal"
APP = "Purrminal Preview.app"
CONTENTS = APP + "/Contents/"
BIN = CONTENTS + "MacOS/purrminal"
INFO = CONTENTS + "Info.plist"
SEAL = CONTENTS + "_CodeSignature/CodeResources"
RECORD = "build-info.json"  # Outside the signed bundle: records the final signed image hash.
NOTICES = ("LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES",
           "crates/purrminal-themes/README.md", "patches/LICENSE-GPUI-APACHE-2.0.txt",
           "patches/xattr-0.2.3/LICENSE-MIT", "patches/xattr-0.2.3/LICENSE-APACHE")
TEXT = {CONTENTS + "Resources/notices/" + name: name for name in NOTICES}
TARGETS = {"arm64": ("aarch64-apple-darwin", 0x0100000C),
           "x86_64": ("x86_64-apple-darwin", 0x01000007)}
PTY_CASES = (
    "session::tests::local_pty_input_reaches_the_child",
    "session::tests::local_pty_geometry_reaches_the_child_after_grow_and_shrink",
    "session::tests::headless_pty_services_cursor_query_before_child_output",
)
LOCAL_SIGNATURE = "ad hoc; no Developer ID or notarization"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def git(*args):
    return subprocess.check_output(["git", "-C", ROOT, *args])


def source(commit, name):
    return git("cat-file", "blob", f"{commit}:{name}")


def digest(stream):
    return hashlib.file_digest(stream, "sha256").hexdigest()


def plist(version):
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version), "expected a numeric bundle version")
    return {"CFBundleInfoDictionaryVersion": "6.0", "CFBundlePackageType": "APPL",
            "CFBundleName": "Purrminal Preview", "CFBundleIdentifier": "io.github.conefedu.purrminal.preview",
            "CFBundleExecutable": "purrminal", "CFBundleVersion": version,
            "CFBundleShortVersionString": version, "NSHighResolutionCapable": True}


def version_at(commit):
    return tomllib.loads(source(commit, "Cargo.toml").decode())["package"]["version"]


def pin(commit):
    require(re.fullmatch(r"[0-9a-f]{40}", commit), "supply the full reviewed commit")
    require(git("rev-parse", "--verify", f"{commit}^{{commit}}").decode().strip() == commit,
            "expected a commit in this source checkout")


def distinct_fields(pairs):
    fields = dict(pairs)
    require(len(fields) == len(pairs), "duplicate field in build record")
    return fields


def banner_release(name, line):
    if not isinstance(line, str) or not line.isprintable():
        return None
    match = re.fullmatch(name + r" ([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
                         r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?)( \(.+\))?", line)
    if not match:
        return None
    core, _, prerelease = match[1].partition("+")[0].partition("-")
    for part in core.split("."):
        if (len(part) > 1 and part.startswith("0")) or len(part) > 20 or int(part) >= 2**64:
            return None
    if any(tag.isdigit() and tag.startswith("0") and len(tag) > 1 for tag in prerelease.split(".")):
        return None
    depth = 0
    for char in match[2] or "":
        if char == "(":
            depth += 1
        elif char == ")" and depth:
            depth -= 1
        elif not depth and char != " ":
            return None
    return match[1] if not depth else None


def rustc_report_matches(report, target):
    if not isinstance(report, str) or not report:
        return False
    lines = report.splitlines()
    release = banner_release("rustc", lines[0])
    if not release or any(re.match(r"\s*(?:rustc|cargo)(?:\s|$)", line, re.IGNORECASE) for line in lines[1:]):
        return False
    for name, value in (("host", target), ("release", release), ("binary", "rustc")):
        fields = [line for line in lines[1:] if re.match(rf"\s*{name}\s*:", line, re.IGNORECASE)]
        if fields != [f"{name}: {value}"]:
            return False
    return True


def verify(path, commit, arch, expected):
    pin(commit)
    require(re.fullmatch(r"[0-9a-f]{64}", expected), "supply the independent ZIP SHA-256")
    version = version_at(commit)
    with path.open("rb") as stream:
        require(digest(stream) == expected, "ZIP SHA-256 mismatch")
        stream.seek(0)
        with zipfile.ZipFile(stream) as z:
            require(sorted(z.namelist()) == sorted([BIN, INFO, SEAL, RECORD, *TEXT]),
                    "missing, extra or duplicate ZIP member")
            for e in z.infolist():
                mode = e.external_attr >> 16
                require(e.create_system == 3 and stat.S_ISREG(mode) and
                        stat.S_IMODE(mode) == (0o755 if e.filename == BIN else 0o644),
                        f"unexpected member type or permissions: {e.filename}")
            def small(name, limit):
                require(z.getinfo(name).file_size <= limit, f"{name} too large")
                return z.read(name)

            # This tool emits a known canonical plist. Compare bytes instead of parsing
            # arbitrary XML from a downloaded package.
            require(small(INFO, 65536) == plistlib.dumps(plist(version)), "bundle Info.plist mismatch")
            require(z.getinfo(SEAL).file_size > 0, "missing bundle seal")
            record = json.loads(small(RECORD, 65536), object_pairs_hook=distinct_fields)
            require(isinstance(record, dict), "invalid build record")
            target, cpu = TARGETS[arch]
            with z.open(BIN) as image:
                header = image.read(32)
                require(len(header) == 32 and struct.unpack_from("<II4xI", header) ==
                        (0xFEEDFACF, cpu, 2), "expected a thin Mach-O executable for " + arch)
            with z.open(BIN) as image:
                image_hash = digest(image)
            fields = {"repository": REPO, "commit": commit, "target": target, "version": version,
                      "cargo_lock_sha256": hashlib.sha256(source(commit, "Cargo.lock")).hexdigest(),
                      "executable_sha256": image_hash, "channel": "local-preview", "signature": LOCAL_SIGNATURE}
            require(set(record) == set(fields) | {"sdk", "rustc", "cargo"}, "unexpected or missing build fields")
            require(rustc_report_matches(record["rustc"], target)
                    and banner_release("cargo", record["cargo"])
                    and isinstance(record["sdk"], str) and re.fullmatch(r"[0-9]+(?:\.[0-9]+)*", record["sdk"]),
                    "missing or mismatched toolchain information")
            for key, value in fields.items():
                require(record.get(key) == value, f"build record mismatch: {key}")
            for name, original in TEXT.items():
                blob = source(commit, original)
                require(small(name, len(blob)) == blob, f"notice mismatch: {original}")


def write_zip(directory, output):
    """Stable member order, modes and ZIP timestamps, not a promise of reproducible binaries."""
    with zipfile.ZipFile(output, "x", allowZip64=True) as z:
        for name in sorted([BIN, INFO, SEAL, RECORD, *TEXT]):
            path = directory / name
            require(not path.is_symlink() and path.is_file(), f"missing regular bundle member: {name}")
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.external_attr = (stat.S_IFREG | (0o755 if name == BIN else 0o644)) << 16
            entry.file_size = path.stat().st_size
            with path.open("rb") as src, z.open(entry, "w") as dst:
                shutil.copyfileobj(src, dst)


def run(*args, check=True, **kwargs):
    return subprocess.run(args, check=check, **kwargs)


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def confirm_pty_run(log):
    """Cargo exiting zero with zero tests, a skipped case or duplicate is not a receipt."""
    tests, summaries = [], []
    with log.open(encoding="utf-8", errors="replace") as lines:
        for line in lines:
            if line.startswith("test "):
                if line.startswith("test result:"):
                    summaries.append(line.rstrip())
                else:
                    tests.append(line.rstrip())
    require(sorted(tests) == sorted(f"test {name} ... ok" for name in PTY_CASES)
            and len(summaries) == 1
            and re.fullmatch(r"test result: ok\. 3 passed; 0 failed; 0 ignored; 0 measured; "
                             r"\d+ filtered out; finished in [\d.]+s", summaries[0]),
            "expected one passing, non-ignored native test each for input, resize and cursor replies")



KEYMAP_CASES = (
    "workspace::keymap_tests::unimplemented_shortcuts_leave_input_and_supported_shortcuts_alone",
    "workspace::keymap_tests::shift_page_bindings_respect_platform_defaults_and_user_overrides",
)
SFTP_PLANNER_CASE = ("remote::sftp_panel::upload_selection::tests::"
                     "upload_selection_rejects_lossy_file_and_directory_collisions_before_queueing")
NATIVE_SUITES = {
    "app": (re.compile(r"Running unittests src/main\.rs \([^()]*[/\\]purrminal-[0-9a-f]+\)"),
            (*KEYMAP_CASES, SFTP_PLANNER_CASE)),
    "config": (re.compile(r"Running unittests src/lib\.rs \([^()]*[/\\]purrminal_config-[0-9a-f]+\)"),
               ("tests::imports_tabby_yaml", "import::hotkey_tests::copy_import_omits_only_the_target_platform_default")),
    "openssh": (re.compile(r"Running tests/openssh\.rs \([^()]*[/\\]openssh-[0-9a-f]+\)"),
                ("connection_refused_and_async_api",)),
    "live_sshd": (re.compile(r"Running tests/live_sshd\.rs \([^()]*[/\\]live_sshd-[0-9a-f]+\)"),
                  ("refused_port_is_a_network_error",)),
}
SUMMARY = re.compile(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; "
                     r"(\d+) measured; (\d+) filtered out; finished in [\d.]+s")
TEST_ID = r"[A-Za-z_][A-Za-z0-9_:]{0,200}"
TEST_ROW = re.compile(rf"test ({TEST_ID}) \.\.\. (ok|FAILED|ignored)(?:, .*)?")
PANIC = re.compile(rf"thread '({TEST_ID})'(?: \(\d+\))? panicked at (.+\.rs):([1-9]\d{{0,7}}):([1-9]\d{{0,5}}):")


def scan_cargo_log(lines, tracked=()):
    """Extract harness metadata, never forward arbitrary fixture/compiler text."""
    from collections import Counter, deque
    # Later passing targets must not evict all failure locations in a
    # --no-fail-fast run. Bound both classes of diagnostics independently.
    notes = deque(maxlen=35)
    problems = []
    omitted = 0
    failed_targets = 0
    def problem(message):
        nonlocal omitted
        if len(problems) < 100:
            problems.append(message)
        else:
            omitted += 1

    runs = {label: [] for label in NATIVE_SUITES}
    suite = listing = False
    target = block = pending = None
    failed = set()
    for raw in lines:
        line = raw.rstrip("\r\n")
        if pending:
            category = ("assert_eq!" if line.startswith("assertion `left == right` failed") else
                        "assert_ne!" if line.startswith("assertion `left != right` failed") else
                        "assert!" if line.startswith("assertion failed:") else "panic")
            problem(f"{pending}: {category}")
            pending = None
        if len(line) > 4096:
            continue
        heading = line.lstrip()
        if not suite and heading.startswith(("Running ", "Doc-tests ")):
            suite, listing, block = True, False, None
            failed.clear()
            target = None
            for label, (header, cases) in NATIVE_SUITES.items():
                if header.fullmatch(heading):
                    target = {"rows": {name: [] for name in cases}, "summary": None}
                    starts, names, outcomes = [], set(), Counter()
                    runs[label].append(target)
                    break
        elif suite and (start := re.fullmatch(r"running (\d+) tests?", line)):
            listing = True
            if target is not None:
                starts.append(start[1])
        elif suite and line in ("successes:", "failures:"):
            listing, block = False, None
        elif suite and (sm := SUMMARY.fullmatch(line)):
            result, passed, failures, ignored, measured, filtered = sm.groups()
            summary = (f"test result: {result}. {passed} passed; {failures} failed; "
                       f"{ignored} ignored; {filtered} filtered out")
            if target is not None:
                target["summary"] = sm.groups()
                target["consistent"] = (
                    starts == [str(len(names))] and len(names) == outcomes.total() and measured == "0"
                    and (passed, failures, ignored) == tuple(str(outcomes[s]) for s in ("ok", "FAILED", "ignored"))
                )
            if result != "ok" or failures != "0":
                failed_targets += 1
                problem(summary)
            elif target is not None and not target["consistent"]:
                problem("inconsistent native test counts or outcomes")
            else:
                notes.append(summary)
            suite, listing, block = False, False, None
        elif listing and (row := TEST_ROW.fullmatch(line)):
            name, status = row.groups()
            if target is not None:
                names.add(name)
                outcomes[status] += 1
                if name in target["rows"]:
                    target["rows"][name].append(status)
            if status == "FAILED":
                failed.add(name)
                problem(f"test {name} ... FAILED")
            elif name in PTY_CASES and status == "ok":
                notes.append(f"test {name} ... ok")
        elif suite and not listing and (group := re.fullmatch(rf"---- ({TEST_ID}) stdout ----", line)):
            block = group[1] if group[1] in failed else None
        elif block and (panic := PANIC.fullmatch(line)) and panic[1] == block:
            # Rust normally emits a repo-relative location. Don't disclose an
            # arbitrary path (including a host path or dependency source tree).
            loc = panic[2]
            # A Rust #[path] include from a sibling crate may retain ../ in
            # its location. Never resolve against the filesystem or print the
            # raw path: only accept a known, repository-relative source file.
            if loc.startswith("crates/") and re.fullmatch(r"[A-Za-z0-9_./-]+", loc):
                loc = posixpath.normpath(loc)
            if loc in tracked:
                pending = f"{block} at {loc}:{panic[3]}:{panic[4]}"
        elif not suite and (error := re.match(r"^error(?:\[(E\d{4})\])?:", line)):
            problem("Cargo/compiler error" + (f" {error[1]}" if error[1] else ""))
        elif not suite and line.startswith(("ld: ", "clang: error:")):
            problem("native linker/compiler diagnostic")
    if pending:
        problem(f"{pending}: panic")
    if omitted:
        problems.append(f"{omitted} additional failure diagnostics omitted")
    return [*problems, *notes], runs, failed_targets


def confirm_workspace_run(log):
    """Use the unfiltered native suites themselves, not targeted re-runs."""
    with log.open(encoding="utf-8", errors="replace") as lines:
        _, runs, failed_targets = scan_cargo_log(lines)
    require(failed_targets == 0, "workspace transcript contains a failed test target")
    for label, (_, cases) in NATIVE_SUITES.items():
        require(len(runs[label]) == 1 and runs[label][0]["summary"],
                f"missing or ambiguous native {label} test target")
        target = runs[label][0]
        outcome, passed, failures, ignored, _, filtered = target["summary"]
        require(target["consistent"], f"inconsistent native {label} test counts or outcomes")
        require(outcome == "ok" and failures == filtered == "0" and int(passed) >= len(cases)
                and all(target["rows"][name] == ["ok"] for name in cases),
                f"expected named tests to pass exactly once in the unfiltered native {label} suite")
        for name in cases:
            print(f"macOS receipt: native {label} test {name} ... ok", flush=True)
        print(f"macOS receipt: native {label} target {passed} passed, 0 failed, {ignored} ignored.", flush=True)


def diagnose(out):
    tracked = {name.decode("ascii") for name in git("ls-files", "-z", "--", "*.rs").split(b"\0")
               if re.fullmatch(rb"[A-Za-z0-9_./-]+\.rs", name)}
    for filename in ("build.log", "pty.log", "tests.log"):
        path = out / filename
        if not path.is_file() or path.is_symlink():
            continue
        with path.open(encoding="utf-8", errors="replace") as lines:
            notes, runs, _ = scan_cargo_log(lines, tracked)
        for note in notes:
            print(f"{filename}: {note}")
        for label, targets in runs.items():
            for target in targets:
                for name, statuses in target["rows"].items():
                    if len(statuses) == 1:
                        print(f"{filename}: native {label} test {name} ... {statuses[0]}")


def build(commit, out):
    require(sys.platform == "darwin", "build requires a native Mac; offline verify works on other platforms")
    arch = platform.machine()
    require(arch in TARGETS and output("/usr/sbin/sysctl", "-in", "sysctl.proc_translated") in ("", "0"),
            "use a native arm64 or x86_64 shell, not Rosetta")
    target = TARGETS[arch][0]
    pin(commit)
    require(git("rev-parse", "HEAD").decode().strip() == commit, "HEAD differs from the reviewed commit")
    rust = output("rustc", "-vV")
    require(rustc_report_matches(rust, target), "expected a Rust host and version matching the compiler report")
    sdk = output("xcrun", "--sdk", "macosx", "--show-sdk-version")
    for tool in ("metal", "metallib"):
        output("xcrun", "--sdk", "macosx", "--find", tool)
    out = out.absolute()
    require(out.resolve() != ROOT and ROOT not in out.resolve().parents, "use a new output directory outside the checkout")
    out.mkdir()  # Never replace any prior run, including a failed one.
    version = version_at(commit)
    with tempfile.TemporaryDirectory(dir=out, prefix=".build-") as tmp:
        work = Path(tmp)
        src = work / "source"
        src.mkdir()
        # Build the committed tree; ignored/untracked/generated inputs from a developer
        # checkout, and the developer's own build directory, do not enter the preview.
        archive = work / "source.tar"
        run("git", "-C", ROOT, "archive", "--format=tar", "-o", archive, commit)
        run("tar", "-xf", archive, "-C", src)
        env = os.environ.copy()
        state = work / "test-state"
        state.mkdir()
        for key, name in (("CONFIG", "config.toml"), ("SESSION", "session.toml"),
                          ("RECENT", "recent.tsv"), ("VAULT", "vault")):
            env["PURRMINAL_" + key] = str(state / name)
        env.pop("PURRMINAL_VAULT_PASSPHRASE", None)
        env.pop("PURRMINAL_UI_PROBE", None)
        env["CARGO_TARGET_DIR"] = str(work / "target")
        flags = ["--locked", "--release", "--target", target]
        print(f"Building the native application; log: {out / 'build.log'}", flush=True)
        with (out / "build.log").open("wb") as f:
            run("cargo", "build", *flags, "-p", "purrminal", "--bin", "purrminal", cwd=src, env=env,
                stdout=f, stderr=subprocess.STDOUT)
        stage = work / "stage"
        exe = stage / BIN
        exe.parent.mkdir(parents=True)
        shutil.copyfile(work / "target" / target / "release" / "purrminal", exe)
        exe.chmod(0o755)
        require(output("xcrun", "lipo", "-archs", exe) == arch, "unexpected native architecture")
        libs = output("xcrun", "otool", "-L", exe).splitlines()[1:]
        require(libs and all(line.strip().startswith(("/System/Library/", "/usr/lib/")) for line in libs),
                "non-system linked library found; not a self-contained preview")
        print(f"macOS receipt: native release executable, {arch}, system libraries only.", flush=True)
        # Confirm these child-observed gates before the broader suite. A later
        # failure still prevents packaging and does not invalidate a named test.
        pty_log = out / "pty.log"
        with pty_log.open("wb") as f:
            run("cargo", "test", *flags, "-p", "purrminal", "--bin", "purrminal", "--",
                "--exact", *PTY_CASES, "--test-threads=1", "--color", "never",
                cwd=src, env=env, stdout=f, stderr=subprocess.STDOUT)
        confirm_pty_run(pty_log)
        print("macOS receipt: child-acknowledged input, grow/shrink and cursor replies, 3/3.", flush=True)
        log = out / "tests.log"
        print(f"Running locked release workspace tests; log: {log}", flush=True)
        with log.open("wb") as f:
            # Continue across failing test executables to preserve later evidence;
            # run() still raises on any nonzero Cargo exit before a bundle is signed.
            run("cargo", "test", *flags, "--workspace", "--no-fail-fast", "--", "--color", "never", cwd=src, env=env,
                stdout=f, stderr=subprocess.STDOUT)
        confirm_workspace_run(log)
        print("macOS receipt: locked release workspace test command passed.", flush=True)
        (stage / INFO).write_bytes(plistlib.dumps(plist(version)))
        for name, original in TEXT.items():
            p = stage / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(source(commit, original))
        # Ad hoc for local use only; never select a Developer ID, notarize, or publish.
        run("/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none", stage / APP)
        with exe.open("rb") as f:
            image_hash = digest(f)
        record = {"channel": "local-preview", "repository": REPO, "commit": commit,
                  "version": version, "target": target, "sdk": sdk, "rustc": rust, "cargo": output("cargo", "-V"),
                  "cargo_lock_sha256": hashlib.sha256(source(commit, "Cargo.lock")).hexdigest(),
                  "executable_sha256": image_hash, "signature": LOCAL_SIGNATURE}
        (stage / RECORD).write_text(json.dumps(record, sort_keys=True, indent=2) + "\n", encoding="utf-8")
        name = f"purrminal-preview-{commit[:12]}-macos-{arch}.zip"
        candidate = work / name
        write_zip(stage, candidate)
        with candidate.open("rb") as f:
            archive_hash = digest(f)
        verify(candidate, commit, arch, archive_hash)
        # Test the just-created archive after unpacking, not merely its build-tree binary.
        unpacked = work / "unpacked"
        run("/usr/bin/ditto", "-x", "-k", candidate, unpacked)
        run("/usr/bin/codesign", "--verify", "--strict", unpacked / APP)
        # Validate the unpacked bytes with only OS library resolution / private
        # settings. Do not pass through developer DYLD_*, profiles or vault data.
        cli_env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C", "HOME": str(state),
                   "TMPDIR": str(state), "PURRMINAL_CONFIG": str(state / "empty.toml")}
        cli = dict(cwd=unpacked, env=cli_env, capture_output=True, text=True, timeout=30)
        result = run(unpacked / BIN, "--help", **cli)
        require(result.stdout.startswith("usage: purrminal ") and "--import-tabby-layout" in result.stdout,
                "packaged binary --help did not return expected usage")
        missing = run(unpacked / BIN, "--profile", "preview:absent", check=False, **cli)
        require(missing.returncode == 2 and 'Unknown profile "preview:absent".' in missing.stderr.splitlines(),
                "unpacked binary did not reject the missing profile with exit 2")
        with (work / "digest").open("x", encoding="ascii") as f:
            f.write(f"{archive_hash}  {name}\n")
        os.link(candidate, out / name)
        os.link(work / "digest", out / (name + ".sha256"))
        print("macOS receipt: unpacked ad hoc seal, CLI help and missing-profile exit 2 verified.", flush=True)
        print(out / name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    builder = commands.add_parser("build", help="build, test and package on a native Mac")
    builder.add_argument("--output", type=Path, required=True)
    reader = commands.add_parser("verify", help="read-only ZIP checks; never extract or execute downloaded code")
    reader.add_argument("zip", type=Path)
    reader.add_argument("--arch", choices=TARGETS, required=True)
    reader.add_argument("--sha256", required=True)
    for sub in (builder, reader):
        sub.add_argument("--commit", required=True)
    diagnostic = commands.add_parser("diagnose", help="print value-free metadata from local build logs")
    diagnostic.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "build":
            build(args.commit.lower(), args.output)
        elif args.command == "diagnose":
            diagnose(args.output)
        else:
            verify(args.zip, args.commit.lower(), args.arch, args.sha256.lower())
            print("macOS preview ZIP structure and provenance matched (not a native run or signature verification).")
    except (OSError, ValueError, RuntimeError, EOFError, TypeError, KeyError,
            zipfile.BadZipFile, subprocess.SubprocessError) as e:
        parser.exit(1, f"macOS preview {args.command} failed: {e}\n")


if __name__ == "__main__":
    main()
