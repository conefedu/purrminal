"""Tiny Linux recipient fixtures. Builds ELF data; never runs a generated binary."""
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


CHECK = Path(__file__).resolve().with_name("check-linux-elf-recipient.py")
gate = runpy.run_path(str(CHECK))
CLEAN = gate["CLEAN"]


class Recipient(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix="purrminal-elf-")
        cls.root = Path(cls.tmp.name)
        cls.baseline = gate["host_baseline"]()
        cls.marker = cls.root / "unexpected-target-execution"
        cls.app = cls.cc("app", f'#include <stdio.h>\nint main(void){{return !fopen("{cls.marker}","w");}}')
        cls.name = "libpurrminal-fixture-private.so.7"
        cls.private = cls.cc(cls.name, "int fixture(void){return 1;}", "-fPIC", "-shared",
                             f"-Wl,-soname,{cls.name}")
        cls.use = "extern int fixture(void);int main(void){return fixture();}"
        cls.missing = cls.cc("missing", cls.use, cls.private)

    @classmethod
    def cc(cls, name, source, *args):
        out = cls.root / name
        subprocess.run(["/usr/bin/cc", "-O2", "-o", out, "-x", "c", "-", "-x", "none", *args],
                       input=source, text=True, env=CLEAN, cwd=cls.root, check=True)
        return out

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def call(self, f, *, error=None, digest=None, baseline=None, profile="fixture", env=None):
        if digest is None:
            digest = hashlib.sha256(f.read_bytes()).hexdigest()
        cmd = [sys.executable, "-I", "-B", CHECK, "--sha256", digest, "--baseline",
               baseline or self.baseline, "--profile", profile, f]
        p = subprocess.run(cmd, cwd=self.root, capture_output=True, text=True, env=env or CLEAN, timeout=30)
        self.assertFalse(self.marker.exists(), "checker ran the target")
        if error is not None:
            self.assertNotEqual(p.returncode, 0, p.stdout)
            self.assertIn(error, p.stderr)
            self.assertFalse(p.stdout)
        else:
            self.assertEqual(p.returncode, 0, p.stderr)
            return json.loads(p.stdout)

    def test_clean_closure_and_no_execution(self):
        out = self.call(self.app)
        self.assertEqual(out["result"], "static-needed-and-version-preflight-only")
        self.assertIn("libc.so.6", out["direct_needed"])
        self.assertIn("ld-linux-x86-64.so.2", out["system_providers"])
        self.assertTrue(out["artifact_numeric_glibc_nodes"]["required"])
        self.assertEqual(out["baseline"], self.baseline)
        self.assertIsNone(out["source_commit_as_supplied"])

    def test_trusted_identity_and_recipient(self):
        self.call(self.app, error="differs from trusted digest", digest="0" * 64)
        self.call(self.app, error="expected a full lowercase trusted SHA-256", digest="0")
        self.call(self.app, error="recipient differs", baseline="not:this:baseline")
        self.call(self.app, error="full trusted source revision", profile="normal-release")

    def test_requires_main_dynamic_x86_64(self):
        self.call(self.private, error="not a normal dynamic application ELF")
        obj = self.cc("relocatable.o", "int n;", "-c")
        self.call(obj, error="wrong ELF type or architecture")
        elf32 = self.cc("i386", "void entry(void){}", "-m32", "-nostdlib", "-Wl,-e,entry")
        self.call(elf32, error="expected little-endian Linux ELF64")
        plain = self.root / "not-elf"
        plain.write_text("fixture\n")
        self.call(plain, error="expected little-endian Linux ELF64")
        wrong_interp = self.cc("interp", "int main(void){return 0;}", "-Wl,-dynamic-linker,/nonbaseline/linker")
        self.call(wrong_interp, error="not a normal dynamic application ELF")

    def test_build_directory_is_never_a_source(self):
        self.assertTrue(self.private.is_file())
        self.call(self.missing, error="missing or ambiguous system provider for " + self.name,
                  env={**CLEAN, "LD_LIBRARY_PATH": str(self.root)})
        for mode, tag in (("--enable-new-dtags", "RUNPATH"), ("--disable-new-dtags", "RPATH")):
            elf = self.cc(tag, self.use, self.private, f"-Wl,{mode},-rpath,{self.root}")
            self.call(elf, error=tag)
        absolute = self.cc("without-soname.so", "int fixture(void){return 0;}", "-shared", "-fPIC")
        self.call(self.cc("absolute-needed", self.use, absolute), error="not a plain SONAME")

    def test_transitive_system_libraries_are_checked(self):
        use = "extern double cos(double);int main(int n,char**v){return (int)cos(n);}"
        libm = self.cc("with-math", use, "-fno-builtin", "-lm")
        out = self.call(libm)
        self.assertIn("libm.so.6", out["direct_needed"])
        system_libm = Path(out["system_providers"]["libm.so.6"])
        for soname in gate["metadata"](system_libm).needed:
            self.assertIn(soname, out["system_providers"])

    def test_missing_grandchild_from_real_elf_metadata(self):
        # Local-only miniature recipient: one added approved provider. Its own
        # dependency is unavailable; the real resolver still handles every other name.
        parent_name = "libpurrminal-fixture-parent.so.1"
        parent = self.cc("parent.so", "extern int fixture(void); int parent(void){return fixture();}",
                         "-shared", "-fPIC", "-Wl,-soname," + parent_name, self.private)
        app = self.cc("missing-grandchild", "extern int parent(void);int main(void){return parent();}",
                      parent, "-Wl,-rpath-link," + str(self.root))
        globals_ = gate["inspect"].__globals__
        original = globals_["resolve"]
        def resolve_here(name, providers):
            return parent if name == parent_name else original(name, providers)
        with patch.dict(globals_, {"resolve": resolve_here}):
            with self.assertRaisesRegex(gate["Reject"], "missing or ambiguous system provider for " + self.name):
                gate["inspect"](app, hashlib.sha256(app.read_bytes()).hexdigest(), self.baseline, None, "fixture")

    def test_version_nodes_not_highest_string(self):
        version = self.root / "version.map"
        version.write_text("PTEST_2 { global: fixture; };\n")
        args = ("-shared", "-fPIC", f"-Wl,-soname,{self.name}", f"-Wl,--version-script,{version}")
        newer = self.cc("libnew.so", "int fixture(void){return 0;}", *args)
        app = self.cc("versioned", self.use, newer)
        expected = gate["metadata"](app, hashlib.sha256(app.read_bytes()).hexdigest()).versions[self.name]
        self.assertEqual(expected, [("PTEST_2", False)])
        check_versions = gate["version_check"]
        self.assertEqual(check_versions("app", self.name, expected, gate["metadata"](newer).definitions), [])
        version.write_text("PTEST_1 { global: fixture; };\n")
        older = self.cc("libold.so", "int fixture(void){return 0;}", *args)
        with self.assertRaisesRegex(gate["Reject"], "needs unavailable PTEST_2"):
            check_versions("app", self.name, expected, gate["metadata"](older).definitions)
        # VNAUX weak vs mandatory is a per-provider flag, not a numeric comparison.
        self.assertEqual(check_versions("app", "libc.so.6", [("GLIBC_2.38", False), ("GLIBC_2.39", True)],
                                        {"GLIBC_2.38"}), ["app:libc.so.6:GLIBC_2.39"])
        with self.assertRaisesRegex(gate["Reject"], "needs unavailable GLIBC_2.38"):
            check_versions("app", "libc.so.6", [("GLIBC_2.38", False)], {"GLIBC_2.39"})

    def test_symlink_is_not_the_pinned_artifact(self):
        link = self.root / "alias"
        link.symlink_to(self.app)
        self.call(link, error="symbolic link")


if __name__ == "__main__":
    unittest.main(verbosity=2)
