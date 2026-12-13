#!/usr/bin/env python3
"""Fixture tests for the private macOS preview. No Apple tools or runnable Mach-O image used."""
import hashlib
import importlib.util
import json
from contextlib import redirect_stdout
import io
from pathlib import Path
import plistlib
import stat
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import warnings
import zipfile

SCRIPT = Path(__file__).with_name("macos-preview.py").resolve()
# A real macOS app test, not the Linux-only companion that creates raw
# non-Unicode filenames on disk. Keep the expected Cargo name independent
# of the packager so a typo cannot update the fixture and gate together.
PLANNER_TEST = ("remote::sftp_panel::upload_selection::tests::"
                "upload_selection_rejects_lossy_file_and_directory_collisions_before_queueing")
spec = importlib.util.spec_from_file_location("mac_preview", SCRIPT)
preview = importlib.util.module_from_spec(spec)
# Import without writing __pycache__ into the checkout.
sys.dont_write_bytecode = True
spec.loader.exec_module(preview)


def compiler_report(target, release="1.89.0"):
    return (f"rustc {release} (aaaaaaaaa 2025-08-01)\nbinary: rustc\n"
            f"host: {target}\nrelease: {release}\nLLVM version: 20.1.7")


def image(cpu, kind=2):
    return struct.pack("<8I", 0xFEEDFACF, cpu, 0, kind, 0, 0, 0, 0) + b"fixture only"


def sha(data):
    return hashlib.sha256(data).hexdigest()


