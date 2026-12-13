#!/usr/bin/env python3
"""Offline contract tests. The small ELF header is a fixture, never executed."""
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('preview', Path(__file__).with_name('linux-preview-cargo-notices.py'))
pr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pr)
inv = pr.inv


class Checks(unittest.TestCase):
    pin = 'a' * 40
    cargo = 'cargo fixture'
    rust = 'rustc fixture\nhost: ' + pr.TARGET

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.src = self.root / 'project'
        self.src.mkdir()
        self.cache = self.root / 'cache'
        self.cache.mkdir()
        self.package = self.root / 'package'
        self.package.mkdir()
        self.notices = {}
        for path in inv.PROJECT_NOTICES:
            (self.src / path).parent.mkdir(parents=True, exist_ok=True)
            data = ('fixture: ' + path + '\r\n').encode()
            self.notices[path] = data
            (self.src / path).write_bytes(data)
        self.info = (f'Artifact: Linux X11 focus preview (development build, not a release)\n'
                     f'Source: https://github.com/conefedu/purrminal/tree/{self.pin}\n'
                     f'Commit: {self.pin}\nTarget: {pr.TARGET}\n')

    def tar(self, rows, mode='w'):
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode=mode) as t:
            for name, data in rows:
                m = tarfile.TarInfo(name)
                m.size = len(data)
                t.addfile(m, io.BytesIO(data))
        return buf.getvalue()

    def pack(self, *, info=None):
        (self.package / 'build-info.txt').write_bytes((info or self.info).encode())
        (self.package / 'notices.tar').write_bytes(self.tar(self.notices.items()))
        elf = bytearray(64)
        elf[:7] = b'\x7fELF\x02\x01\x01'
        elf[16:20] = b'\x03\0>\0'
        (self.package / 'purrminal').write_bytes(elf)
        sums = ''.join(inv.sha((self.package / n).read_bytes()) + '  ' + n + '\n' for n in pr.prefix.FILES)
        (self.package / 'SHA256SUMS').write_text(sums)
        return inv.sha(sums.encode())

    def test_recipient_binding_no_execute_or_extract(self):
        sha = self.pack()
        files, sums, info, tar = pr.authenticate(self.package, self.pin, sha)
        self.assertEqual(files['purrminal'], inv.sha((self.package / 'purrminal').read_bytes()))
        self.assertEqual(inv.sha(sums), sha)
        self.assertEqual(pr.check_notices(tar, self.src), {k: inv.sha(v) for k,v in self.notices.items()})
        self.assertEqual(info.decode(), self.info)

    def test_different_hash_commit_target_or_content_fails(self):
        for pin, target, wrong_sum, mutate in ((self.pin, pr.TARGET, True, False), ('b'*40, pr.TARGET, False, False),
                                              (self.pin, 'aarch64-linux', False, False),
                                              (self.pin, pr.TARGET, False, True)):
            sha = self.pack(info=self.info.replace(pr.TARGET, target))
            if mutate:
                (self.package / 'purrminal').write_bytes(b'changed')
            with self.subTest(pin=pin,target=target,mutate=mutate), self.assertRaises(ValueError):
                pr.authenticate(self.package, pin, '0'*64 if wrong_sum else sha)
        (self.package / 'extra').touch()
        with self.assertRaisesRegex(ValueError, 'contents'):
            pr.authenticate(self.package, self.pin, sha)

    def test_bundled_notices_must_match_commit_without_extras_or_duplicates(self):
        rows = list(self.notices.items())
        for bad in [rows[:-1], rows + rows[:1], rows + [('../outside', b'text')], [(rows[0][0],b'other')] + rows[1:]]:
            with self.subTest(size=len(bad)), self.assertRaises(ValueError):
                pr.check_notices(self.tar(bad), self.src)

    def recipe(self, legacy=False):
        builder = self.src / pr.BUILDER
        builder.parent.mkdir()
        builder.write_bytes(b'reviewed fixture builder\n')
        gpui = self.tar([('gpui-0.2.2/LICENSE-APACHE', b'fixture original\n'),
                         ('gpui-0.2.2/state', b'base\n')], 'w:gz')
        (self.cache / 'gpui-0.2.2.crate').write_bytes(gpui)
        archive_sha = inv.sha(gpui)
        patches = []
        for (path, _), before, after in zip(pr.PATCHES, ['base', 'focus'], ['focus', 'repeat']):
            body = f'--- a/state\n+++ b/state\n@@ -1 +1 @@\n-{before}\n+{after}\n'.encode()
            (self.src / path).parent.mkdir(exist_ok=True)
            (self.src / path).write_bytes(body)
            patches.append((path, inv.sha(body)))
        manifest = b'[package]\nname = "purrminal"\n[patch.crates-io]\n'
        lock = b'[[package]]\nname = "gpui"\nversion = "0.2.2"\n'
        orig = lock + f'source = "{inv.REGISTRY}"\nchecksum = "{archive_sha}"\n'.encode()
        if not legacy:
            manifest += b'gpui = { path = "patches/gpui-0.2.2" }\n'
            orig = lock
            self.info += f'GPUI source: {pr.PREVIEW_SOURCE}\n'
        (self.src / 'Cargo.lock').write_bytes(orig)
        (self.src / 'Cargo.toml').write_bytes(manifest)
        self.info += (f'Source Cargo.lock SHA-256: {inv.sha(orig)}\nPatched Cargo.lock SHA-256: {inv.sha(lock)}\n'
                      f'GPUI crate SHA-256: {archive_sha}\n{self.cargo}\n{self.rust}\n')
        for key, value in [('LEGACY_BUILDER_SHA' if legacy else 'BUILDER_SHA', inv.sha(builder.read_bytes())), ('CRATE_SHA',archive_sha),
                           ('PATCHES',tuple(patches))]:
            self.enterContext(patch.object(pr, key, value))
        self.enterContext(patch.object(inv, 'readout', side_effect=lambda tool,*_,**kw: self.rust if tool == 'rustc' else self.cargo))
        return orig, lock

    def test_real_patches_in_order_and_both_lock_identities(self):
        orig, lock = self.recipe()
        patched, recipe, extra = pr.prepare(self.src, self.info, self.cache)
        self.assertEqual((patched['root'] / 'state').read_text(), 'repeat\n')
        self.assertEqual(recipe['source_cargo_lock_sha256'], inv.sha(orig))
        self.assertEqual(recipe['effective_cargo_lock_sha256'], inv.sha(lock))
        self.assertEqual((self.src / 'Cargo.lock').read_bytes(), lock)
        self.assertNotEqual(recipe['source_cargo_toml_sha256'], recipe['effective_cargo_toml_sha256'])
        self.assertEqual([kv['path'] for kv in patched['patches']], [p for p,_ in pr.PATCHES])
        self.assertEqual({n:inv.sha(b) for n,b in extra.items()}, {'preview/' + p:h for p,h in pr.PATCHES})

    def test_legacy_preview_with_registry_lock_still_reconstructs(self):
        orig, lock = self.recipe(legacy=True)
        _, recipe, _ = pr.prepare(self.src, self.info, self.cache)
        self.assertNotEqual(orig, lock)
        self.assertEqual(recipe['builder_sha256'], pr.LEGACY_BUILDER_SHA)
        self.assertEqual(recipe['effective_cargo_lock_sha256'], inv.sha(lock))

    def test_vendored_recipe_rejects_substituted_normal_override(self):
        self.recipe()
        path = self.src / 'Cargo.toml'
        path.write_bytes(path.read_bytes().replace(b'patches/gpui-0.2.2', b'/other/gpui'))
        with self.assertRaisesRegex(ValueError, 'ordinary GPUI override'):
            pr.prepare(self.src, self.info, self.cache)

    def test_receipt_hashes_and_exact_toolchain_required(self):
        self.recipe()
        for field in ('Source Cargo.lock SHA-256', 'GPUI crate SHA-256'):
            for bad in (self.info.replace(field + ': ', field + ': 0'), self.info + field + ':extra\n'):
                with self.subTest(field=field), self.assertRaises(ValueError):
                    pr.prepare(self.src, bad, self.cache)
        with self.assertRaisesRegex(ValueError, 'versions'):
            pr.prepare(self.src, self.info.replace(self.cargo, 'cargo other'), self.cache)
        with self.assertRaisesRegex(ValueError, 'effective lock'):
            pr.prepare(self.src, self.info.replace('Patched Cargo.lock SHA-256: ', 'Patched Cargo.lock SHA-256: 0'),
                       self.cache)

    def test_builder_and_base_are_fixed(self):
        self.recipe()
        script = self.src / pr.BUILDER
        original = script.read_bytes()
        script.write_bytes(original + b'change')
        with self.assertRaisesRegex(ValueError, 'unknown Linux preview recipe'):
            pr.prepare(self.src, self.info, self.cache)
        script.write_bytes(original)
        (self.cache / 'gpui-0.2.2.crate').write_bytes(b'not the archive')
        with self.assertRaisesRegex(ValueError, 'base crate digest'):
            pr.prepare(self.src, self.info, self.cache)

    def test_changed_patch_rejected_before_application(self):
        self.recipe()
        (self.src / pr.PATCHES[0][0]).write_bytes(b'unknown patch')
        with self.assertRaisesRegex(ValueError, 'unreviewed GPUI patch'):
            pr.prepare(self.src, self.info, self.cache)

    def test_graph_collects_real_patched_path_and_denies_other_outside_paths(self):
        root = self.root / 'gpui-0.2.2'
        for folder, name, deps in [(self.src, 'purrminal', '[dependencies]\ngpui={path="../gpui-0.2.2"}'),
                                   (root, 'gpui', '')]:
            (folder / 'src').mkdir(parents=True)
            (folder / 'src/lib.rs').write_text('')
            (folder / 'Cargo.toml').write_text(f'[package]\nname="{name}"\nversion="0.2.2"\n'
                                               f'edition="2021"\nlicense="MIT"\n{deps}\n')
        (root / 'LICENSE').write_bytes(b'fixture patched notice\n')
        subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=self.src, capture_output=True, check=True)
        patched = dict(identity=('gpui','0.2.2'), root=root, base_sha256='1'*64, patches=[])
        manifest, blobs = inv.collect(self.src,self.pin,pr.TARGET,self.cache,patched=patched)
        gpu, = [p for p in manifest['packages'] if p['source'] == 'patched-crates.io']
        self.assertEqual(gpu['base_crate_sha256'], '1'*64)
        self.assertEqual(blobs[gpu['files']['LICENSE']], b'fixture patched notice\n')
        for wrong in (None, {**patched, 'root':self.src}):
            with self.assertRaises(ValueError):
                inv.collect(self.src,self.pin,pr.TARGET,self.cache,patched=wrong)

    def test_new_output_outside_package_repo_and_cache(self):
        pin = inv.readout('git','rev-parse','HEAD',cwd=inv.ROOT).strip()
        occupied = self.root / 'occupied.zip'
        occupied.write_bytes(b'keep')
        for p in (occupied, self.package / 'x.zip', self.cache / 'x.zip', inv.ROOT / 'x.zip'):
            with self.assertRaisesRegex(ValueError, 'new output outside'):
                pr.generate(self.package, pin, '0'*64, self.cache, p)
        self.assertEqual(occupied.read_bytes(), b'keep')

    def test_receipts_texts_patches_and_extra_members_verified_offline(self):
        self.check_recipient(legacy=False)

    def test_recipient_can_still_verify_an_older_registry_lock_preview(self):
        self.check_recipient(legacy=True)

    def recipient_fixture(self, legacy):
        effective = ('2' if legacy else '1') * 64
        builder = pr.LEGACY_BUILDER_SHA if legacy else pr.BUILDER_SHA
        self.info += (f'Source Cargo.lock SHA-256: {"1"*64}\nPatched Cargo.lock SHA-256: {effective}\n'
                      f'GPUI crate SHA-256: {pr.CRATE_SHA}\n')
        if not legacy:
            self.info += f'GPUI source: {pr.PREVIEW_SOURCE}\n'
        digest = self.pack()
        members, sums, info, _ = pr.authenticate(self.package, self.pin, digest)
        patches = [{'path': p, 'sha256': key} for p, key in pr.PATCHES]
        docs = {p: inv.sha(v) for p, v in self.notices.items()}
        gpui = dict(name='gpui', version=pr.BASE, source='patched-crates.io', files={}, review=['fixture'],
                    base_crate_sha256=pr.CRATE_SHA, patches=patches)
        m = dict(format=2, variant='linux-x11-focus-preview', commit=self.pin, target=pr.TARGET,
                 root_package='purrminal', features='default', edges=['normal','build'], packages=[gpui],
                 preview_package={'sha256sums_sha256':digest, 'members':members},
                 source_cargo_lock_sha256='1'*64, effective_cargo_lock_sha256=effective,
                 patches=patches, builder=pr.BUILDER, builder_sha256=builder,
                 gpui_base_crate_sha256=pr.CRATE_SHA, project_notices=docs)
        extra = {'preview/build-info.txt':info,'preview/SHA256SUMS':sums}
        for p, _ in pr.PATCHES:
            extra['preview/' + p] = (inv.ROOT / p).read_bytes()
        blobs = {inv.sha(v):v for v in self.notices.values()}
        return digest, m, blobs, extra

    def test_supplement_must_retain_pending_review(self):
        digest, m, blobs, extra = self.recipient_fixture(legacy=False)
        m['packages'][0]['review'] = []
        text = b'fixture original notice'
        key = inv.sha(text)
        blobs[key] = text
        missing = 'no-package-license-text-detected'
        partial = 'upstream-full-texts-incomplete'
        full = {'files': {'LICENSE': {'sha256': key, 'git_blob': inv.git_blob(text)}}}
        supplement = {**full, 'unverified_full_texts': ['Apache-2.0']}
        row = dict(name='example', version='1.2.3', source=inv.REGISTRY, files={}, license='MIT/Apache-2.0',
                   archive_review=[missing], supplement=supplement, review=[partial])
        for i, (change, code) in enumerate([
            ({}, 2),
            (dict(supplement=full, review=[]), 0),
            (dict(review=[]), 1),
            (dict(supplement=full), 1),
            (dict(archive_review=['declared-file-unavailable', missing]), 1),
            (dict(archive_review=['declared-file-unavailable', missing], review=['declared-file-unavailable'],
                  supplement=full), 2),
            (dict(archive_review=[missing, partial], supplement=full), 1),
            (dict(archive_review=[missing, missing]), 1),
            (dict(supplement={}), 1),
            (dict(supplement={**full, 'unverified_full_texts': ['other']}), 1),
        ]):
            with self.subTest(change=change):
                out = self.root / f'review-{i}.zip'
                inv.write_zip(out, {**m, 'packages': m['packages'] + [{**row, **change}]}, blobs, evidence=extra)
                result = subprocess.run([
                    sys.executable, '-IB', pr.__file__, '--package', self.package, '--commit', self.pin,
                    '--manifest-sha256', digest, '--verify', out, '--companion-sha256', inv.sha(out.read_bytes()),
                    '--list-review', '--fail-on-review',
                ], capture_output=True, text=True)
                self.assertEqual(result.returncode, code, result.stdout + result.stderr)
                if code == 1:
                    self.assertNotIn('Verified', result.stdout)
                    self.assertIn('review', result.stderr)
                elif code == 2:
                    self.assertIn('declared-file-unavailable' if change else 'missing full texts: Apache-2.0',
                                  result.stdout)

    def check_recipient(self, legacy):
        digest, m, blobs, extra = self.recipient_fixture(legacy)
        gpui, = m['packages']
        if not legacy:
            header = b'// Copyright example\n'
            key = inv.sha(header)
            blobs[key] = header
            m['packages'].append(dict(name='example', version='1.2.3', source=inv.REGISTRY, files={},
                                      review=['no-package-license-text-detected'], archive_headers={'src/lib.rs':key}))
        # Even if an issuer supplies a new, matching ZIP digest, its internal receipts,
        # references and originals must be self-consistent.
        for i, (manifest, texts, evidence) in enumerate([
            (m, blobs, extra),
            ({**m, 'variant':'stock'}, blobs, extra),
            ({**m, 'builder_sha256':pr.BUILDER_SHA if legacy else pr.LEGACY_BUILDER_SHA}, blobs, extra),
            (m, {**blobs,next(iter(blobs)):b'changed'}, extra),
            (m, blobs, {**extra, 'unlisted':b'fail'}),
            (m, blobs, {**extra,'preview/build-info.txt':b'wrong'}),
            (m, blobs, {**extra, 'preview/' + pr.PATCHES[0][0]:b'wrong'}),
            ({**m, 'packages':[{**gpui,'source':'workspace'}]}, blobs, extra),
        ]):
            out = self.root / f'{i}.zip'
            inv.write_zip(out,manifest,texts,evidence=evidence)
            checksum = inv.sha(out.read_bytes())
            if i == 0:
                self.assertEqual(pr.verify(self.package,self.pin,digest,out,checksum),1 if legacy else 2)
                if not legacy:
                    bad = self.root / 'changed-header.zip'
                    inv.write_zip(bad,m,{**blobs,key:b'other'},evidence=extra)
                    with self.assertRaisesRegex(ValueError, 'original text digest'):
                        pr.verify(self.package,self.pin,digest,bad,inv.sha(bad.read_bytes()))
                with self.assertRaisesRegex(ValueError, 'companion digest'):
                    pr.verify(self.package,self.pin,digest,out,'0'*64)
            else:
                with self.subTest(case=i), self.assertRaises(ValueError):
                    pr.verify(self.package,self.pin,digest,out,checksum)

    def test_companion_evidence_entries_deterministic(self):
        manifest = {'variant':'linux-x11-focus-preview'}
        blobs = {inv.sha(b'example'):b'example'}
        extra = {'preview/z':b'z', 'preview/a':b'a'}
        a,b = self.root / 'a.zip',self.root / 'b.zip'
        inv.write_zip(a,manifest,blobs,evidence=extra)
        inv.write_zip(b,manifest,blobs,evidence=dict(reversed(extra.items())))
        self.assertEqual(a.read_bytes(),b.read_bytes())
        with zipfile.ZipFile(a) as z:
            self.assertEqual(z.read('preview/z'), b'z')
            self.assertEqual(json.loads(z.read('inventory.json')), manifest)


if __name__ == '__main__':
    unittest.main()
