"""Run the local gate against a tiny offline workspace, never the desktop app."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


class Local(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve() / "fixture dir"
        tools = self.root / "tools"
        tools.mkdir(parents=True)
        self.check = tools / "check-local.py"
        shutil.copyfile(Path(__file__).with_name(self.check.name), self.check)
        self.env = dict(os.environ, CARGO_HOME=str(self.root.parent / "empty"),
                        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            self.env.pop(key, None)
        self.git("init", "-q")
        self.lib = self.root / "crates" / "core"
        for name, path in (("app", self.root), ("corelib", self.lib)):
            (path / "src").mkdir(parents=True)
            (path / "src/lib.rs").touch()
            (path / "Cargo.toml").write_text(f'[package]\nname="{name}"\nversion="0.1.0"\n')
        with (self.root / "Cargo.toml").open("a") as f:
            f.write('[workspace]\nmembers=["crates/*"]\n[dependencies]\ngpui="0.2"\n')
        (tools / "check-native-qualification.py").write_text("print('fixture routes')\n")
        for name in ("desktop-models", "named-layout-storage"):
            script = tools / f"check-{name}.sh"
            script.write_text(f'#!/bin/sh\necho "{name}:$*"\n')
            script.chmod(0o755)
        self.git("add", ".")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, env=self.env, check=True)

    def gate(self, *args):
        return subprocess.run([sys.executable, "-B", str(self.check), *args],
                              cwd=self.root.parent, env=self.env,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

    def test_explicit_modes(self):
        for args in ((), ("other",), ("headless", "--help-me")):
            result = self.gate(*args)
            self.assertEqual(result.returncode, 2, result.stdout)
            self.assertNotIn("fixture routes", result.stdout)
        result = self.gate("static")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("fixture routes", result.stdout)
        self.assertNotIn("desktop-models:", result.stdout)
        self.assertFalse((self.root / "Cargo.lock").exists())
        result = self.gate("headless")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("desktop-models:", result.stdout)
        self.assertIn("named-layout-storage:--offline", result.stdout)

    def test_renamed_target_dependency(self):
        with (self.lib / "Cargo.toml").open("a") as f:
            f.write('[target.\'cfg(windows)\'.dev-dependencies]\n'
                    'view={package="gpui",version="0.2"}\n')
        result = self.gate("headless")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("crates/core/Cargo.toml", result.stdout)
        self.assertIn("gpui", result.stdout)
        self.assertNotIn("fixture routes", result.stdout)

    def test_omitted_library_is_not_silently_skipped(self):
        manifest = self.root / "Cargo.toml"
        manifest.write_text(manifest.read_text().replace('members=["crates/*"]', 'members=[]'))
        result = self.gate("static")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("crates/core/Cargo.toml", result.stdout)
        self.assertNotIn("fixture routes", result.stdout)

    def test_whitespace_blocks_before_build(self):
        path = self.lib / "src/lib.rs"
        path.write_text("bad  \n")
        for staged in (False, True):
            if staged:
                self.git("add", str(path))
                path.write_text("fixed\n")
            result = self.gate("headless")
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn("lib.rs:1:", result.stdout)
            self.assertNotIn("fixture routes", result.stdout)

    def test_stops_at_failure_and_forwards_status(self):
        (self.check.parent / "check-desktop-models.sh").write_text("#!/bin/sh\nexit 19\n")
        result = self.gate("headless")
        self.assertEqual(result.returncode, 19, result.stdout)
        self.assertIn("desktop", result.stdout)
        self.assertNotIn("named-layout-storage:", result.stdout)


if __name__ == "__main__":
    unittest.main()
