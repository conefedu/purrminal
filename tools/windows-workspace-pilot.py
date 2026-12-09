#!/usr/bin/env python3
"""A native Windows Cargo gate. Publish counts and identifiers, never raw test output."""
import json
import os
import posixpath
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
APP = "unit:purrminal"
INPUT = "session::tests::windows_default_shell_runs_in_the_pty"
RESIZE = "session::tests::windows_conpty_geometry_reaches_the_child_after_grow_and_shrink"
MARKERS = {
    (APP, INPUT): "PURRMINAL_CONPTY_INPUT_VERIFIED",
    (APP, RESIZE): "PURRMINAL_CONPTY_RESIZE_VERIFIED",
}
# Keep each previously red case mandatory in its original harness. A package-only
# pass, target still present, or the test name in a different crate is not a redo.
R18_FAILURES = {
    ("test:openssh", "connection_refused_and_async_api"),
    ("test:live_sshd", "refused_port_is_a_network_error"),
    ("test:server", "last_public_handle_closes_an_idle_session_without_peer_activity"),
    ("unit:purrminal_telnet", "draft_concurrency_tests::close_does_not_wait_for_the_wire_writer_or_readline_editor"),
    (APP, "workspace::workspace_named_layout::tests::plan_refuses_same_id_command_change_or_deletion_without_substitution"),
}
REQUIRED = set(MARKERS) | R18_FAILURES | {
    (APP, "remote::sftp_panel::upload_selection::tests::upload_selection_rejects_unpaired_utf16_in_local_basename"),
    (APP, "workspace::keymap_tests::shift_page_bindings_respect_platform_defaults_and_user_overrides"),
    ("unit:purrminal_config", "tests::imports_tabby_yaml"),
    ("unit:purrminal_config", "import::hotkey_tests::copy_import_omits_only_the_target_platform_default"),
    ("unit:purrminal_ssh", "auth::local_agent::tests::lists_empty_synthetic_windows_agent"),
    ("unit:purrminal_vault", "tests::tabby_v1_output_is_readable_by_tabbys_algorithm"),
    ("test:startup_cli", "invalid_explicit_profile_exits_before_creating_the_workspace"),
}

# These tests return normally when Unix-only fixtures are absent. On this standard
# Windows pilot require each exact guard in the right test's output; never count
# such a libtest "ok" as an exercised test. New skip reasons need explicit review.
SSHD = "skipping: /usr/sbin/sshd or ssh-keygen not installed"
SOCAT = "socat not installed; skipping"
GUARDS = {}
for suite, names, message in [
    ("test:openssh", """
        key_auth_interactive_shell_resize_and_exit_status exec_without_pty_and_std_read_interface
        known_hosts_strict_tofu_and_changed_key prompt_callback_decides
        auth_failures_fallbacks_and_encrypted_keys agent_auth_and_agent_forwarding
        close_from_client_side negotiated_algorithms_ping_and_traffic_counters agent_keys_are_listed""", SSHD),
    ("test:forwarding", """
        local_forward_from_config_and_live_add_remove remote_forward dynamic_forward_socks5_and_socks4a
        jump_host_chain jump_host_errors_are_attributed socks5_http_and_command_proxies
        everything_from_purrminal_config_profiles""", SSHD),
    ("test:live_sshd", """
        flow_tracks_a_real_connection_with_host_key_prompt locked_key_routes_to_passphrase_prompt_then_connects
        sftp_browse_upload_download_with_progress_rows sftp_file_operations_for_the_panel
        sftp_file_operations_without_requesting_a_terminal staged_sftp_upload_keeps_the_old_file_until_completion
        staged_sftp_download_does_not_use_someone_elses_partial_file staged_sftp_upload_rejects_source_size_changes
        staged_sftp_download_rejects_source_size_changes recursive_sftp_upload_honors_cancel_at_directories
        recursive_sftp_download_honors_cancel_at_directories recursive_sftp_upload_requires_a_directory_destination
        recursive_sftp_download_requires_a_directory_destination""", SSHD),
    ("test:socat", """
        bidirectional_with_newline_translation imported_strip_and_literal_implicit_rules_reach_the_serial_device_and_reader
        slow_send_and_device_disappearing""", SOCAT),
    (APP, "session::target_tests::serial_quick_connect_live_over_socat", SOCAT),
]:
    GUARDS.update({(suite, name): message for name in names.split()})


