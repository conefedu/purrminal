#!/usr/bin/env python3
"""Strict acceptance and negative fixtures only; these do not test native Windows."""
import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("pilot", Path(__file__).with_name("windows-workspace-pilot.py"))
pilot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pilot)


def transcript():
    groups = {}
    for suite, name in pilot.REQUIRED | pilot.GUARDS.keys():
        groups.setdefault(suite, []).append(name)
    groups.update({"doc:purrminal_sftp": [], "test:empty_fixture": []})
    out = []
    for suite, names in sorted(groups.items()):
        kind, target = suite.split(":")
        path = "unittests src\\lib.rs" if kind == "unit" else "tests\\" + target + ".rs"
        out.append("   Doc-tests " + target if kind == "doc"
                   else f"     Running {path} (D:\\a\\build\\debug\\deps\\{target}-acc123.exe)")
        app = suite == pilot.APP
        size = len(names) + int(app)
        out.append(f"running {size} test" + ("s" if size != 1 else ""))
        out.extend(f"test {name} ... ok" for name in sorted(names))
        if app:
            out.append("test bench ... ignored, explicit benchmark")
        out.append("successes:")
        for name in sorted(names):
            receipt = (pilot.MARKERS | pilot.GUARDS).get((suite, name))
            if receipt:
                out.extend((f"---- {name} stdout ----", receipt, ""))
        out.append(f"test result: ok. {len(names)} passed; 0 failed; {int(app)} ignored; "
                   "0 measured; 0 filtered out; finished in 0.01s")
    return set(groups), "\r\n".join(out)


