#!/usr/bin/env python3
"""Summarize a private, unfiltered Linux Cargo transcript without publishing raw output."""
import json
import re
import sys
from collections import Counter
from pathlib import Path


def targets(metadata):
    """Only workspace members, not fetched dependencies. Never silently miss a target."""
    expected = Counter()
    members = set(metadata["workspace_members"])
    for package in metadata["packages"]:
        if package["id"] not in members:
            continue
        for target in package["targets"]:
            name = target["name"].replace("-", "_")
            if not re.fullmatch(r"[a-zA-Z0-9_]+", name):
                raise ValueError("unrecognized Cargo target")
            if target["test"]:
                kind = "integration" if target["kind"] == ["test"] else "unit"
                expected[(kind, name)] += 1
            if target["doctest"]:
                expected[("doc", name)] += 1
    if not expected:
        raise ValueError("empty workspace metadata")
    return expected


HEADER = re.compile(r"\s*Running (unittests [^()]+|[^ ()]+\.rs) \([^()]+/([\w-]+)-[0-9a-f]+\)")
DOC = re.compile(r"\s*Doc-tests ([\w-]+)")
START = re.compile(r"running (\d+) tests?")
END = re.compile(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; "
                 r"(\d+) measured; (\d+) filtered out; finished in [0-9.]+s")
FAILED = re.compile(r"test ([A-Za-z_][A-Za-z0-9_:]{0,200}) \.\.\. FAILED")


def check(status, expected, lines):
    seen = Counter()
    counts = [0, 0, 0]
    errors = set()
    target, pending = None, []
    ended = False
    failed_names = set()

    def close():
        if target is not None and (pending or not ended):
            errors.add("incomplete Cargo target")

    for raw in lines:
        s = raw.rstrip("\r\n")
        if ("skipping:" in s.lower() or "socat not installed; skipping" in s.lower()
                or "socat missing; proxycommand case skipped" in s.lower()):
            errors.add("optional fixture reported a skip")
        h, d = HEADER.fullmatch(s), DOC.fullmatch(s)
        if h or d:
            close()
            target = (("unit" if h[1].startswith("unittests ") else "integration", h[2].replace("-", "_"))
                      if h else ("doc", d[1].replace("-", "_")))
            seen[target] += 1
            pending, ended = [], False
        elif target is not None:
            if start := START.fullmatch(s):
                pending.append(int(start[1]))
            elif end := END.fullmatch(s):
                if not pending:
                    errors.add("unexpected libtest summary")
                    continue
                declared = pending.pop()
                if pending:  # A real subprocess test runs its own filtered libtest binary.
                    continue  # It is part of the parent test, not another top-level pass.
                passed, failed, ignored, measured, filtered = map(int, end.groups()[1:])
                if (ended and target[0] != "doc") or declared != passed + failed + ignored + measured:
                    errors.add("ambiguous or inconsistent libtest count")
                ended = True
                if end[1] != "ok" or failed or measured or filtered:
                    errors.add("failed or filtered top-level target")
                for i, n in enumerate((passed, failed, ignored)):
                    counts[i] += n
            elif pending and (row := FAILED.fullmatch(s)) and len(failed_names) < 30:
                failed_names.add(row[1])
    close()
    if status:
        errors.add(f"Cargo exited {status}")
    if not counts[0]:
        errors.add("no workspace tests passed")
    if seen != expected:
        errors.add("target inventory differs from cargo metadata")
    return counts, sorted(errors), sorted(failed_names)


def self_test():
    meta = {"workspace_members": ["a"], "packages": [
        {"id": "a", "targets": [{"name": "app", "kind": ["bin"], "test": True, "doctest": False},
                                 {"name": "live", "kind": ["test"], "test": True, "doctest": False},
                                 {"name": "lib", "kind": ["lib"], "test": False, "doctest": True}]},
        {"id": "not-a-member", "targets": [{"name": "absent"}]}]}
    expected = targets(meta)
    good = """     Running unittests src/main.rs (target/debug/deps/app-123abc)
running 3 tests
test first ... ok
running 1 test
test child ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s
test parent ... ok
test ignored ... ignored, intentional timing test
test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/live.rs (target/debug/deps/live-123abc)
running 1 test
test live ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
   Doc-tests lib
running 0 tests
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"""
    assert check(0, expected, good.splitlines()) == ([3, 0, 1], [], [])
    for status, bad in (
        (101, good), (0, ""), (0, good + "\n" + good),
        (0, good.replace("   Doc-tests lib", "   Doc-tests another")),
        (0, good[:good.index("   Doc-tests")]), (0, good.rsplit("test result:", 1)[0]),
        (0, good.replace("3 tests", "9 tests")), (0, good.replace("0 filtered", "1 filtered")),
        (0, good.replace("2 passed; 0 failed", "1 passed; 1 failed")),
        (0, good + "\nskipping: no sshd"), (0, good + "\nsocat not installed; skipping"),
        (0, good + "\nsocat missing; ProxyCommand case skipped"),
    ):
        if not check(status, expected, bad.splitlines())[1]:
            raise AssertionError("unexpected successful workspace receipt")
    print("Workspace receipt self-test passed (synthetic data only).")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        if len(sys.argv) != 4 or not sys.argv[1].isdigit():
            sys.exit("usage: linux-workspace-pilot.py --self-test | EXIT METADATA LOG")
        inventory = targets(json.loads(Path(sys.argv[2]).read_text()))
        with Path(sys.argv[3]).open(errors="replace") as f:
            (p, n, i), errors, names = check(int(sys.argv[1]), inventory, f)
        print(f"Stock workspace receipts: {p} passed, {n} failed, {i} ignored (nested child not counted).")
        for msg in errors:
            print(msg)
        for name in names:
            print("Failed test:", name)
        sys.exit(int(bool(errors)))