def inventory(metadata):
    members = set(metadata["workspace_members"])
    packages = {p["id"]: p for p in metadata["packages"] if p["id"] in members}
    if not members or packages.keys() != members:
        raise ValueError("incomplete workspace metadata")
    expected = set()
    for pkg in packages.values():
        for t in pkg["targets"]:
            name = t["name"].replace("-", "_")
            if not re.fullmatch(r"[A-Za-z0-9_]+", name):
                raise ValueError("unsupported Cargo target name")
            kind = "test" if t["kind"] == ["test"] else "unit"
            for label, enabled in [(kind, t["test"]), ("doc", t["doctest"])]:
                if enabled:
                    key = f"{label}:{name}"
                    if key in expected:
                        raise ValueError("ambiguous Cargo target names")
                    expected.add(key)
    return expected


RUN = re.compile(r"\s*Running (unittests .+?\.rs|.+?\.rs) \(.+[/\\]([\w-]+)-[0-9a-f]+\.exe\)")
DOC = re.compile(r"\s*Doc-tests ([\w-]+)")
START = re.compile(r"running (\d+) tests?")
END = re.compile(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; "
                 r"(\d+) measured; (\d+) filtered out; finished in [\d.]+s")
ROW = re.compile(r"test (.+?) \.\.\. (ok|FAILED|ignored)(?:, .*)?")
BLOCK = re.compile(r"---- (.+?) stdout ----")
IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_:]{0,200}")
SKIP = re.compile(r"\b(?:skip|skips|skipping|skipped)\b", re.I)


def check(lines, expected, status, tracked=()):
    """Require complete top-level suites, real per-test rows and scoped evidence."""
    errors, seen, results, observed, guarded = set(), set(), {}, Counter(), Counter()
    totals = Counter()
    suite = count = block = None
    rows = {}
    listing = False
    summaries = 0
    compiler_problem = False

    def location(raw):
        # A Rust panic may include a relative source via #[path]. A host path
        # or arbitrary diagnostic value must never appear in the public log.
        m = re.fullmatch(r"([^:]+[.]rs):([1-9]\d{0,7}):([1-9]\d{0,5}):?", raw)
        if m:
            name = posixpath.normpath(m[1].replace("\\", "/"))
            if name in tracked:
                return f"{name}:{m[2]}:{m[3]}"
        return None

    def close():
        if suite is not None and (count is not None or not summaries):
            errors.add(f"incomplete target: {suite}")

    for raw in lines:
        line = raw.rstrip("\r\n")
        if (h := RUN.fullmatch(line)) or (d := DOC.fullmatch(line)):
            close()
            suite = (("unit:" if h[1].startswith("unittests ") else "test:") + h[2].replace("-", "_")
                     if h else "doc:" + d[1].replace("-", "_"))
            if suite not in expected or suite in seen:
                errors.add("unexpected or duplicate Cargo target")
            seen.add(suite)
            count, block, listing, summaries = None, None, False, 0
        elif line.lstrip().startswith(("Running ", "Doc-tests ")) or (line.startswith("test result:") and not END.fullmatch(line)):
            errors.add("unrecognized Cargo or libtest heading")
        elif start := START.fullmatch(line):
            if suite is None or count is not None or (summaries and not suite.startswith("doc:")):
                errors.add("unexpected or nested test harness")
            count, rows, block, listing = int(start[1]), {}, None, True
        elif end := END.fullmatch(line):
            passed, failed, ignored, measured, filtered = map(int, end.groups()[1:])
            actual = Counter(rows.values())
            if (count is None or count != passed + failed + ignored + measured
                    or (actual["ok"], actual["FAILED"], actual["ignored"]) != (passed, failed, ignored)):
                errors.add("row/summary mismatch: " + (suite or "unknown"))
            if end[1] != "ok" or failed or filtered or measured:
                errors.add("failed, filtered or measured target: " + (suite or "unknown"))
            totals.update(passed=passed, failed=failed, ignored=ignored)
            count, block, listing, summaries = None, None, False, summaries + 1
        elif line in ("successes:", "failures:"):
            block, listing = None, False
        elif listing and (row := ROW.fullmatch(line)):
            name, result = row.groups()
            key = suite, name
            if name in rows or key in results:
                errors.add("duplicate test row: " + (suite or "unknown"))
            rows[name] = results[key] = result
            if result == "FAILED":
                errors.add(f"failed test: {suite} / " + (name if IDENT.fullmatch(name) else "(doctest)"))
        elif b := BLOCK.fullmatch(line):
            block = (suite, b[1])
            if count is None or listing or b[1] not in rows:
                errors.add("unattributed test output")
        elif line in MARKERS.values():
            if not block or MARKERS.get(block) != line:
                errors.add("misattributed ConPTY receipt")
            observed[block] += 1
        elif (block and results.get(block) == "FAILED" and IDENT.fullmatch(block[1])
              and (panic := re.fullmatch(r"thread '([^']+)'(?: \(\d+\))? panicked at (.+)", line))
              and panic[1] == block[1] and (loc := location(panic[2]))):
            errors.add(f"failure location: {block[1]} at {loc}")
        elif SKIP.search(line) and (count is not None or "skipping:" in line.lower() or line == SOCAT):
            if not block or GUARDS.get(block) != line:
                errors.add("unexpected or unattributed runtime skip")
            else:
                guarded[block] += 1
        elif (err := re.match(r"^error(?:\[(E\d{4})\])?:", line)):
            errors.add("Cargo/compiler error" + (": " + err[1] if err[1] else ""))
            compiler_problem = True
        elif compiler_problem and line.lstrip().startswith("--> "):
            if loc := location(line.lstrip()[4:]):
                errors.add(f"compiler location: {loc}")
            compiler_problem = False
        elif line.startswith("warning:"):
            compiler_problem = False
    close()
    if status:
        errors.add(f"Cargo exited {status}")
    for target in expected - seen:
        errors.add(f"missing target: {target}")
    if not totals["passed"]:
        errors.add("no passing tests")
    for key in REQUIRED | GUARDS.keys():
        if results.get(key) != "ok":
            errors.add(f"missing, unsuccessful or ignored: {key[0]} / {key[1]}")
    if observed != Counter(MARKERS.keys()):
        errors.add("missing or duplicate native ConPTY output receipt")
    for key in GUARDS:
        if guarded[key] != 1:
            errors.add(f"missing or duplicate Unix fixture guard: {key[0]} / {key[1]}")
    return totals, guarded, sorted(errors)


