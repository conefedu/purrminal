#!/usr/bin/env python3
"""Exercise the producer gate with small Cargo builds, not Purrminal or a release."""
import hashlib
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
        cls.src = base / 'project+release (copy)@2 #测试 %20'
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
        # Pin the inert source for the real receipt CLI (no repository remote).
        git = ['/usr/bin/git', '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false',
               '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid']
        genv = {**cls.env, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null'}
        for args in (['init', '-q'], ['add', '--', '.'], ['commit', '-qm', 'Owned test fixture']):
            subprocess.run(git + args, cwd=cls.src, env=genv, check=True)
        cls.revision = subprocess.check_output(git + ['rev-parse', 'HEAD'], cwd=cls.src, env=genv, text=True).strip()
        cls.good = base / 'good'
        cls.bad = base / 'nominal-release'
        cls.flags = base / 'ambient-flags'
        for b, overrides in ((cls.good, {}), (cls.bad, {'CARGO_PROFILE_RELEASE_OPT_LEVEL': '0'}),
                             (cls.flags, {'RUSTFLAGS': '-Copt-level=0'})):
            b.mkdir()
            env = {**cls.env, 'CARGO_TARGET_DIR': str(b / 'target'), **overrides}
            (b / 'cargo-version.txt').write_bytes(cargo('-Vv', env=env))
            (b / 'rustc-version.txt').write_bytes(subprocess.check_output(['rustc', '-vV'], env=env, cwd=cls.src))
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

    def test_install_identity_bound_to_checkout(self):
        tracker = self.good / 'prefix/.crates2.json'
        metadata = self.good / 'metadata.json'
        install, graph = tracker.read_bytes(), metadata.read_bytes()
        try:
            tracker.write_bytes(install.replace(b'project+release', b'project%20release'))
            with self.assertRaisesRegex(ValueError, 'unexpected install prefix'):
                self.run_gate(self.good)
            metadata.write_bytes(graph.replace(b'project+release%', b'project%20release%'))
            with self.assertRaisesRegex(ValueError, 'unexpected application source URL'):
                self.run_gate(self.good)
        finally:
            metadata.write_bytes(graph)
            tracker.write_bytes(install)

    def run_cli(self):
        cmd = [sys.executable, '-IB', str(Path(check.__file__).resolve()),
               '--source', str(self.src), '--commit', self.revision, '--evidence', str(self.good)]
        return subprocess.run(cmd, capture_output=True, check=False)

    def test_duplicate_json_members_through_real_cli(self):
        cases = [
            ('metadata.json', b'"version":1', b'"version":0'),
            ('prefix/.crates2.json', b'"profile":"release"', b'"profile":"debug"'),
            ('build.jsonl', b'"success":true', br'"\u0073uccess":false'),
            ('build.jsonl', b'"opt_level":"3"', b'"opt_level":"0"'),
        ]
        for filename, valid, other in cases:
            path = self.good / filename
            original = path.read_bytes()
            records = original.splitlines() if filename == 'build.jsonl' else [original]
            data = b''.join(json.dumps(json.loads(r), separators=(',', ':')).encode() + b'\n'
                            for r in records)
            self.assertIn(valid, data)
            try:
                for pair in ((valid, other), (other, valid), (valid, valid)):
                    with self.subTest(filename=filename, pair=pair):
                        path.write_bytes(data.replace(valid, b','.join(pair), 1))
                        bad = self.run_cli()
                        self.assertNotEqual(bad.returncode, 0)
                        self.assertEqual(bad.stdout, b'')
                        self.assertEqual(bad.stderr,
                                         b'Linux producer check failed: duplicate JSON member in Cargo evidence\n')
            finally:
                path.write_bytes(original)

    def test_selected_package_and_normal_gpui_edge_through_cli(self):
        path = self.good / 'metadata.json'
        original = path.read_bytes()
        data = json.loads(original)
        root = data['resolve']['root']
        nodes = data['resolve']['nodes']
        app, = [n for n in nodes if n['id'] == root]
        edge, = [e for e in app['deps'] if e['name'] == 'gpui']
        gpui = edge['pkg']
        invalid = b'invalid Cargo graph ID'
        graph = b'missing or duplicate selected Cargo graph record'
        normal = b'missing unconditional normal GPUI dependency'

        def probe(reason=None):
            path.write_text(json.dumps(data))
            result = self.run_cli()
            if reason is None:
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, clean.stdout)
            else:
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, b'')
                self.assertEqual(result.stderr, b'Linux producer check failed: ' + reason + b'\n')

        clean = self.run_cli()
        self.assertEqual(clean.returncode, 0, clean.stderr)
        try:
            for rows in (data['packages'], nodes):
                for package_id in (root, gpui):
                    selected, = [row for row in rows if row['id'] == package_id]
                    retained = rows[:]
                    for altered in ([row for row in rows if row is not selected],
                                    [selected, *rows],
                                    [{**selected, 'features': ['private-contradiction']}, *rows]):
                        rows[:] = altered
                        probe(graph)
                        rows[:] = retained
                for bad_id in ([], {}, '', None):
                    rows.append({'id': bad_id, 'name': 'other'})
                    probe(invalid)
                    rows.pop()
            for record, key in ((data['resolve'], 'root'), (edge, 'pkg')):
                previous = record[key]
                record[key] = ['private']
                probe(invalid)
                record[key] = previous
            kinds = edge['dep_kinds']
            conditional = {'kind': None, 'target': 'cfg(windows)'}
            dev = {'kind': 'dev', 'target': None}
            for altered in ([], [{}], [{'kind': None}], [{'target': None}], [dev],
                            [{'kind': 'build', 'target': None}], [{'kind': None, 'target': False}],
                            [conditional], [conditional, dev]):
                edge['dep_kinds'] = altered
                probe(normal)
            edge['dep_kinds'] = kinds
            app['dependencies'].remove(gpui)
            probe(normal)
            app['dependencies'].append(gpui)
            kinds.extend([dev, {'kind': 'build', 'target': 'cfg(unix)'}])
            data['packages'].append({'name': 'unselected', 'id': 'filtered-out'})
            nodes.reverse()
            probe()
        finally:
            path.write_bytes(original)

    def test_version_captures_through_real_cli(self):
        # Keep verbose banners private: packaging details/OS strings can name a producer.
        cargo, rustc = (self.good / (tool + '-version.txt') for tool in ('cargo', 'rustc'))
        c, r = cargo.read_bytes(), rustc.read_bytes()
        private = b'private: /not-for-sharing/producer'
        try:
            cargo.write_bytes(c + private + b'\n')
            ok = self.run_cli()
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertNotIn(private, ok.stdout)
            parsed = json.loads(ok.stdout)
            for name, contents in [('cargo', cargo.read_bytes()), ('rustc', r)]:
                report = parsed['toolchain_reports'][name]
                self.assertEqual(report['report_sha256'], hashlib.sha256(contents).hexdigest())
                self.assertRegex(report['commit'], r'^[a-f0-9]{40}$')
            # Even a self-consistent rustc banner is not the build tracker if it differs.
            for role, changed in [
                (cargo, None), (rustc, None), (cargo, c.replace(b'host: ', b'actual-host: ')),
                (cargo, c + b'release: 9.9.9\n'), (cargo, r),
                (cargo, c.replace(b'commit-hash: ', b'unknown-field: ')),
                (rustc, r + private + b'\n'), (cargo, b'x' * 16385),
            ]:
                with self.subTest(role=role.name, prefix=repr(changed)[:24]):
                    if changed is None:
                        role.unlink()
                    else:
                        role.write_bytes(changed)
                    bad = self.run_cli()
                    self.assertNotEqual(bad.returncode, 0)
                    self.assertEqual(bad.stdout, b'')
                    self.assertNotIn(private, bad.stderr)
                    role.write_bytes(c if role == cargo else r)
        finally:
            cargo.write_bytes(c)
            rustc.write_bytes(r)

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
