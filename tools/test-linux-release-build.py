#!/usr/bin/env python3
"""Exercise the producer gate with small Cargo builds, not Purrminal or a release."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('receipt', Path(__file__).with_name('check-linux-release-build.py'))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)
FAKE = '0' * 40    # passed to the inner evidence checker, NOT a real Git receipt


class Producer(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        base = Path(cls.tmp.name).resolve()
        cls.src = base / 'fixture'
        gp = cls.src / 'patches/gpui-0.2.2'
        (gp / 'src').mkdir(parents=True)
        (cls.src / 'src').mkdir()
        (cls.src / 'Cargo.toml').write_text(
            '[package]\nname="purrminal"\nversion="0.1.0"\nedition="2024"\n'
            '[dependencies]\ngpui={path="patches/gpui-0.2.2"}\n'
            '[features]\ndefault=["settings-ui"]\nsettings-ui=[]\n')
        (gp / 'Cargo.toml').write_text('[package]\nname="gpui"\nversion="0.2.2"\nedition="2024"\n'
                                      '[lib]\npath="src/gpui.rs"\n')
        (gp / 'src/gpui.rs').write_text('pub fn value() -> u8 { 1 }\n')
        (cls.src / 'src/main.rs').write_text('fn main() { assert_eq!(gpui::value(), 1); }\n')
        # Use installed toolchain on PATH. Rustup shims may need the existing
        # RUSTUP_HOME, but all Cargo registries, targets and install roots are private.
        home = base / 'home'
        chome = base / 'cargo'
        home.mkdir()
        chome.mkdir()
        cls.env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'CARGO_HOME': str(chome),
                   'LC_ALL': 'C', 'CARGO_NET_OFFLINE': 'true', 'CARGO_INCREMENTAL': '0'}
        if 'RUSTUP_HOME' in os.environ:
            cls.env['RUSTUP_HOME'] = os.environ['RUSTUP_HOME']
        def cargo(*args, env):
            return subprocess.check_output(['cargo', *args], cwd=cls.src, env=env, stderr=subprocess.PIPE)
        cargo('generate-lockfile', '--offline', env=cls.env)
        cls.good = base / 'good'
        cls.bad = base / 'nominal-release'
        cls.flags = base / 'ambient-flags'
        for b, overrides in ((cls.good, {}), (cls.bad, {'CARGO_PROFILE_RELEASE_OPT_LEVEL': '0'}),
                             (cls.flags, {'RUSTFLAGS': '-Copt-level=0'})):
            b.mkdir()
            env = {**cls.env, 'CARGO_TARGET_DIR': str(b / 'target'), **overrides}
            (b / 'metadata.json').write_bytes(cargo('metadata', '--locked', '--offline', '--format-version', '1',
                                                    '--filter-platform', check.TRIPLE, env=env))
            (b / 'build.jsonl').write_bytes(cargo('install', '--path', '.', '--bin', 'purrminal', '--locked',
                                                  '--offline', '--profile', 'release', '--target', check.TRIPLE,
                                                  '--root', str(b / 'prefix'), '--jobs', '1', '--message-format=json',
                                                  env=env))

    def run_gate(self, b):
        return check.receipt(self.src, b, FAKE, FAKE)

    def test_actual_cargo_optimized_fixture(self):
        result = self.run_gate(self.good)
        self.assertEqual(result['install_sha256'], check.digest(self.good / 'prefix/bin/purrminal'))
        self.assertEqual(result['app_and_gpui_cargo_profile']['opt_level'], '3')

    def test_actual_release_label_with_optimization_disabled(self):
        installs = json.loads((self.bad / 'prefix/.crates2.json').read_text())['installs']
        self.assertEqual(next(iter(installs.values()))['profile'], 'release')
        with self.assertRaisesRegex(ValueError, 'Cargo artifact profile'):
            self.run_gate(self.bad)

    def test_cargo_messages_do_not_prove_an_ambient_rustflags_value(self):
        # Intentional limit: the operator must create the log under the clean
        # environment in the runbook. JSON profiles are not rustc invocations.
        self.assertEqual(self.run_gate(self.flags)['app_and_gpui_cargo_profile']['opt_level'], '3')

    def test_reject_altered_installed_copy(self):
        f = self.good / 'prefix/bin/purrminal'
        original = f.read_bytes()
        # Cargo may hardlink target and prefix on the same filesystem.
        path = f.with_suffix('.changed')
        path.write_bytes(original + b'changed')
        path.chmod(0o755)
        path.replace(f)
        try:
            with self.assertRaisesRegex(ValueError, 'installed bytes differ'):
                self.run_gate(self.good)
        finally:
            path.write_bytes(original)
            path.chmod(0o755)
            path.replace(f)

    def test_receipt_requires_honest_fresh_complete_unambiguous_log(self):
        f = self.good / 'build.jsonl'
        original = f.read_bytes()
        msgs = [json.loads(line) for line in original.splitlines()]
        def rewrite(which, **changes):
            return [dict(m, **changes) if m['reason'] == 'compiler-artifact'
                    and m['target']['name'] == which else m for m in msgs]
        cases = [msgs[:-1], msgs + [msgs[-1]], [*msgs[:-1], {**msgs[-1], 'success': False}],
                 [m for m in msgs if m.get('target', {}).get('name') != 'gpui'],
                 [msgs[0], *msgs], rewrite('gpui', fresh=True), rewrite('purrminal', features=[]),
                 rewrite('purrminal', executable='/tmp/unrelated'),
                 rewrite('gpui', manifest_path='/tmp/other/Cargo.toml')]
        try:
            for i, events in enumerate(cases):
                f.write_bytes(b'\n'.join(json.dumps(m).encode() for m in events) + b'\n')
                with self.subTest(case=i), self.assertRaises(ValueError):
                    self.run_gate(self.good)
        finally:
            f.write_bytes(original)

    def test_reject_foreign_gpui_and_wrong_target(self):
        f = self.good / 'metadata.json'
        original = f.read_bytes()
        try:
            for key, value in [('source', 'registry+unrelated'), ('version', '0.2.1'),
                               ('manifest_path', '/tmp/foreign/gpui/Cargo.toml')]:
                m = json.loads(original)
                next(p for p in m['packages'] if p['name'] == 'gpui')[key] = value
                f.write_text(json.dumps(m))
                with self.subTest(key=key), self.assertRaises(ValueError):
                    self.run_gate(self.good)
            m = json.loads(original)
            m['target_directory'] = '/tmp/another-target'
            f.write_text(json.dumps(m))
            with self.assertRaisesRegex(ValueError, 'wrong Cargo target'):
                self.run_gate(self.good)
        finally:
            f.write_bytes(original)


if __name__ == '__main__':
    unittest.main()