class MacPreview(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.commit = preview.git("rev-parse", "HEAD").decode().strip()

    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.path = self.root / "preview.zip"
        self.arch = "arm64"
        self.target, self.cpu = preview.TARGETS[self.arch]
        self.version = preview.version_at(self.commit)
        self.files = {name: preview.source(self.commit, original) for name, original in preview.TEXT.items()}
        self.files[preview.INFO] = plistlib.dumps(preview.plist(self.version))
        self.files[preview.BIN] = image(self.cpu)
        self.files[preview.SEAL] = b"fixture only, not a code signature"
        self.record = {"channel": "local-preview", "repository": preview.REPO,
                       "version": self.version, "commit": self.commit, "target": self.target,
                       "cargo_lock_sha256": sha(preview.source(self.commit, "Cargo.lock")),
                       "executable_sha256": sha(self.files[preview.BIN]), "signature": preview.LOCAL_SIGNATURE,
                       "sdk": "15.5", "cargo": "cargo 1.89.0", "rustc": compiler_report(self.target)}

    def bundle(self, *, duplicate=False, bin_mode=stat.S_IFREG | 0o755):
        self.files[preview.RECORD] = json.dumps(self.record).encode()
        with zipfile.ZipFile(self.path, "w") as z:
            for name, data in self.files.items():
                e = zipfile.ZipInfo(name)
                e.create_system = 3
                e.external_attr = (bin_mode if name == preview.BIN else (stat.S_IFREG | 0o644)) << 16
                z.writestr(e, data)
            if duplicate:
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", UserWarning)
                    z.writestr(preview.RECORD, b"extra")

    def check(self, error=None, *, digest=None, arch=None):
        cmd = [sys.executable, SCRIPT, "verify", self.path, "--commit", self.commit,
               "--sha256", digest or sha(self.path.read_bytes()), "--arch", arch or self.arch]
        result = subprocess.run(cmd, cwd=self.root, capture_output=True, text=True)
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("not a native run", result.stdout)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            self.assertNotIn("PRIVATE", result.stderr + result.stdout)
        self.assertEqual(list(self.root.iterdir()), [self.path])

    def test_cross_platform_reader_for_each_arch_and_independent_hash(self):
        for arch, (target, cpu) in preview.TARGETS.items():
            self.files[preview.BIN] = image(cpu)
            self.record.update(target=target, rustc=compiler_report(target), executable_sha256=sha(self.files[preview.BIN]))
            self.bundle()
            self.check(arch=arch)
        self.check("ZIP SHA-256", digest="0" * 64)

    def test_rustc_report_requires_one_host_matching_the_binary(self):
        host = f"host: {self.target}"
        other = "host: x86_64-apple-darwin"
        for report in (None, "", other, f"{host}\n{host}", f"{other}\n{host}",
                       f"{host}\n{other}", f"{host}\n  HOST : x86_64-apple-darwin"):
            with self.subTest(report=report):
                self.record["rustc"] = None if report is None else compiler_report(self.target).replace(host, report)
                self.bundle()
                self.check("toolchain information")

    def test_toolchain_captures_are_single_and_consistent(self):
        host = f"host: {self.target}"
        report = self.record["rustc"]
        for field, values in (
            ("rustc", [host, f"rustc 1.89.0\n{host}", report.splitlines()[0],
                       report.replace("release: 1.89.0", "release: 1.87.0"),
                       report + "\nrelease: 1.89.0", report + "\n RELEASE : PRIVATE",
                       report + "\nrustc 1.89.1", report + "\n CARGO 1.89.1",
                       report.replace("binary: rustc", "binary: other"), report + "\n BINARY : rustc",
                       report.replace("2025-08-01)", "2025-08-01) rustc 1.90.0 (PRIVATE)")]),
            ("cargo", ["cargo ", "cargo PRIVATE", "cargo 1.89.0\ncargo 1.87.0",
                       "cargo 1.89.0 (vendor) cargo 1.87.0 (PRIVATE)"]),
            ("sdk", ["15.5\n16.1", "PRIVATE", 15.5]),
        ):
            saved = self.record[field]
            for bad in values:
                with self.subTest(field=field, bad=bad):
                    self.record[field] = bad
                    self.bundle()
                    self.check("toolchain information")
            self.record[field] = saved

    def test_release_requires_canonical_numbers_in_rustc_and_cargo(self):
        for bad in ("01.2.3", "1.02.3", "1.2.03", "1.2.3-beta.02", "18446744073709551616.1.0"):
            for field in ("rustc", "cargo"):
                with self.subTest(field=field, bad=bad):
                    self.record.update(rustc=compiler_report(self.target), cargo="cargo 1.89.0")
                    self.record[field] = compiler_report(self.target, bad) if field == "rustc" else f"cargo {bad}"
                    self.bundle()
                    self.check("toolchain information")

    def test_toolchain_captures_allow_different_releases_and_vendor_descriptions(self):
        for release in ("1.91.0-beta.3", "1.91.0-nightly", "1.91.0-dev", "1.91.0-beta.02a+vendor.02",
                        "1.91.0-18446744073709551616", "18446744073709551615.0.0"):
            self.record.update(rustc=compiler_report(self.target, release),
                               cargo="cargo 1.90.0 (bbbbbbbbb 2025-09-10) (vendor (build))", sdk="26.0.1")
            self.bundle()
            self.check()

    def test_ambiguous_rustc_host_stops_before_staging(self):
        out = self.root / "ambiguous-host"
        with self.assertRaisesRegex(ValueError, "Rust host"):
            self.fake_build(out, rustc=compiler_report(self.target) + "\nhost: x86_64-apple-darwin")
        self.assertFalse(out.exists())

    def test_architecture_not_just_label_or_digest(self):
        for data in (image(0x01000007), image(self.cpu, kind=6), b"\xca\xfe\xba\xbe" + bytes(32)):
            with self.subTest(data=data[:16]):
                self.files[preview.BIN] = data
                self.record["executable_sha256"] = sha(data)
                self.bundle()
                self.check("Mach-O")

    def test_member_list_and_usable_executable(self):
        self.bundle(duplicate=True)
        self.check("ZIP member")
        for mode in (stat.S_IFREG | 0o644, stat.S_IFLNK | 0o755):
            self.bundle(bin_mode=mode)
            self.check("type or permissions")
        self.files.pop(preview.SEAL)
        self.bundle()
        self.check("ZIP member")

    def test_record_and_notice_match_reviewed_sources(self):
        for key in ("commit", "executable_sha256", "cargo_lock_sha256", "target", "signature"):
            saved = self.record[key]
            self.record[key] = "changed"
            self.bundle()
            self.check(f"mismatch: {key}")
            self.record[key] = saved
        self.files[preview.CONTENTS + "Resources/notices/LICENSE-MIT"] = b"changed"
        self.bundle()
        self.check("notice mismatch")

    def test_plist_must_launch_the_right_executable(self):
        props = preview.plist(self.version)
        props["CFBundleExecutable"] = "another-program"
        self.files[preview.INFO] = plistlib.dumps(props)
        self.bundle()
        self.check("Info.plist mismatch")

    def fake_build(self, out, *, pty=True, workspace_ok=True, external_lib=False,
                   help_text="usage: purrminal [--help] [--import-tabby-layout]",
                   missing_code=2, missing_error='Unknown profile "preview:absent".',
                   signature_ok=True, workspace_transcript=None, rustc=None):
        operations = []
        def fake_output(*args):
            cmd = tuple(str(a) for a in args)
            if cmd[0] == "/usr/sbin/sysctl":
                return "0"
            if cmd == ("rustc", "-vV"):
                return rustc if rustc is not None else compiler_report(self.target)
            if cmd == ("cargo", "-V"):
                return "cargo 1.89.0"
            if cmd == ("xcrun", "--sdk", "macosx", "--show-sdk-version"):
                return "15.5"
            if cmd[:2] == ("xcrun", "--sdk"):
                return "fixture"
            if cmd[:3] == ("xcrun", "lipo", "-archs"):
                return self.arch
            if cmd[:3] == ("xcrun", "otool", "-L"):
                lib = "/fixture/developer/lib.dylib" if external_lib else "/usr/lib/libSystem.B.dylib"
                return f"{cmd[3]}:\n\t{lib} (compatibility version 1.0.0, current version 1.2.3)"
            self.fail(cmd)
        real_run = preview.run

        def fake_run(*args, **kwargs):
            cmd = tuple(str(a) for a in args)
            if cmd[0] in ("git", "tar"):
                return real_run(*args, **kwargs)
            if cmd[:2] in (("cargo", "test"), ("cargo", "build")):
                self.assertIn("--locked", cmd)
                self.assertIn("--release", cmd)
                self.assertEqual(cmd[cmd.index("--target") + 1], self.target)
                self.assertTrue((kwargs["cwd"] / "Cargo.toml").is_file())
                if cmd[1] == "test" and "--workspace" in cmd:
                    self.assertEqual(operations, ["build", "pty"])
                    self.assertEqual(cmd[cmd.index("--workspace"):],
                                     ("--workspace", "--no-fail-fast", "--", "--color", "never"))
                    kwargs["stdout"].write((workspace_transcript if workspace_transcript is not None
                                            else self.workspace_record() + self.config_record()
                                            + self.refusal_records()).encode())
                    if not workspace_ok:
                        raise subprocess.CalledProcessError(101, args)
                    operations.append("workspace")
                elif cmd[1] == "test":
                    self.assertEqual(operations, ["build"])
                    self.assertEqual(cmd[cmd.index("--") + 1:], ("--exact", *preview.PTY_CASES,
                                     "--test-threads=1", "--color", "never"))
                    cases = preview.PTY_CASES if pty else preview.PTY_CASES[:1]
                    kwargs["stdout"].write("".join(f"test {case} ... ok\n" for case in cases).encode())
                    kwargs["stdout"].write(self.summary(len(cases)).encode())
                    operations.append("pty")
                else:
                    self.assertEqual(operations, [])
                    operations.append("build")
                    binary = Path(kwargs["env"]["CARGO_TARGET_DIR"]) / self.target / "release/purrminal"
                    binary.parent.mkdir(parents=True)
                    binary.write_bytes(image(self.cpu))
            elif cmd[:4] == ("/usr/bin/codesign", "--force", "--sign", "-"):
                self.assertEqual(operations, ["build", "pty", "workspace"])
                seal = Path(cmd[-1]) / "Contents/_CodeSignature/CodeResources"
                seal.parent.mkdir()
                seal.write_bytes(b"fixture, not a signature")
            elif cmd[:3] == ("/usr/bin/ditto", "-x", "-k"):
                # Read only the fixture binary from the newly produced ZIP.
                with zipfile.ZipFile(cmd[3]) as z:
                    binary = Path(cmd[4]) / preview.BIN
                    binary.parent.mkdir(parents=True)
                    binary.write_bytes(z.read(preview.BIN))
            elif cmd[:3] == ("/usr/bin/codesign", "--verify", "--strict"):
                self.assertIn("unpacked", Path(cmd[3]).parts)
                if not signature_ok:
                    raise subprocess.CalledProcessError(1, args)
            elif len(cmd) == 2 and cmd[-1] == "--help":
                self.assertIn("unpacked", Path(cmd[0]).parts)
                self.assertEqual(Path(cmd[0]).read_bytes(), image(self.cpu))
                self.assertEqual(kwargs["env"]["PATH"], "/usr/bin:/bin:/usr/sbin:/sbin")
                self.assertTrue(Path(kwargs["env"]["PURRMINAL_CONFIG"]).is_relative_to(self.root))
                self.assertFalse(any(k.startswith("DYLD_") for k in kwargs["env"]))
                return subprocess.CompletedProcess(args, 0, help_text, "")
            elif cmd[1:] == ("--profile", "preview:absent"):
                self.assertIn("unpacked", Path(cmd[0]).parts)
                self.assertFalse(kwargs["check"])
                return subprocess.CompletedProcess(args, missing_code, "", missing_error)
            else:
                self.fail(cmd)

        with mock.patch.object(preview.sys, "platform", "darwin"), \
                mock.patch.object(preview.platform, "machine", return_value=self.arch), \
                mock.patch.object(preview, "output", side_effect=fake_output), \
                mock.patch.object(preview, "run", side_effect=fake_run), redirect_stdout(io.StringIO()):
            preview.build(self.commit, out)

    def test_packager_produces_checked_zip_without_overwrite(self):
        out = self.root / "new output"
        self.fake_build(out)
        artifact, = out.glob("*.zip")
        self.assertEqual((out / (artifact.name + ".sha256")).read_text(),
                         f"{sha(artifact.read_bytes())}  {artifact.name}\n")
        preview.verify(artifact, self.commit, self.arch, sha(artifact.read_bytes()))
        with self.assertRaises(FileExistsError):
            self.fake_build(out)
        self.assertTrue(artifact.is_file())

    def test_failed_native_evidence_never_creates_a_zip(self):
        for changes in (dict(pty=False), dict(workspace_ok=False), dict(external_lib=True), dict(signature_ok=False),
                        dict(help_text=""), dict(missing_code=0), dict(missing_error="different error")):
            with self.subTest(changes=changes):
                out = self.root / next(iter(changes))
                with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                    self.fake_build(out, **changes)
                self.assertEqual(list(out.glob("*.zip*")), [])

    @staticmethod
    def summary(n):
        return f"test result: ok. {n} passed; 0 failed; 0 ignored; 0 measured; 100 filtered out; finished in 0.01s\n"

    def test_native_pty_receipts_are_exact_named_and_not_skipped(self):
        path = self.root / "pty.log"
        good = [f"test {name} ... ok\n" for name in preview.PTY_CASES]
        summary = self.summary(3)
        path.write_text("".join(reversed(good)) + summary)
        preview.confirm_pty_run(path)
        for bad in ([], good, good + [self.summary(0)], good + [summary, summary], good[:2] + [summary],
                    good[:2] + [good[0], summary], good + [good[0], summary],
                    good[:2] + [good[2].replace(" ... ok", " ... ignored"), summary],
                    good + [summary.replace("0 failed", "1 failed")]):
            with self.subTest(bad=bad):
                path.write_text("".join(bad))
                with self.assertRaisesRegex(ValueError, "native test each"):
                    preview.confirm_pty_run(path)


    @staticmethod
    def workspace_record(rows=None, *, target="purrminal", summary=None):
        if rows is None:
            rows = [f"test {name} ... ok" for name in (*preview.KEYMAP_CASES, PLANNER_TEST)]
        return ("     Running unittests src/main.rs (/tmp/private/target/release/deps/" + target + "-abc123)\n"
                + "\nrunning 3 tests\n" + "\n".join(rows) + "\n"
                + (summary or "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; "
                              "0 filtered out; finished in 0.03s") + "\n")

    @staticmethod
    def config_record():
        cases = ("tests::imports_tabby_yaml", "import::hotkey_tests::copy_import_omits_only_the_target_platform_default")
        return ("     Running unittests src/lib.rs (/tmp/private/target/release/deps/purrminal_config-abc123)\n"
                "running 2 tests\n" + "".join(f"test {case} ... ok\n" for case in cases) +
                "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s\n")

    @staticmethod
    def integration_record(name, case):
        return (f"     Running tests/{name}.rs (/tmp/private/target/release/deps/{name}-abc123)\n"
                f"running 1 test\ntest {case} ... ok\n"
                "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s\n")

    def refusal_records(self):
        return (self.integration_record("openssh", "connection_refused_and_async_api")
                + self.integration_record("live_sshd", "refused_port_is_a_network_error"))

    def test_workspace_requires_both_refusal_cases_in_their_integration_targets(self):
        path = self.root / "tests.log"
        others = self.workspace_record() + self.config_record()
        ssh_case = "connection_refused_and_async_api"
        remote_case = "refused_port_is_a_network_error"
        ssh = self.integration_record("openssh", ssh_case)
        remote = self.integration_record("live_sshd", remote_case)
        for bad in (ssh, remote, ssh + remote + remote,
                    ssh.replace("tests/openssh.rs", "tests/other.rs") + remote,
                    ssh + remote.replace("/live_sshd-abc123", "/other-abc123"),
                    ssh.replace(ssh_case, remote_case) + remote.replace(remote_case, ssh_case),
                    ssh.replace(" ... ok\n", " ... ignored\n") + remote,
                    ssh + remote.replace("0 filtered out", "12 filtered out"),
                    ssh + remote.replace(f"test {remote_case} ... ok\n", f"test {remote_case} ... ok\n" * 2)):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                path.write_text(others + bad)
                with redirect_stdout(io.StringIO()):
                    preview.confirm_workspace_run(path)
        path.write_text(remote + others + ssh)
        with redirect_stdout(io.StringIO()) as report:
            preview.confirm_workspace_run(path)
        self.assertIn(f"native openssh test {ssh_case} ... ok", report.getvalue())
        self.assertIn(f"native live_sshd test {remote_case} ... ok", report.getvalue())

        # A zero Cargo exit still must not allow an archive with missing evidence.
        out = self.root / "absent-live-sshd"
        with self.assertRaisesRegex(ValueError, "native live_sshd"):
            self.fake_build(out, workspace_transcript=others + ssh)
        self.assertEqual(list(out.glob("*.zip*")), [])

    def test_unfiltered_workspace_requires_the_named_config_unit_cases_in_the_right_suite(self):
        path = self.root / "tests.log"
        app, config = self.workspace_record(), self.config_record()
        case = "tests::imports_tabby_yaml"
        row = f"test {case} ... ok\n"
        for bad in ("", config + config, config.replace("src/lib.rs", "tests/cli.rs"),
                    config.replace("purrminal_config-abc123", "another_crate-abc123"),
                    config.replace(row, ""), config.replace(row, row * 2),
                    config.replace(row, f"test {case} ... ignored\n"),
                    config.replace("0 filtered out", "1 filtered out"),
                    config[:config.index("test result:")],
                    config.replace("test import::hotkey_tests::copy_import_omits_only_the_target_platform_default ... ok\n", "")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                path.write_text(self.refusal_records() + app + bad)
                preview.confirm_workspace_run(path)
        path.write_text(config + self.refusal_records() + app)  # Cargo target order isn't a receipt.
        with redirect_stdout(io.StringIO()) as report:
            preview.confirm_workspace_run(path)
        self.assertIn(f"native config test {case} ... ok", report.getvalue())

    def test_named_workspace_counts_match_complete_individual_results(self):
        path = self.root / "tests.log"
        app = self.workspace_record()
        config = self.config_record()
        others = config + self.refusal_records()
        extra = "test tests::optional ... ignored, timing only\n"
        mixed = app.replace("running 3 tests", "running 4 tests").replace(
            "test result:", extra + "test result:").replace("0 ignored", "1 ignored")
        path.write_text(mixed + others)
        with redirect_stdout(io.StringIO()) as report:
            preview.confirm_workspace_run(path)
        self.assertIn("native app target 3 passed, 0 failed, 1 ignored", report.getvalue())
        for bad in (app.replace("3 passed", "333 passed"),
                    app.replace("running 3 tests", "running 4 tests"),
                    app.replace("running 3 tests", "running 3 tests\nrunning 3 tests"),
                    app.replace("0 measured", "1 measured"),
                    mixed.replace(extra, ""),
                    mixed.replace(extra, "test tests::optional ... FAILED\n"),
                    mixed.replace(extra, "test tests::optional ... ok\n"),
                    mixed.replace(extra, extra * 2).replace("4 tests", "5 tests").replace("1 ignored", "2 ignored"),
                    app.split("test result:")[0]):
            with self.subTest(bad=bad), redirect_stdout(io.StringIO()) as report:
                path.write_text(bad + others)
                with self.assertRaises(ValueError):
                    preview.confirm_workspace_run(path)
                self.assertNotIn("native app target", report.getvalue())

        out = self.root / "incomplete-config"
        with self.assertRaisesRegex(ValueError, "native config"):
            self.fake_build(out, workspace_transcript=app + others.replace("2 passed", "20 passed"))
        self.assertEqual(list(out.glob("*.zip*")), [])
        with redirect_stdout(io.StringIO()) as report:
            preview.diagnose(out)
        self.assertIn("inconsistent native test counts", report.getvalue())
        self.assertNotIn("20 passed", report.getvalue())

    def test_all_target_failures_block_packaging_and_early_failures_survive_later_successes(self):
        # Both named targets pass. A different crate fails, and the remaining targets run.
        failed = ("     Running tests/example.rs (/tmp/private/example-abc123)\nrunning 1 test\n"
                  "test tests::example ... FAILED\nfailures:\n---- tests::example stdout ----\n"
                  "thread 'tests::example' (42) panicked at src/workspace.rs:123:45:\n"
                  "assertion failed: OMIT-FIXTURE-VALUE\n"
                  "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n")
        later = ("     Running tests/another.rs (/tmp/private/another-abc123)\nrunning 0 tests\n"
                 "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n")
        transcript = self.workspace_record() + failed + later * 50 + self.config_record() + self.refusal_records()
        for rc_ok in (False, True):
            out = self.root / f"run-{rc_ok}"
            # A nonzero exit unconditionally stops packaging. Even a synthetic success
            # exit must not override an explicit failed target in the log.
            with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                self.fake_build(out, workspace_ok=rc_ok, workspace_transcript=transcript)
            self.assertEqual(list(out.glob("*.zip*")), [])
            with redirect_stdout(io.StringIO()) as report:
                preview.diagnose(out)
            self.assertIn("tests::example at src/workspace.rs:123:45: assert!", report.getvalue())
            self.assertIn("native config test tests::imports_tabby_yaml ... ok", report.getvalue())
            self.assertNotIn("OMIT-FIXTURE-VALUE", report.getvalue())

    def test_workspace_requires_named_native_app_cases_without_rerunning_them(self):
        path = self.root / "workspace.log"
        good = self.workspace_record()
        path.write_text(good + self.config_record() + self.refusal_records())
        with redirect_stdout(io.StringIO()) as log:
            preview.confirm_workspace_run(path)
        for case in preview.KEYMAP_CASES:
            self.assertIn(case + " ... ok", log.getvalue())
        first, second = [f"test {name} ... ok" for name in preview.KEYMAP_CASES]
        planner = f"test {PLANNER_TEST} ... ok"
        for text in (good + good, self.workspace_record([first, planner]), self.workspace_record([first, first, second, planner]),
                     self.workspace_record([first, second.replace(" ... ok", " ... ignored, optional"), planner]),
                     good.replace("0 filtered out", "1 filtered out"), good.replace("result: ok", "result: FAILED"),
                     good.replace("0 failed", "1 failed"), self.workspace_record(target="other"),
                     self.workspace_record([first, planner, "failures:", second]), good.split("test result:")[0]):
            with self.subTest(text=text), self.assertRaises(ValueError):
                path.write_text(self.refusal_records() + text + self.config_record())
                preview.confirm_workspace_run(path)

    def test_native_app_requires_the_portable_sftp_planner_case(self):
        path = self.root / "tests.log"
        app = self.workspace_record()
        others = self.config_record() + self.refusal_records()
        row = f"test {PLANNER_TEST} ... ok"
        # A successful overall result and even a passing row in a different
        # target must not stand in for the repaired native app regression.
        missing = app.replace(row, "test unrelated_upload_test ... ok")
        for bad in (missing,
                    missing + self.integration_record("other", PLANNER_TEST),
                    app.replace(row, row + "\n" + row),
                    app.replace(row, f"test {PLANNER_TEST} ... ignored, nonportable"),
                    app.replace("0 filtered out", "2 filtered out")):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "native app"):
                path.write_text(bad + others)
                preview.confirm_workspace_run(path)

        path.write_text(others + app)
        with redirect_stdout(io.StringIO()) as report:
            preview.confirm_workspace_run(path)
        self.assertEqual(report.getvalue().splitlines().count(
            f"macOS receipt: native app test {PLANNER_TEST} ... ok"), 1)

        out = self.root / "absent-portable-planner"
        with self.assertRaisesRegex(ValueError, "native app"):
            self.fake_build(out, workspace_transcript=missing + others)
        self.assertEqual(list(out.glob("*.zip*")), [])

    def test_diagnostics_report_only_safe_location_kind_and_totals(self):
        case, green = preview.KEYMAP_CASES
        secret = "DO-NOT-PRINT-VALUE"
        text = self.workspace_record([f"test {case} ... FAILED", f"test {green} ... ok",
            "", "failures:", f"---- {case} stdout ----",
            f"thread '{case}' (53) panicked at src/workspace.rs:3432:9:",
            f"assertion `left == right` failed: {secret}", f"  left: {secret}", f" right: {secret}",
            "::warning::" + secret, "test other_secret ... FAILED",
            f"thread '{case}' panicked at /private/{secret}.rs:1:2:", "assertion failed: " + secret],
            summary="test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s")
        (self.root / "tests.log").write_text(text)
        (self.root / "build.log").write_text(f"error[E0599]: {secret}\nld: {secret}\n")
        result = subprocess.run([sys.executable, SCRIPT, "diagnose", self.root],
                                capture_output=True, cwd=self.root, text=True, check=True)
        self.assertIn(f"{case} at src/workspace.rs:3432:9: assert_eq!", result.stdout)
        self.assertIn(f"native app test {green} ... ok", result.stdout)
        self.assertIn("1 passed; 1 failed; 0 ignored", result.stdout)
        self.assertIn("Cargo/compiler error E0599", result.stdout)
        for withheld in (secret, "/private/", "::warning::", "other_secret", "left:", "right:"):
            self.assertNotIn(withheld, result.stdout + result.stderr)

    def test_remote_included_test_helper_diagnostic_is_safe_and_repo_relative(self):
        case = "refused_port_is_a_network_error"
        name = "crates/purrminal-ssh/tests/common/mod.rs"
        for loc, expected in (
                ("crates/purrminal-remote/tests/../../purrminal-ssh/tests/common/mod.rs", True),
                ("/private/tree/" + name, False),
                ("crates/../../" + name, False),
                ("crates/purrminal-remote/tests/../../unknown/file.rs", False)):
            with self.subTest(loc=loc):
                rows = self.integration_record("live_sshd", case).replace(f"test {case} ... ok\n",
                    f"test {case} ... FAILED\nfailures:\n---- {case} stdout ----\n"
                    f"thread '{case}' panicked at {loc}:64:5:\n"
                    "assertion `left == right` failed: DO-NOT-PRINT\n"
                    "  left: DO-NOT-PRINT\n").replace("ok. 1 passed; 0 failed", "FAILED. 0 passed; 1 failed")
                notes, runs, failed_targets = preview.scan_cargo_log(rows.splitlines(), {name})
                self.assertEqual(failed_targets, 1)
                self.assertEqual(runs["live_sshd"][0]["rows"][case], ["FAILED"])
                self.assertEqual(f"{case} at {name}:64:5: assert_eq!" in notes, expected)
                text = "\n".join(notes)
                for withheld in ("../", "/private/", "unknown/file.rs", "DO-NOT-PRINT"):
                    self.assertNotIn(withheld, text)

    @unittest.skipIf(sys.platform == "darwin", "non-Mac guard")
    def test_non_macos_build_cli_is_refused_without_creating_output(self):
        out = self.root / "unused"
        result = subprocess.run([sys.executable, SCRIPT, "build", "--commit", self.commit, "--output", out],
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("requires a native Mac", result.stderr)
        self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
