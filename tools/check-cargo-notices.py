#!/usr/bin/env python3
"""Exercise the Cargo inventory without downloading dependencies or running any crate."""
import copy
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

    def test_dirty_revision_is_only_a_comparison_base(self):
        rev = 'b' * 40
        link = f'https://github.com/example/lib/tree/{rev}'
        for dirty in (True, False, None, 0, 1, 'false', 'true'):
            with self.subTest(dirty=dirty):
                vcs = json.dumps({'git': {'sha1': rev, 'dirty': dirty}}).encode()
                info, blobs = self.summarize(b'license="MIT"\nrepository="https://github.com/example/lib"',
                                             {'.cargo_vcs_info.json': vcs})
                self.assertEqual(info.get('upstream_review_hint'), link if dirty is False else None)
                self.assertEqual(info.get('upstream_review_dirty_base'), link if dirty is True else None)
                self.assertEqual(info['review'], ['no-package-license-text-detected'])
                self.assertNotIn('supplement', info)
                self.assertFalse(blobs)
                row = dict(info, name='example', version='1.2.3')
                line, = inventory.review_rows({'packages': [row]})
                self.assertEqual('comparison only' in line, dirty is True)
                self.assertNotIn(link, line)

    def test_archive_headers_preserve_bytes_and_never_clear_review(self):
        head = b'// Copyright example\r\n// Licensed under fixture terms.\r\n'
        files = {'src/lib.rs': head + b'\r\nfn private() {}\r\n'}
        path, digest = self.make_crate(b'license="MIT"', files)
        key = inventory.sha(head)
        row = dict(name='example', version='1.2.3', declaration='MIT', crate_sha256=digest,
                   archive_headers={'src/lib.rs': key})
        blobs = {}
        info = inventory.crate_info(path, 'example', '1.2.3', digest, blobs, row, self.work)
        self.assertEqual(info['review'], ['no-package-license-text-detected'])
        self.assertEqual(info['archive_headers'], row['archive_headers'])
        self.assertNotIn('supplement', info)
        self.assertEqual(info['files'], {})
        self.assertEqual(blobs, {key: head})
        for invalid in ({'review': []}, {'supplement': {}}, {'review': info['review'][0]}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                inventory.archive_headers({**info, **invalid})
        for bad in (dict(name='other'), dict(version='2'), dict(crate_sha256='a'*64),
                    dict(declaration='Zlib'), dict(repository='other'),
                    dict(archive_headers={}), dict(archive_headers={'../lib.rs':key}),
                    dict(archive_headers={'src/missing.rs':key}),
                    dict(archive_headers={'src/lib.rs': inventory.sha(head.replace(b'\r', b''))}),
                    dict(archive_headers={'src/lib.rs': inventory.sha(files['src/lib.rs'])})):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                inventory.crate_info(path, 'example', '1.2.3', digest, {}, {**row, **bad}, self.work)

    def test_block_header_stops_before_code_and_preserves_bytes(self):
        header = b'/*\r\n * source notice\r\n */'
        for suffix in (b'', b'\n', b'\r\n'):
            body = header + suffix
            self.assertEqual(inventory.block_header(body), body)
            if suffix:
                self.assertEqual(inventory.block_header(body + b'//! docs\nfn example() {}'), body)
        for bad in (b'no header', b' /*\n */', b'/*\n', b'/*\n/* nested */\n */', header + b' fn example() {}'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                inventory.block_header(bad)

    def test_combined_evidence_binds_the_whole_reviewed_record(self):
        data = inventory.load_supplement(inventory.ROOT)[0]['zune-inflate', '0.2.54']
        supplement = dict(upstream=f"https://github.com/{data['repository']}/tree/{data['revision']}",
                          package_manifest=data['manifest'], manifest_sha256=data['manifest_sha256'],
                          repository_field=data['repository_field'], unverified_full_texts=data['unverified_full_texts'],
                          files={r['path']: dict(sha256=r['sha256'], git_blob=r['git_blob']) for r in data['notices']})
        row = dict(name=data['name'], version=data['version'], source=inventory.REGISTRY, files={},
                   crate_sha256=data['crate_sha256'], license=data['declaration'], license_file=None,
                   archive_review=['no-package-license-text-detected'], review=['upstream-full-texts-incomplete'],
                   supplement=supplement, archive_headers=data['archive_headers'])
        self.assertEqual(inventory.archive_headers(row), data['archive_headers'])
        self.assertEqual(inventory.supplement_review(row, data['name']), row['review'])
        for bad in (dict(review=[]), dict(name='other'), dict(crate_sha256='0' * 64),
                    dict(archive_headers={'src/lib.rs': data['archive_headers']['src/lib.rs']}),
                    dict(supplement=dict(supplement, unverified_full_texts=['MIT']))):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                inventory.archive_headers({**row, **bad})

    def supplemental_fixture(self, *, dirty=False, declaration=b'license="MIT"', orig=None):
        rev = 'b' * 40
        if orig is None:
            orig = b'[package]\nname="example"\n'
        text = b'fixture-only original text\r\n'
        path, digest = self.make_crate(declaration + b'\nrepository="https://github.com/example/lib"', {
            'Cargo.toml.orig': orig,
            '.cargo_vcs_info.json': json.dumps({'git': {'sha1': rev, 'dirty': dirty},
                                                'path_in_vcs': 'crates/example'}).encode()})
        key = inventory.sha(text)
        (self.work / (key + '.txt')).write_bytes(text)
        row = {'name': 'example', 'version': '1.2.3', 'crate_sha256': digest, 'declaration': 'MIT',
               'repository': 'example/lib', 'revision': rev, 'manifest': 'crates/example/Cargo.toml',
               'manifest_sha256': inventory.sha(orig), 'notices': [
                   {'path': 'LICENSE', 'sha256': key,
                    'git_blob': hashlib.sha1(b'blob ' + str(len(text)).encode() + b'\0' + text,
                                            usedforsecurity=False).hexdigest()}]}
        return path, digest, row, text

    def test_verified_supplement_is_distinct_from_crate_files(self):
        path, digest, row, text = self.supplemental_fixture()
        original = inventory.crate_info(path, 'example', '1.2.3', digest, {})
        blobs = {}
        info = inventory.crate_info(path, 'example', '1.2.3', digest, blobs, row, self.work)
        self.assertEqual(info['archive_review'], original['review'])
        self.assertIn('no-package-license-text-detected', info['archive_review'])
        self.assertEqual(info['review'], [])
        self.assertFalse(info['files'])
        self.assertEqual(info['supplement']['files']['LICENSE']['sha256'], inventory.sha(text))
        self.assertEqual(blobs, {inventory.sha(text): text})
        self.assertTrue(info['supplement']['upstream'].endswith(row['revision']))

    def test_unsupported_supplement_bindings_fail_closed(self):
        path, digest, row, _ = self.supplemental_fixture()
        for field, value in [('name', 'another'), ('version', '2'), ('repository', 'other/example'),
                             ('revision', 'c' * 40), ('crate_sha256', '0' * 64), ('declaration', 'CC0'),
                             ('manifest', 'other/Cargo.toml'), ('manifest_sha256', '0' * 64)]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                inventory.crate_info(path, 'example', '1.2.3', digest, {}, {**row, field: value}, self.work)
        path, digest, row, _ = self.supplemental_fixture(dirty=True)
        with self.assertRaisesRegex(ValueError, 'unclean'):
            inventory.crate_info(path, 'example', '1.2.3', digest, {}, row, self.work)

    def test_supplement_does_not_clear_unrelated_obligation(self):
        path, digest, row, _ = self.supplemental_fixture(declaration=b'license-file="UNAVAILABLE"')
        row['declaration'] = None
        info = inventory.crate_info(path, 'example', '1.2.3', digest, {}, row, self.work)
        self.assertEqual(info['review'], ['declared-file-unavailable'])

    def test_supplement_requires_exact_safe_originals(self):
        path, digest, row, _ = self.supplemental_fixture()
        for field, v in [('path', 'vendor/other/LICENSE'), ('path', '../LICENSE'), ('path', '/LICENSE'),
                         ('path', 'NOTICE'), ('path', '.hidden'), ('git_blob', 'c' * 40),
                         ('sha256', '../unrelated'), ('sha256', '0' * 64)]:
            with self.subTest(field=field, v=v), self.assertRaises(ValueError):
                wrong = copy.deepcopy(row)
                wrong['notices'][0][field] = v
                inventory.crate_info(path, 'example', '1.2.3', digest, {}, wrong, self.work)
        with self.assertRaises(ValueError):
            inventory.crate_info(path, 'example', '1.2.3', digest, {}, {**row, 'notices': row['notices'] * 2}, self.work)
        (self.work / (row['notices'][0]['sha256'] + '.txt')).write_bytes(b'other text')
        with self.assertRaisesRegex(ValueError, 'digest mismatch'):
            inventory.crate_info(path, 'example', '1.2.3', digest, {}, row, self.work)

    def test_uniform_git_checkout_is_reversible_and_digests_both_manifests(self):
        git = b'[package]\nname="example"\n'; original = git.replace(b'\n', b'\r\n')
        path, digest, row, _ = self.supplemental_fixture(orig=original)
        self.assertNotEqual(row['manifest_sha256'], inventory.sha(git))
        row.update(manifest_checkout='git-lf-crate-crlf', manifest_git_blob=inventory.git_blob(git),
                   archive_manifest_sha256=inventory.sha(original), manifest_sha256=inventory.sha(git))
        got = inventory.crate_info(path, 'example', '1.2.3', digest, {}, row, self.work)['supplement']
        self.assertEqual(got['manifest_git_blob'], inventory.git_blob(git))
        self.assertEqual(got['archive_manifest_sha256'], inventory.sha(original))
        for field in ('manifest_git_blob', 'archive_manifest_sha256', 'manifest_sha256', 'manifest_checkout'):
            with self.subTest(field=field), self.assertRaises(ValueError):
                inventory.crate_info(path, 'example', '1.2.3', digest, {}, {**row, field: '0' * 64}, self.work)
        # Even a matching normalized checksum is not sufficient for mixed EOLs/bare CRs.
        for bad in [git, b'[package]\r\nname="example"\n', b'[package]\rname="example"\r\n']:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                inventory.upstream_manifest({**row, 'archive_manifest_sha256': inventory.sha(bad)}, bad)

    def test_declared_subtree_is_locator_not_ref_for_source(self):
        url = 'https://github.com/example/lib/tree/trunk/crates/example'
        vcs = {'path_in_vcs': 'crates/example'}
        self.assertEqual(inventory.supplement_upstream({'repository': url}, vcs, 'repository'), 'example/lib')
        self.assertEqual(inventory.supplement_upstream({'homepage': url}, vcs, 'homepage'), 'example/lib')
        for unsafe in (url + '/other', url + '?x', url.replace('trunk', '..'), url.replace('github.com', 'example.org'),
                       url.replace('github.com', 'me@github.com'), url.replace('/tree/', '/blob/')):
            with self.subTest(unsafe=unsafe):
                self.assertIsNone(inventory.supplement_upstream({'repository': unsafe}, vcs, 'repository'))
        self.assertIsNone(inventory.supplement_upstream({'repository': url}, {}, 'repository'))
        self.assertIsNone(inventory.supplement_upstream({'homepage': 'https://github.com/example/lib'}, vcs, 'homepage'))
        with self.assertRaises(ValueError):
            inventory.supplement_upstream({'repository': 'different-source', 'homepage': url}, vcs, 'homepage')

    def test_ancestor_license_directories_do_not_include_neighbor_packages(self):
        manifest = 'crates/example/Cargo.toml'
        for valid in ('license/MIT', 'crates/License/APACHE', 'crates/example/LICENSE-MIT'):
            self.assertTrue(inventory.notice_reference(valid, manifest))
        for bad in ('neighbor/license/MIT', 'crates/other/license/MIT', '../license/MIT', '/license/MIT',
                    'license/misc/MIT', 'license/src.rs', 'vendor/LICENSE', 'crates/example/LIC/other'):
            self.assertFalse(inventory.notice_reference(bad, manifest))

    def test_partial_terms_are_evidence_not_clearance(self):
        path, digest, row, _ = self.supplemental_fixture(declaration=b'license="MIT/Apache-2.0"')
        row.update(declaration='MIT/Apache-2.0', unverified_full_texts=['Apache-2.0'])
        info = inventory.crate_info(path, 'example', '1.2.3', digest, {}, row, self.work)
        self.assertEqual(info['archive_review'], ['no-package-license-text-detected'])
        self.assertEqual(info['review'], ['upstream-full-texts-incomplete'])
        self.assertEqual(info['supplement']['unverified_full_texts'], ['Apache-2.0'])
        for bad in ([], ['other'], ['MIT','MIT'], 'MIT'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                inventory.crate_info(path, 'example', '1.2.3', digest, {}, {**row, 'unverified_full_texts':bad}, self.work)

    def test_printable_review_rows_preserve_strict_pending_entries(self):
        rows = [{'name': 'z', 'version': '2', 'review': ['upstream-full-texts-incomplete'],
                 'supplement': {'unverified_full_texts': ['Apache-2.0']}},
                {'name': 'ready', 'version': '3', 'review': []},
                {'name': 'a', 'version': '1', 'review': ['no-package-license-text-detected']}]
        self.assertEqual(list(inventory.review_rows({'packages': rows})), [
            'a 1: no-package-license-text-detected',
            'z 2: upstream-full-texts-incomplete; missing full texts: Apache-2.0'])

    def test_empty_legacy_or_duplicate_catalog(self):
        self.assertEqual(inventory.load_supplement(self.work), ({}, None))
        root = self.work / inventory.DATA_DIR
        root.mkdir(parents=True)
        with self.assertRaisesRegex(ValueError, 'unavailable'):
            inventory.load_supplement(self.work)
        row = self.supplemental_fixture()[2]
        (root / 'sources.json').write_text(json.dumps({'format': 1, 'packages': [row, row]}))
        with self.assertRaisesRegex(ValueError, 'duplicate'):
            inventory.load_supplement(self.work)

    def test_repository_catalog_has_no_orphan_or_altered_texts(self):
        records, _ = inventory.load_supplement(inventory.ROOT)
        self.assertTrue(records)
        root = inventory.ROOT / inventory.DATA_DIR
        referenced = set()
        for row in records.values():
            if 'archive_headers' in row:
                self.assertTrue(inventory.archive_headers({**row, 'review': ['no-package-license-text-detected']}))
                if 'notices' not in row:
                    continue
                self.assertTrue(row['unverified_full_texts'])
            for notice in row['notices']:
                key = notice['sha256']
                self.assertRegex(key, r'^[a-f0-9]{64}$')
                file = root / (key + '.txt')
                self.assertFalse(file.is_symlink())
                data = file.read_bytes()
                self.assertEqual(inventory.sha(data), key)
                self.assertEqual(hashlib.sha1(b'blob ' + str(len(data)).encode() + b'\0' + data,
                                              usedforsecurity=False).hexdigest(), notice['git_blob'])
                referenced.add(file.name)
        self.assertEqual({p.name for p in root.glob('*.txt')}, referenced)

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
