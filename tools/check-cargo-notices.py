#!/usr/bin/env python3
"""Exercise the Cargo inventory without downloading dependencies or running any crate."""
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('inventory', Path(__file__).with_name('cargo-notices.py'))
inventory = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inventory)


class Checks(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.work = Path(self.tmp.name)

    def make_crate(self, declaration, files, *, extra_link=False):
        archive = self.work / 'example-1.2.3.crate'
        files = {'Cargo.toml': b'[package]\nname="example"\nversion="1.2.3"\n' + declaration, **files}
        with tarfile.open(archive, 'w:gz') as t:
            for n, data in files.items():
                e = tarfile.TarInfo('example-1.2.3/' + n)
                e.size = len(data)
                t.addfile(e, io.BytesIO(data))
            if extra_link:
                e = tarfile.TarInfo('example-1.2.3/LICENSE')
                e.type = tarfile.SYMTYPE
                e.linkname = '../unrelated.txt'
                t.addfile(e)
        return archive, hashlib.sha256(archive.read_bytes()).hexdigest()

    def summarize(self, *args, **kwargs):
        path, digest = self.make_crate(*args, **kwargs)
        blobs = {}
        return inventory.crate_info(path, 'example', '1.2.3', digest, blobs), blobs

    def test_raw_texts_and_deterministic_bundle(self):
        body = b'fixture notice\r\n'
        contents = {'LEGAL.md': body, 'licenses/art.txt': b'different', 'src/lib.rs': b'not included',
                    'LICENSE-MIT': body, 'vendor/tiny/COPYING': b'vendored text'}
        info, blobs = self.summarize(b'license-file="./LEGAL.md"\n', contents)
        self.assertEqual(info['review'], [])
        self.assertEqual(set(info['files']), set(contents) - {'src/lib.rs'})
        self.assertEqual(len(blobs), 3)
        self.assertEqual(info['files']['LEGAL.md'], info['files']['LICENSE-MIT'])
        manifest = {'packages': [info]}
        a, b = self.work / 'a.zip', self.work / 'b.zip'
        inventory.write_zip(a, manifest, blobs)
        inventory.write_zip(b, manifest, dict(reversed(list(blobs.items()))))
        self.assertEqual(a.read_bytes(), b.read_bytes())
        with zipfile.ZipFile(a) as z:
            self.assertEqual(json.loads(z.read('inventory.json')), manifest)
            self.assertEqual(set(z.namelist()), {'inventory.json', *('texts/' + k + '.txt' for k in blobs)})
            self.assertEqual(z.read('texts/' + info['files']['LEGAL.md'] + '.txt'), body)
        with self.assertRaises(FileExistsError):
            inventory.write_zip(a, manifest, blobs)

    def test_digest_required_before_reading_archive(self):
        path, _ = self.make_crate(b'license="MIT"', {'LICENSE': b'text'})
        with self.assertRaisesRegex(ValueError, 'digest mismatch'):
            inventory.crate_info(path, 'example', '1.2.3', '0' * 64, {})
        path.write_bytes(b'not a tar')
        with self.assertRaisesRegex(ValueError, 'digest mismatch'):
            inventory.crate_info(path, 'example', '1.2.3', '0' * 64, {})

    def test_incomplete_license_is_visible(self):
        info, _ = self.summarize(b'license="MIT"', {'NOTICE': b'acknowledgement', 'LICENSE-MIT': b'   ',
                                                     'vendor/sample/LICENSE': b'nested-only'})
        self.assertEqual(info['review'], ['no-package-license-text-detected'])
        self.assertEqual(info['license'], 'MIT')
        info, _ = self.summarize(b'', {'LICENSE': b'text without declaration'})
        self.assertEqual(info['review'], ['no-license-declaration'])

    def test_declared_file_must_belong_to_crate(self):
        for declared in ('../unrelated.txt', 'LICENSE'):
            with self.subTest(declared=declared):
                info, blobs = self.summarize(f'license-file="{declared}"'.encode(), {}, extra_link=True)
                self.assertIn('declared-file-unavailable', info['review'])
                self.assertFalse(blobs)

    def test_review_hint_requires_plain_repository_and_pinned_revision(self):
        rev = 'a' * 40
        vcs = {'.cargo_vcs_info.json': json.dumps({'git': {'sha1': rev}}).encode()}
        for repository, link in [('https://github.com/example/lib.git', f'https://github.com/example/lib/tree/{rev}'),
                                 ('https://user@github.com/example/lib', None), ('https://example.org/lib', None)]:
            info, _ = self.summarize(f'license="MIT"\nrepository="{repository}"'.encode(), vcs)
            self.assertEqual(info.get('upstream_review_hint'), link)
        info, _ = self.summarize(b'license="MIT"\nrepository="https://github.com/example/lib"',
                                 {'.cargo_vcs_info.json': b'{"git":{"sha1":"main"}}'})
        self.assertNotIn('upstream_review_hint', info)

    def test_native_graph_includes_build_but_not_dev_or_foreign_target(self):
        # Isolated source without a registry, checkout, new Git branch or external toolchain download.
        src = self.work / 'proj'
        src.mkdir()
        (src / 'src').mkdir()
        (src / 'src/main.rs').write_text('fn main() {}')
        (src / 'Cargo.toml').write_text('''[package]
name="purrminal"
version="0.1.0"
edition="2021"
[dependencies]
regular={path="deps/regular"}
[build-dependencies]
builder={path="deps/builder"}
[dev-dependencies]
testonly={path="deps/testonly"}
[target.'cfg(target_os="none")'.dependencies]
foreign={path="deps/foreign"}
''')
        for name in ('regular', 'builder', 'testonly', 'foreign'):
            folder = src / 'deps' / name
            (folder / 'src').mkdir(parents=True)
            (folder / 'src/lib.rs').write_text('')
            (folder / 'Cargo.toml').write_text(f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2021"')
        subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=src, capture_output=True, check=True)
        host = next(v[6:] for v in inventory.readout('rustc', '-vV', cwd=src).splitlines() if v.startswith('host: '))
        self.assertEqual(inventory.selected(src, host), [('builder', '0.1.0'), ('purrminal', '0.1.0'), ('regular', '0.1.0')])

    def test_cli_rejects_unpinned_commit_and_preserves_previous_output(self):
        pinned = inventory.readout('git', 'rev-parse', 'HEAD', cwd=inventory.ROOT).strip()
        path = self.work / 'result.zip'
        def run(pin):
            return subprocess.run([sys.executable, inventory.__file__, '--commit', pin, '--crate-cache', self.work,
                                   '--output', path], capture_output=True, text=True)
        self.assertNotEqual(run('HEAD').returncode, 0)
        self.assertFalse(path.exists())
        path.write_bytes(b'older result')
        self.assertNotEqual(run(pinned).returncode, 0)
        self.assertEqual(path.read_bytes(), b'older result')


if __name__ == '__main__':
    unittest.main()