class WindowsReceipts(unittest.TestCase):
    def setUp(self):
        self.groups, self.good = transcript()

    def check(self, text, status=0):
        return pilot.check(text.splitlines(keepends=True), self.groups, status)

    def reject(self, old, new):
        self.assertIn(old, self.good)
        errors = self.check(self.good.replace(old, new, 1))[2]
        self.assertTrue(errors, "accepted malformed transcript")

    def test_metadata_uses_only_workspace_members_and_all_three_target_kinds(self):
        def t(name, kind, test, doc):
            return dict(name=name, kind=[kind], test=test, doctest=doc)
        owned = dict(id="app", targets=[t("some-crate", "lib", True, True), t("cli", "bin", True, False),
                                        t("smoke", "test", True, False), t("example", "example", False, False)])
        meta = dict(workspace_members=["app"], packages=[owned, dict(id="external")])
        self.assertEqual(pilot.inventory(meta), {"unit:some_crate", "doc:some_crate", "unit:cli", "test:smoke"})
        with self.assertRaises(ValueError):
            pilot.inventory(dict(meta, workspace_members=["app", "absent"]))
        with self.assertRaises(ValueError):
            pilot.inventory(dict(meta, packages=[dict(owned, targets=owned["targets"] * 2)]))

    def test_good_crlf_report_deducts_all_unix_early_returns(self):
        totals, guards, errors = self.check(self.good)
        self.assertEqual(errors, [])
        self.assertEqual((len(guards), totals["passed"] - len(guards), totals["ignored"]), (33, 11, 1))

    def test_nonzero_compiler_failure_remains_after_later_success(self):
        for status, prefix in [(101, ""), (0, "error[E0433]: fixture diagnostic\n")]:
            self.assertTrue(self.check(prefix + self.good, status)[2])
        self.reject("0 failed; 0 ignored", "1 failed; 0 ignored")

    def test_inventory_rejects_missing_duplicate_unrecognized_and_wrong_os_targets(self):
        for old, new in [("Doc-tests purrminal_sftp", "Doc-tests something_else"),
                         ("Running tests\\empty_fixture.rs", "Running unittests tests\\empty_fixture.rs"),
                         ("empty_fixture-acc123.exe", "empty_fixture-acc123"),
                         ("0 filtered out", "1 filtered out"), ("0 measured", "1 measured")]:
            self.reject(old, new)
        self.assertTrue(self.check(self.good + "\n" + self.good)[2])
        self.assertTrue(self.check(self.good.rsplit("test result:", 1)[0])[2])

    def test_wrong_case_wrong_suite_ignored_or_inconsistent_rows(self):
        self.reject("test connection_refused_and_async_api ... ok", "test something_else ... ok")
        a, b = "connection_refused_and_async_api", "refused_port_is_a_network_error"
        swapped = self.good.replace(a, "<swap>").replace(b, a).replace("<swap>", b)
        self.assertTrue(self.check(swapped)[2])
        self.reject("test invalid_explicit_profile_exits_before_creating_the_workspace ... ok",
                    "test invalid_explicit_profile_exits_before_creating_the_workspace ... ignored")
        self.reject("running 0 tests", "running 1 test")
        self.reject("0 filtered out", "3 filtered out")
        self.reject("test result: ok.", "test result: unexpected.")

    def test_each_pty_marker_requires_its_own_successful_output_block(self):
        self.reject("PURRMINAL_CONPTY_INPUT_VERIFIED", "")
        self.reject("PURRMINAL_CONPTY_INPUT_VERIFIED", "PURRMINAL_CONPTY_INPUT_VERIFIED\nPURRMINAL_CONPTY_INPUT_VERIFIED")
        self.reject(f"---- {pilot.INPUT} stdout ----", f"---- {pilot.RESIZE} stdout ----")
        self.reject("test " + pilot.RESIZE + " ... ok", "test bypass ... ok")
        self.reject("---- " + pilot.INPUT + " stdout ----", "successes:")

    def test_missing_extra_moved_or_unknown_guard_rejected_and_never_echoed(self):
        self.reject(pilot.SSHD, "")
        self.reject(pilot.SOCAT, pilot.SSHD)
        self.reject(pilot.SOCAT, pilot.SOCAT + "\n" + pilot.SOCAT)
        self.reject("---- remote_forward stdout ----", "---- jump_host_chain stdout ----")
        self.reject("PURRMINAL_CONPTY_INPUT_VERIFIED", "skipping: not available\nPURRMINAL_CONPTY_INPUT_VERIFIED")
        errors = self.check(self.good + "\nskipping: TEMP_PRIVATE_FIXTURE_VALUE")[2]
        self.assertTrue(errors)
        self.assertNotIn("TEMP_PRIVATE_FIXTURE_VALUE", "\n".join(errors))

    def test_diagnostics_only_publish_tracked_locations_not_panic_or_compiler_values(self):
        log = self.good.replace("test connection_refused_and_async_api ... ok",
                                "test connection_refused_and_async_api ... FAILED")
        where = "successes:\r\n---- agent_auth_and_agent_forwarding stdout ----"
        self.assertIn(where, log)
        log = log.replace(where, "failures:\n---- connection_refused_and_async_api stdout ----\n"
                          "thread 'connection_refused_and_async_api' (17) panicked at src\\main.rs:2:8:\n"
                          "value=TEMP_PRIVATE_FIXTURE_VALUE\n" + where)
        log = ("error[E0433]: TEMP_PRIVATE_FIXTURE_VALUE\n   --> src\\main.rs:3:2\n"
               "error[E0433]: hidden\n   --> C:\\TEMP_PRIVATE_FIXTURE_VALUE.rs:9:4\n" + log)
        errors = pilot.check(log.splitlines(), self.groups, 101, {"src/main.rs"})[2]
        self.assertIn("compiler location: src/main.rs:3:2", errors)
        self.assertIn("failure location: connection_refused_and_async_api at src/main.rs:2:8", errors)
        self.assertNotIn("TEMP_PRIVATE_FIXTURE_VALUE", "\n".join(errors))

    def test_nested_or_marker_only_output_is_not_an_additional_target(self):
        self.reject("successes:", "running 1 test\ntest spurious ... ok\n" +
                    "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.01s")
        self.assertTrue(self.check("PURRMINAL_CONPTY_INPUT_VERIFIED\nPURRMINAL_CONPTY_RESIZE_VERIFIED")[2])


if __name__ == "__main__":
    unittest.main()
