#!/usr/bin/env python3
"""Check actual, non-skipped libtest receipts for the hosted OpenSSH probe."""

from pathlib import Path
import re
import sys

# Four remote PTY cases, six SSH PTY cases and two local ssh-agent cases.
# Also pin the refusal guards and the staged/recursive SFTP regression cases.
# Additional tests in either binary must pass as well.
REQUIRED = {
    "live_sshd": (
        "refused_port_is_a_network_error",
        "recursive_sftp_upload_honors_cancel_at_directories",
        "recursive_sftp_download_honors_cancel_at_directories",
        "recursive_sftp_upload_requires_a_directory_destination",
        "recursive_sftp_download_requires_a_directory_destination",
        "recursive_sftp_upload_rejects_unrepresentable_child_names_without_replacement",
        "flow_tracks_a_real_connection_with_host_key_prompt",
        "locked_key_routes_to_passphrase_prompt_then_connects",
        "sftp_browse_upload_download_with_progress_rows",
        "sftp_file_operations_for_the_panel",
        "staged_sftp_upload_keeps_the_old_file_until_completion",
        "staged_sftp_download_does_not_use_someone_elses_partial_file",
        "staged_sftp_upload_rejects_source_size_changes",
        "staged_sftp_download_rejects_source_size_changes",
    ),
    "openssh": (
        "connection_refused_and_async_api",
        "exec_without_pty_and_std_read_interface",
        "agent_auth_and_agent_forwarding",
        "agent_keys_are_listed",
        "auth_failures_fallbacks_and_encrypted_keys",
        "close_from_client_side",
        "key_auth_interactive_shell_resize_and_exit_status",
        "known_hosts_strict_tofu_and_changed_key",
        "negotiated_algorithms_ping_and_traffic_counters",
        "prompt_callback_decides",
    ),
}

RESULT = re.compile(
    r"^test result: ok\. (\d+) passed; 0 failed; 0 ignored; "
    r"0 measured; 0 filtered out; finished in [0-9.]+s$", re.M
)
OK = re.compile(r"^test ([A-Za-z0-9_:]+) \.\.\. ok$", re.M)


def verify(target, status, out, err):
    """Never echo raw test output, host fingerprints or key material."""
    required = REQUIRED[target]
    if "skipping:" in (out + "\n" + err).lower():
        return False, "a fixture skipped a missing prerequisite"
    names = OK.findall(out)
    missing = [name for name in required if names.count(name) != 1]
    if status or missing:
        return False, f"exit {status}; missing/failed/duplicate required passes: {', '.join(missing) or 'none'}"
    counts = RESULT.findall(out)
    if (len(counts) != 1 or int(counts[0]) != len(names)
            or len(names) != len(set(names)) or out.count("test result:") != 1):
        return False, "expected one unfiltered suite with one receipt per pass"
    return True, f"{len(names)} tests passed, including all {len(required)} required cases"


def self_test():
    def check(expected, *args):
        if verify(*args)[0] != expected:
            raise AssertionError("unexpected receipt decision")
    for target, required in REQUIRED.items():
        names = (*required, "another_case")
        named = "".join(f"test {name} ... ok\n" for name in names)
        summary = f"test result: ok. {len(names)} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.07s\n"
        good = named + summary
        check(True, target, 0, good, "")
        check(False, target, 101, good, "")
        check(False, target, 0, good, "skipping: sshd or ssh-keygen not installed")
        check(False, target, 0, good + "skipping: sshd\n", "")
        check(False, target, 0, good.replace(required[0], "different_case"), "")
        check(False, target, 0, good.replace(required[1], required[0]), "")
        check(False, target, 0, good.replace("0 ignored", "1 ignored"), "")
        check(False, target, 0, good.replace("0 filtered", "1 filtered"), "")
        check(False, target, 0, good.replace(f"{len(names)} passed", "0 passed"), "")
        check(False, target, 0, good + summary, "")
        check(False, target, 0, named, "")
    print("OpenSSH receipt checker self-test passed (synthetic logs, no native claim).")


def main(args):
    if args == ["--self-test"]:
        self_test()
        return 0
    if len(args) != 4 or args[0] not in REQUIRED or not args[1].isdigit():
        print("usage: linux-ssh-pilot.py --self-test | {openssh|live_sshd} EXIT OUT_LOG ERR_LOG", file=sys.stderr)
        return 2
    target, status, stdout, stderr = args
    out, err = (Path(p).read_text(errors="replace") for p in (stdout, stderr))
    ok, reason = verify(target, int(status), out, err)
    print(f"{target}: {reason}")
    if not ok:
        for marker, label in (("chown(/dev/pts/", "OpenSSH PTY ownership error"),
                              ("agent pid", "test agent startup error"),
                              ("sshd did not start", "fixture daemon startup failure"),
                              ("error: could not compile", "Cargo build failed")):
            if marker in out or marker in err:
                print(f"{target}: {label}")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
