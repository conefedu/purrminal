#!/usr/bin/env python3
"""Bind an offline Cargo notice companion to an existing reviewed Linux X11 x64 preview.
Reads but never runs the recipient ELF. No network fetch, installation, or release."""
import argparse
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile


def load_tool(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + '.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


sys.dont_write_bytecode = True
inv = load_tool('cargo-notices')
prefix = load_tool('linux-preview-prefix')
require, sha = inv.require, inv.sha
TARGET = 'x86_64-unknown-linux-gnu'
BASE = '0.2.2'
CRATE_SHA = '979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707'
BUILDER = 'tools/build-linux-focus-preview.sh'
# A change to the build recipe must be reviewed, not silently described as the old recipe.
BUILDER_SHA = '7264976931665efc2858c60c05c34ce0d954f875f01f4848ebe3f2770c41f614'
LEGACY_BUILDER_SHA = '4c9f603341c2082d0373f543bc83be1f58f7122d1dbe1989e46af9a007f556ac'
PREVIEW_SOURCE = 'pinned archive + X11 focus + detectable repeat (disposable preview)'
PATCHES = (
    ('patches/gpui-0.2.2-x11-focus.patch', '7d287571c095844b5cd620a7e81eebb24368890e997684e2137783bbeeeb546d'),
    ('patches/gpui-0.2.2-x11-detectable-repeat.patch', 'bb491b43303ad05d7db4e499165c6b1c52009634bd68bc8eb2762076794a913d'),
)


def authenticate(package, commit, expected_sum):
    require(inv.HEX160.fullmatch(commit) and inv.HEX256.fullmatch(expected_sum),
            'supply a reviewed full commit and independently trusted SHA256SUMS digest')
    # Common validator hashes every actual file and checks the ELF class/architecture,
    # commit, target and exact set of members without running or extracting anything.
    prefix.validate(package, commit, expected_sum)
    sums = prefix.small(package / 'SHA256SUMS', 1024)
    require(sha(sums) == expected_sum, 'package changed during review')
    digests = {name: h for h, name in re.findall(r'^([a-f0-9]{64})  (.+)$', sums.decode('ascii'), re.M)}
    info = prefix.small(package / 'build-info.txt', 32768)
    notices = prefix.small(package / 'notices.tar', 4 * 1024 * 1024)
    require(sha(info) == digests['build-info.txt'] and sha(notices) == digests['notices.tar'],
            'package metadata changed during review')
    return digests, sums, info, notices


def one_field(info, key):
    lines = [x for x in info.splitlines() if x.startswith(key + ':')]
    require(len(lines) == 1 and lines[0].startswith(key + ': '), 'missing or duplicate preview field: ' + key)
    return lines[0][len(key) + 2:]


def notice_hashes(raw):
    """Hash exactly the eight bundled originals; no tar member is unpacked."""
    files = {}
    with tarfile.open(fileobj=io.BytesIO(raw), mode='r:') as tar:
        for m in tar:
            require(m.isfile() and m.name in inv.PROJECT_NOTICES and m.name not in files
                    and m.size <= inv.LIMIT, 'unexpected, repeated or oversized bundled notice')
            data = tar.extractfile(m).read()
            files[m.name] = sha(data)
    require(set(files) == set(inv.PROJECT_NOTICES), 'missing bundled notice')
    return files


def check_notices(raw, src):
    files = notice_hashes(raw)
    for name, checksum in files.items():
        local = (src / name).resolve(strict=True)
        require(local.is_relative_to(src) and sha(local.read_bytes()) == checksum,
                'bundled notice differs from commit: ' + name)
    return files


def prepare(src, info, cache):
    recipe_sha = sha((src / BUILDER).read_bytes())
    require(recipe_sha in (BUILDER_SHA, LEGACY_BUILDER_SHA), 'unknown Linux preview recipe')
    rust = inv.readout('rustc', '-vV', cwd=src).rstrip('\n')
    cargo = inv.readout('cargo', '-V', cwd=src).strip()
    require(one_field(rust, 'host') == TARGET and info.endswith('\n' + cargo + '\n' + rust + '\n'),
            'use the same native Rust/Cargo versions as the preview receipt')
    old_lock = (src / 'Cargo.lock').read_bytes()
    source_sha = sha(old_lock)
    require(one_field(info, 'Source Cargo.lock SHA-256') == source_sha, 'source lock mismatch')
    require(one_field(info, 'GPUI crate SHA-256') == CRATE_SHA, 'wrong GPUI base')
    gpui = src.parent / ('gpui-' + BASE)
    # Hash before unpacking; only this constant, audited crates.io archive can be read.
    with (cache / (gpui.name + '.crate')).open('rb') as f:
        require(hashlib.file_digest(f, 'sha256').hexdigest() == CRATE_SHA, 'base crate digest mismatch')
        f.seek(0)
        subprocess.run(['tar', '-xz', '-C', src.parent], stdin=f, check=True)
    patches, extra = [], {}
    for path, checksum in PATCHES:  # Keep order: focus first, detectable repeat second.
        patch = (src / path).read_bytes()
        require(sha(patch) == checksum, 'unreviewed GPUI patch: ' + path)
        subprocess.run(['patch', '--directory=' + str(gpui), '-p1', '--batch', '--fuzz=0'],
                       input=patch, stdout=subprocess.PIPE, check=True)
        patches.append({'path': path, 'sha256': sha(patch)})
        extra['preview/' + path] = patch
    cargo_toml = src / 'Cargo.toml'
    manifest = cargo_toml.read_bytes()
    section = b'[patch.crates-io]\n'
    require(manifest.count(section) == 1, 'unexpected Cargo patch section')
    preview = b'gpui = { path = "../gpui-0.2.2" }'
    if recipe_sha == LEGACY_BUILDER_SHA:
        # Previously issued previews used an ordinary registry lock and no normal override.
        rewritten = manifest.replace(section, section + preview + b'\n')
        identity = b'name = "gpui"\nversion = "0.2.2"\n'
        pinned = (identity + b'source = "' + inv.REGISTRY.encode() + b'"\n'
                  + b'checksum = "' + CRATE_SHA.encode() + b'"\n')
        require(old_lock.count(pinned) == 1, 'locked GPUI base identity mismatch')
        effective_lock = old_lock.replace(pinned, identity)
    else:
        vendor = 'patches/gpui-0.2.2'
        normal = f'gpui = {{ path = "{vendor}" }}'.encode()
        require(manifest.count(normal) == 1 and tomllib.loads(manifest.decode())['patch']['crates-io']['gpui']
                == {'path': vendor}, 'unexpected ordinary GPUI override')
        gpui_rows = [p for p in tomllib.loads(old_lock.decode())['package'] if p['name'] == 'gpui']
        require(len(gpui_rows) == 1 and gpui_rows[0]['version'] == BASE
                and 'source' not in gpui_rows[0] and 'checksum' not in gpui_rows[0], 'locked GPUI identity mismatch')
        require(one_field(info, 'GPUI source') == PREVIEW_SOURCE, 'wrong GPUI preview source')
        rewritten = manifest.replace(normal, preview)
        effective_lock = old_lock
    cargo_toml.write_bytes(rewritten)
    require(sha(effective_lock) == one_field(info, 'Patched Cargo.lock SHA-256'), 'effective lock mismatch')
    (src / 'Cargo.lock').write_bytes(effective_lock)
    return ({'identity': ('gpui', BASE), 'root': gpui, 'base_sha256': CRATE_SHA, 'patches': patches},
            {'builder': BUILDER, 'builder_sha256': recipe_sha, 'gpui_base_crate_sha256': CRATE_SHA,
             'patches': patches, 'source_cargo_toml_sha256': sha(manifest),
             'effective_cargo_toml_sha256': sha(rewritten), 'source_cargo_lock_sha256': source_sha,
             'effective_cargo_lock_sha256': sha(effective_lock)}, extra)


def generate(package, commit, expected_sum, cache, output, list_review=False):
    require(sys.platform == 'linux', 'Linux host required')
    require(inv.HEX160.fullmatch(commit) and
            inv.readout('git', 'rev-parse', '--verify', f'{commit}^{{commit}}', cwd=inv.ROOT).strip() == commit,
            'commit not present in this checkout')
    package = package.absolute()
    output = output.absolute()
    require(not os.path.lexists(output) and all(not output.resolve().is_relative_to(p.resolve())
            for p in (package, inv.ROOT, cache)), 'use a new output outside the checkout, package and cache')
    digests, sums, raw_info, bundled = authenticate(package, commit, expected_sum)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        tmp = Path(tmp).resolve()
        src = tmp / 'project'
        src.mkdir()
        subprocess.run(['git', 'archive', '--format=tar', '-o', tmp / 'source.tar', commit],
                       cwd=inv.ROOT, check=True)
        subprocess.run(['tar', '-xf', tmp / 'source.tar', '-C', src], check=True)
        source_notices = check_notices(bundled, src)
        patched, recipe, extra = prepare(src, raw_info.decode(), cache)
        manifest, blobs = inv.collect(src, commit, TARGET, cache, patched=patched)
        require(sum(p['source'] == 'patched-crates.io' for p in manifest['packages']) == 1
                and manifest['project_notices'] == source_notices, 'incomplete preview inventory')
        require(manifest['source_cargo_lock_sha256'] == recipe['effective_cargo_lock_sha256'],
                'effective lock changed during inventory')
        # collect() reads the effective lockfile; distinguish it from the tracked source lock.
        manifest.update(format=2, variant='linux-x11-focus-preview', **recipe,
                        preview_package={'sha256sums_sha256': expected_sum, 'members': digests})
        extra['preview/SHA256SUMS'] = sums
        extra['preview/build-info.txt'] = raw_info
        out = tmp / 'companion.zip'
        inv.write_zip(out, manifest, blobs, evidence=extra)
        with out.open('rb') as f:
            digest = hashlib.file_digest(f, 'sha256').hexdigest()
        os.link(out, output)
    pending = sum(bool(p['review']) for p in manifest['packages'])
    print(f"{TARGET} patched preview: {len(manifest['packages'])} packages, {len(blobs)} distinct texts, "
          f"{pending} packages requiring review; not legal or release clearance.\n{digest}  {output}")
    if list_review:
        for line in inv.review_rows(manifest):
            print(line)
    return pending


def verify(package, commit, expected_sum, companion, expected_zip, list_review=False):
    """Read-only recipient check: no Git, Cargo, compiler, downloads or executable launch."""
    require(inv.HEX256.fullmatch(expected_zip), 'supply an independently trusted companion SHA-256')
    digests, sums, info, tar = authenticate(package, commit, expected_sum)
    with prefix.regular(companion) as f:
        require(os.fstat(f.fileno()).st_size <= 128 * 1024 * 1024 and
                hashlib.file_digest(f, 'sha256').hexdigest() == expected_zip, 'incorrect companion digest or size')
        f.seek(0)
        with zipfile.ZipFile(f) as z:
            members = z.infolist()
            names = {i.filename for i in members}
            require(len(members) == len(names) and 0 < len(names) <= 8192
                    and all(i.compress_type == zipfile.ZIP_STORED and i.file_size <= inv.LIMIT for i in members),
                    'unexpected companion member type, count or size')
            require(z.read('preview/build-info.txt') == info and z.read('preview/SHA256SUMS') == sums,
                    'companion receipts do not match this package')
            m = json.loads(z.read('inventory.json'))
            expected_patches = [{'path': p, 'sha256': h} for p, h in PATCHES]
            require(m['format'] == 2 and m['variant'] == 'linux-x11-focus-preview' and m['commit'] == commit
                    and m['target'] == TARGET and m['root_package'] == 'purrminal'
                    and m['features'] == 'default' and m['edges'] == ['normal', 'build']
                    and m['preview_package'] == {'sha256sums_sha256': expected_sum, 'members': digests}
                    and m['source_cargo_lock_sha256'] == one_field(info.decode(), 'Source Cargo.lock SHA-256')
                    and m['effective_cargo_lock_sha256'] == one_field(info.decode(), 'Patched Cargo.lock SHA-256')
                    and m['builder'] == BUILDER and m['builder_sha256'] in (BUILDER_SHA, LEGACY_BUILDER_SHA)
                    and ((m['builder_sha256'] == LEGACY_BUILDER_SHA and 'GPUI source:' not in info.decode())
                         or (m['builder_sha256'] == BUILDER_SHA and one_field(info.decode(), 'GPUI source') == PREVIEW_SOURCE
                             and m['source_cargo_lock_sha256'] == m['effective_cargo_lock_sha256']))
                    and m['gpui_base_crate_sha256'] == one_field(info.decode(), 'GPUI crate SHA-256') == CRATE_SHA
                    and m['patches'] == expected_patches and m['project_notices'] == notice_hashes(tar),
                    'companion does not describe this preview recipe and package')
            gpui = [row for row in m['packages'] if row['source'] == 'patched-crates.io']
            require(len(gpui) == 1 and (gpui[0]['name'], gpui[0]['version']) == ('gpui', BASE)
                    and gpui[0]['base_crate_sha256'] == CRATE_SHA and gpui[0]['patches'] == expected_patches,
                    'missing patched GPUI source record')
            hashes = set(m['project_notices'].values())
            for pkg in m['packages']:
                hashes.update(pkg['files'].values())
                if 'archive_headers' in pkg:
                    require(pkg['source'] == inv.REGISTRY, 'archive header requires a registry source')
                    hashes.update(inv.archive_headers(pkg).values())
                if 'supplement' in pkg:
                    require(pkg['source'] == inv.REGISTRY and
                            pkg['review'] == inv.supplement_review(pkg, pkg['name']),
                            'inconsistent supplement review')
                    hashes.update(row['sha256'] for row in pkg['supplement']['files'].values())
                else:
                    require('archive_review' not in pkg and 'upstream-full-texts-incomplete' not in pkg['review'],
                            'missing supplement for review')
            expected = {'inventory.json', 'preview/SHA256SUMS', 'preview/build-info.txt'}
            for key in hashes:
                require(isinstance(key, str) and inv.HEX256.fullmatch(key), 'invalid text digest')
                name = f'texts/{key}.txt'
                require(sha(z.read(name)) == key, 'incorrect original text digest')
                expected.add(name)
            for path, key in PATCHES:
                name = 'preview/' + path
                require(sha(z.read(name)) == key, 'incorrect patch evidence')
                expected.add(name)
            require(names == expected, 'unexpected companion contents')
    print(f"Verified this preview and {len(m['packages'])} package records / {len(hashes)} distinct texts. "
          f"{len(list(inv.review_rows(m)))} packages still require review. Not legal or release clearance.")
    if list_review:
        for line in inv.review_rows(m):
            print(line)
    return sum(bool(p['review']) for p in m['packages'])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--package', type=Path, required=True)
    p.add_argument('--commit', required=True)
    p.add_argument('--manifest-sha256', required=True, help="trusted SHA-256 of the preview's SHA256SUMS")
    p.add_argument('--crate-cache', type=Path, help='directory containing the locked .crate archives (generation)')
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--output', type=Path, help='generate a new companion outside the four-file package')
    mode.add_argument('--verify', type=Path, help='verify an existing companion with no Rust or Git invocation')
    p.add_argument('--companion-sha256', help='independently trusted companion digest (verification)')
    p.add_argument('--list-review', action='store_true')
    p.add_argument('--fail-on-review', action='store_true')
    a = p.parse_args()
    try:
        if a.verify:
            require(a.companion_sha256 and not a.crate_cache, 'verification requires only --companion-sha256')
            pending = verify(a.package, a.commit, a.manifest_sha256, a.verify, a.companion_sha256, a.list_review)
        else:
            require(a.crate_cache and not a.companion_sha256, 'generation requires --crate-cache')
            pending = generate(a.package, a.commit, a.manifest_sha256, a.crate_cache, a.output, a.list_review)
        return 2 if pending and a.fail_on_review else 0
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError, tarfile.TarError, zipfile.BadZipFile) as e:
        p.exit(1, f'Linux preview notice companion failed: {e}\n')


if __name__ == '__main__':
    sys.exit(main())