def main():
    if sys.platform != "win32" or not os.environ.get("RUNNER_TEMP"):
        sys.exit("Use the native Windows x64 hosted pilot.")
    root = Path(__file__).resolve().parents[1]
    tracked = set(subprocess.check_output(["git", "ls-files", "--", "*.rs"], cwd=root, encoding="utf-8").splitlines())
    host = subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
    if f"host: {TARGET}" not in host:
        sys.exit("Rust host is not native Windows x64 MSVC.")
    if os.environ.get("CARGO_NET_OFFLINE") != "true" or not os.environ.get("GPUI_FXC_PATH"):
        sys.exit("Expected locked offline inputs and the verified SDK compiler.")
    env = os.environ.copy()
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    with tempfile.TemporaryDirectory(prefix="pm-tests-", dir=env["RUNNER_TEMP"]) as scratch:
        home = Path(scratch) / "home"
        home.mkdir()
        for k in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"):
            env[k] = str(home)
        for k in ("SSH_AUTH_SOCK", "SSH_AGENT_PID", "PURRMINAL_VAULT_PASSPHRASE", "PURRMINAL_UI_PROBE"):
            env.pop(k, None)
        for key, file in [("CONFIG", "config.toml"), ("SESSION", "session.json"),
                          ("RECENT", "recent.tsv"), ("VAULT", "vault")]:
            env["PURRMINAL_" + key] = str(home / file)
        meta = subprocess.check_output(["cargo", "metadata", "--locked", "--offline", "--no-deps",
                                        "--format-version", "1"], cwd=root, env=env)
        expected = inventory(json.loads(meta))
        log = Path(scratch) / "cargo.log"
        with log.open("wb") as stream:
            result = subprocess.run(["cargo", "test", "--workspace", "--locked", "--offline", "--no-fail-fast",
                                     "--target", TARGET, "--", "--test-threads=1", "--show-output", "--color", "never"],
                                    cwd=root, env=env, stdout=stream, stderr=subprocess.STDOUT)
        with log.open(encoding="utf-8", errors="replace") as stream:
            totals, guarded, errors = check(stream, expected, result.returncode, tracked)
    print(f"Windows workspace harness: {totals['passed']} reported passed; {totals['failed']} failed; "
          f"{totals['ignored']} ignored. Unix-fixture early returns observed: {len(guarded)}.")
    if errors:
        for error in errors[:100]:
            print(error)
        sys.exit("Windows workspace NOT verified.")
    print(f"Exact workspace receipts: {totals['passed'] - len(guarded)} exercised passes; "
          f"{len(guarded)} Unix fixture cases not exercised; {totals['ignored']} ignored; "
          f"all {len(expected)} Cargo targets accounted for.")
    print("All five previous Windows failures passed in their original unfiltered suites.")
    print("Unfiltered suite confirmed both ConPTY receipts, Windows named pipe, "
          "unpaired UTF-16 basename, native shortcuts/import, refused connections, Node vault compatibility and CLI.")


if __name__ == "__main__":
    main()
