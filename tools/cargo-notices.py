#!/usr/bin/env python3
"""Inventory the locked Cargo inputs of the stock native purrminal binary, offline."""
import argparse
import hashlib
from itertools import takewhile
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index'
LIMIT = 4 * 1024 * 1024  # Per notice; never silently truncate or drop large files.
TITLE = re.compile(r'(?:licen[cs]es?|copying|copyright|notices?)(?:[. _-].*)?', re.I)
DIRS = {'licenses', 'licences', 'license', 'licence', 'notices'}
DATA_DIR = Path('tools/cargo-notice-data')
HEX256 = re.compile(r'[a-f0-9]{64}')
HEX160 = re.compile(r'[a-f0-9]{40}')
PROJECT_NOTICES = ('LICENSE-APACHE', 'LICENSE-MIT', 'THIRD_PARTY_LICENSES', 'THIRD_PARTY_NOTICES.md',
                   'crates/purrminal-themes/README.md', 'patches/LICENSE-GPUI-APACHE-2.0.txt',
                   'patches/xattr-0.2.3/LICENSE-APACHE', 'patches/xattr-0.2.3/LICENSE-MIT')


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def readout(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd).decode('utf-8')


def selected(src, target):
    # Cargo's per-root tree, not every package in Cargo.lock or a whole-workspace
    # feature union. Build dependencies and proc macros count; dev-only edges do not.
    tree = readout('cargo', 'tree', '--locked', '--offline', '--charset', 'ascii', '--color', 'never',
                   '--target', target, '-p', 'purrminal', '--edges', 'normal,build', '--prefix', 'none',
                   '--format', '{p}', cwd=src)
    keys = set()
    for line in tree.splitlines():
        m = re.fullmatch(r'([A-Za-z0-9_-]+) v([0-9][0-9A-Za-z.+-]*)(?: \(.*\))*', line)
        require(m, f'unrecognized cargo tree output: {line}')
        keys.add(m.groups())
    require(any(name == 'purrminal' for name, _ in keys), 'app root absent from cargo tree')
    return sorted(keys)


def wanted(name):
    path = PurePosixPath(name)
    return TITLE.fullmatch(path.name) or any(part.lower() in DIRS for part in path.parts[:-1])


def package_info(pkg, paths, get, blobs):
    # Caller supplies ONLY regular files from the verified package. Do not explore
    # the host filesystem to resolve license-file or follow archive links.
    raw = pkg.get('license-file')
    declared = str(PurePosixPath(raw)) if raw else None
    files = {}
    for p in sorted(paths):
        if wanted(p) or p == declared:
            data = get(p)
            if not data.strip():
                continue
            key = sha(data)
            blobs[key] = data
            files[p] = key
    issues = []
    if not pkg.get('license') and not declared:
        issues.append('no-license-declaration')
    if declared and declared not in files:
        issues.append('declared-file-unavailable')
    if not (declared and declared in files) and not any(
        (len(PurePosixPath(p).parts) == 1 and re.match(r'(?:licen[cs]e|copying)', p, re.I))
        or PurePosixPath(p).parts[0].lower() in DIRS for p in files
    ):
        issues.append('no-package-license-text-detected')
    return {'license': pkg.get('license'), 'license_file': raw, 'files': files, 'review': issues}


def upstream_repository(raw):
    m = re.fullmatch(r'https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?', raw or '')
    return '/'.join(m.groups()) if m and all(p not in ('.', '..') for p in m.groups()) else None


def safe_git_path(name):
    return (isinstance(name, str) and re.fullmatch(r'[A-Za-z0-9_.+ /-]+', name)
            and all(p not in ('', '.', '..') for p in name.split('/')))


def supplement_upstream(pkg, vcs, field):
    """A branch in a declared URL is a locator only, never a source revision."""
    require(field in ('repository', 'homepage') and (field != 'homepage' or not pkg.get('repository')),
            'ambiguous supplement repository field')
    raw = pkg.get(field) or ''
    if field == 'repository' and upstream_repository(raw):
        return upstream_repository(raw)
    root, _, tail = raw.partition('/tree/')
    ref, _, subpath = tail.partition('/')
    if (ref not in ('.', '..') and re.fullmatch(r'[A-Za-z0-9_.-]+', ref)
            and safe_git_path(subpath) and subpath == vcs.get('path_in_vcs')):
        return upstream_repository(root)
    return None


def git_blob(data):
    return hashlib.sha1(b'blob ' + str(len(data)).encode('ascii') + b'\0' + data, usedforsecurity=False).hexdigest()


def upstream_manifest(record, original):
    # Optional, reversible, byte-for-byte Windows checkout conversion ONLY.
    # Never canonicalize TOML, strip whitespace/BOM, or normalize notice bodies.
    if 'manifest_checkout' not in record:
        return original
    require(record['manifest_checkout'] == 'git-lf-crate-crlf', 'unknown manifest checkout conversion')
    git = original.replace(b'\r\n', b'\n')
    require(b'\r\n' in original and b'\r' not in git and git.replace(b'\n', b'\r\n') == original
            and record['archive_manifest_sha256'] == sha(original)
            and record['manifest_git_blob'] == git_blob(git), 'different or mixed-line-ending upstream manifest')
    return git


def notice_reference(path, manifest):
    if not safe_git_path(path):
        return False
    file, ancestors = PurePosixPath(path), PurePosixPath(manifest).parents
    return ((TITLE.fullmatch(file.name) and file.parent in ancestors)
            or (file.parent.name.lower() in DIRS and file.parent.parent in ancestors
                and file.name in {'APACHE', 'MIT'}))


def load_supplement(src):
    # Read exclusively from the pinned git archive, never the generator's checkout.
    root = src / DATA_DIR
    if not os.path.lexists(root):
        return {}, None  # Earlier project commits have no supplemental evidence.
    require(root.resolve(strict=True) == root and root.is_dir(), 'invalid supplement directory')
    catalog = root / 'sources.json'
    require(catalog.is_file() and not catalog.is_symlink() and catalog.stat().st_size <= LIMIT,
            'supplement catalog unavailable')
    raw = catalog.read_bytes()
    doc = json.loads(raw)
    require(doc['format'] == 1 and isinstance(doc['packages'], list), 'unsupported supplement catalog')
    rows = {}
    for row in doc['packages']:
        key = (row['name'], row['version'])
        require(key not in rows, f'duplicate supplement for {key}')
        rows[key] = row
    return rows, sha(raw)


def add_supplement(record, info, archive, upstream, vcs, manifest_orig, root, blobs):
    """Bind a curated copy to this exact crate, not to a similarly named project."""
    ident = f"{record['name']}-{record['version']}"
    rev, manifest = record['revision'], record['manifest']
    require(record['crate_sha256'] == archive and upstream and record['repository'] == upstream
            and record['declaration'] == info['license'], f'supplement package mismatch: {ident}')
    require(HEX160.fullmatch(rev) and vcs.get('git', {}).get('sha1') == rev
            and vcs['git'].get('dirty', False) is False, f'unclean or different upstream revision: {ident}')
    git_manifest = upstream_manifest(record, manifest_orig)
    require(safe_git_path(manifest) and PurePosixPath(manifest).name == 'Cargo.toml'
            and record['manifest_sha256'] == sha(git_manifest), f'upstream manifest mismatch: {ident}')
    # Old .cargo_vcs_info files omit the path. In that case the original manifest
    # was matched by exact Git blob to a unique Cargo.toml in the recorded tree.
    if 'path_in_vcs' in vcs:
        prefix = vcs['path_in_vcs']
        require(manifest == (f'{prefix}/Cargo.toml' if prefix else 'Cargo.toml'),
                f'upstream package path mismatch: {ident}')
    docs = {}
    for row in record['notices']:
        path, key = row['path'], row['sha256']
        require(notice_reference(path, manifest) and path not in docs and HEX256.fullmatch(key),
                f'invalid upstream notice reference: {ident}')
        local = root / (key + '.txt')
        require(local.is_file() and not local.is_symlink() and local.stat().st_size <= LIMIT,
                f'supplement text unavailable: {ident}/{path}')
        data = local.read_bytes()
        blob = git_blob(data)
        require(data.strip() and sha(data) == key and blob == row['git_blob'],
                f'supplement text digest mismatch: {ident}/{path}')
        blobs[key] = data
        docs[path] = {'sha256': key, 'git_blob': blob}
    require(any(re.match(r'(?:licen[cs]e|copying)', PurePosixPath(p).name, re.I) for p in docs),
            f'supplement has no license text: {ident}')
    info['archive_review'] = list(info['review'])
    info['supplement'] = {'upstream': f'https://github.com/{upstream}/tree/{rev}',
                          'package_manifest': manifest, 'manifest_sha256': sha(git_manifest),
                          'files': docs}
    if 'manifest_checkout' in record:
        for k in ('manifest_checkout', 'manifest_git_blob', 'archive_manifest_sha256'):
            info['supplement'][k] = record[k]
    if 'repository_field' in record:
        info['supplement']['repository_field'] = record['repository_field']
    if 'unverified_full_texts' in record:
        info['supplement']['unverified_full_texts'] = record['unverified_full_texts']
    info['review'] = supplement_review(info, ident)


def supplement_review(info, ident):
    original = info.get('archive_review')
    evidence = info['supplement']
    missing_text = 'no-package-license-text-detected'
    require(isinstance(original, list) and missing_text in original
            and all(isinstance(reason, str) and reason for reason in original)
            and len(set(original)) == len(original) and 'upstream-full-texts-incomplete' not in original
            and isinstance(evidence, dict) and isinstance(evidence.get('files'), dict) and evidence['files'],
            f'invalid supplement review: {ident}')
    reasons = [r for r in original if r != missing_text]
    if 'unverified_full_texts' in evidence:
        missing = evidence['unverified_full_texts']
        ids = set(re.findall(r'[A-Za-z0-9.+-]+', info['license'] or '')) - {'OR', 'WITH', 'AND'}
        require(isinstance(missing, list) and missing and len(set(missing)) == len(missing)
                and all(x in ids for x in missing), f'invalid partial-text review: {ident}')
        reasons.append('upstream-full-texts-incomplete')
    return reasons


# Only the reviewed zune-inflate 0.2.54 row may combine these two evidence types.
ZUNE_COMBINED_ROW = 'd6f74e8c194a696f402b472ab409b0e68cab501007756f0ecdb0adc220c4b9b9'


def archive_headers(info):
    if 'archive_headers' not in info:
        return {}
    rows = info['archive_headers']
    if 'supplement' in info:
        raw = json.dumps(info, sort_keys=True, separators=(',', ':')).encode()
        require(sha(raw) == ZUNE_COMBINED_ROW, 'unreviewed combined archive header evidence')
    else:
        require(isinstance(info['review'], list) and 'no-package-license-text-detected' in info['review'],
                'archive header must retain review')
    require(isinstance(rows, dict) and rows
            and all(safe_git_path(p) and p.startswith('src/') and p.endswith('.rs')
                    and isinstance(k, str) and HEX256.fullmatch(k) for p, k in rows.items()),
            'invalid archive header evidence')
    return rows


def block_header(data):
    body, end, rest = data.partition(b'*/')
    require(body.startswith((b'/*\n', b'/*\r\n')) and b'/*' not in body[2:] and end
            and (not rest or rest.startswith((b'\n', b'\r\n'))), 'invalid archive block header')
    return body + end + rest[:2 if rest.startswith(b'\r\n') else 1]


def add_archive_headers(record, info, files, get, blobs):
    combined = 'supplement' in info
    require((combined or set(record) == {'name', 'version', 'crate_sha256', 'declaration', 'archive_headers'})
            and record['crate_sha256'] == info['crate_sha256'] and record['declaration'] == info['license'],
            'archive header package mismatch')
    info['archive_headers'] = record['archive_headers']
    for path, key in archive_headers(dict(info, name=record['name'], version=record['version'])).items():
        require(path in files, f'archive header source unavailable: {path}')
        data = get(path)
        if combined:
            header = block_header(data)
        else:
            header = b''.join(takewhile(lambda line: line.startswith(b'//'), data.splitlines(keepends=True)))
        require(header and sha(header) == key, f'archive header digest mismatch: {path}')
        blobs[key] = header


def crate_info(path, name, version, expected, blobs, supplement=None, supplement_root=None):
    ident = f'{name}-{version}'
    with path.open('rb') as stream:
        require(hashlib.file_digest(stream, 'sha256').hexdigest() == expected, f'locked crate digest mismatch: {ident}')
        stream.seek(0)
        with tarfile.open(fileobj=stream, mode='r:gz') as tar:
            files = {}
            for member in tar:
                parts = PurePosixPath(member.name).parts
                require(parts and parts[0] == ident and '..' not in parts and '\\' not in member.name,
                        f'unexpected crate member path: {ident}')
                if member.isfile():
                    rel = '/'.join(parts[1:])
                    require(rel and rel not in files, f'duplicate crate member: {ident}/{rel}')
                    files[rel] = member

            def get(rel):
                m = files[rel]
                require(m.size <= LIMIT, f'oversize notice or manifest: {ident}/{rel}')
                return tar.extractfile(m).read()

            pkg = tomllib.loads(get('Cargo.toml').decode())['package']
            require((pkg['name'], pkg['version']) == (name, version), f'crate identity mismatch: {ident}')
            info = dict(source=REGISTRY, crate_sha256=expected, **package_info(pkg, files, get, blobs))
            # Save reviewers a lookup, but never fetch a URL or follow instructions
            # in the package. Only plain public GitHub coordinates may enter the ZIP.
            if info['review'] and '.cargo_vcs_info.json' in files:
                repo = upstream_repository(pkg.get('repository'))
                git = json.loads(get('.cargo_vcs_info.json')).get('git', {})
                rev, dirty = git.get('sha1'), git.get('dirty', False)
                if repo and isinstance(rev, str) and HEX160.fullmatch(rev) and isinstance(dirty, bool):
                    field = 'upstream_review_dirty_base' if dirty else 'upstream_review_hint'
                    info[field] = f'https://github.com/{repo}/tree/{rev}'
            if supplement is not None:
                require((supplement['name'], supplement['version']) == (name, version),
                        f'different supplemental package identity: {ident}')
                if 'archive_headers' not in supplement or 'notices' in supplement:
                    require('.cargo_vcs_info.json' in files and 'Cargo.toml.orig' in files,
                            f'missing supplemental package identity: {ident}')
                    vcs = json.loads(get('.cargo_vcs_info.json'))
                    repo = supplement_upstream(pkg, vcs, supplement.get('repository_field', 'repository'))
                    add_supplement(supplement, info, expected, repo, vcs, get('Cargo.toml.orig'), supplement_root, blobs)
                if 'archive_headers' in supplement:
                    add_archive_headers(supplement, info, files, get, blobs)
            return info


def local_info(src, p, members, blobs):
    manifest = Path(p['manifest_path']).resolve()
    rel = manifest.relative_to(src).as_posix()  # Reject local overrides outside the pinned tree.
    root = manifest.parent
    # Do not attribute the whole monorepo to its top-level app. Vendored path crates
    # retain their own package notices; project crates refer to the project texts.
    project = p['id'] in members
    candidates = root.iterdir() if project else root.rglob('*')
    docs = {f.relative_to(root).as_posix(): f for f in candidates if f.is_file() and not f.is_symlink()}
    raw = p.get('license_file')
    if raw:
        f = root / raw
        if not Path(raw).is_absolute() and '..' not in Path(raw).parts and f.is_file() and not f.is_symlink():
            docs[str(PurePosixPath(raw))] = f
    if project and root != src and p.get('license') == tomllib.loads((src / 'Cargo.toml').read_text())['package'].get('license'):
        for n in ('LICENSE-APACHE', 'LICENSE-MIT'):
            # Clearly distinguish workspace-wide reference texts from local package files.
            if (src / n).is_file():
                docs['workspace/' + n] = src / n

    def get(n):
        f = docs[n].resolve(strict=True)
        require(f.is_relative_to(src) and f.stat().st_size <= LIMIT, f'invalid notice in {rel}: {n}')
        return f.read_bytes()

    info = package_info({'license': p.get('license'), 'license-file': raw}, docs, get, blobs)
    if project and any(n.startswith('workspace/') for n in info['files']):
        info['review'] = [i for i in info['review'] if i != 'no-package-license-text-detected']
    return {'source': 'workspace' if project else 'vendored-path', 'manifest': rel, **info}


def collect(src, commit, target, cache, *, patched=None):
    lock = (src / 'Cargo.lock').read_bytes()
    locked = tomllib.loads(lock.decode())['package']
    keys = selected(src, target)
    metadata = json.loads(readout('cargo', 'metadata', '--locked', '--offline', '--format-version', '1',
                                 '--filter-platform', target, cwd=src))
    by_source = {(p['name'], p['version'], p['source']): p for p in metadata['packages']}
    records, blobs = [], {}
    supplements, catalog_sha = load_supplement(src)
    for name, version in keys:
        rows = [r for r in locked if (r['name'], r['version']) == (name, version)]
        require(len(rows) == 1, f'missing or ambiguous source for {name} {version}')
        row = rows[0]
        resolved = by_source[(name, version, row.get('source'))]
        if 'source' in row:
            require(row['source'] == REGISTRY and re.fullmatch('[a-f0-9]{64}', row.get('checksum', '')),
                    f'unsupported or unpinned source for {name} {version}')
            info = crate_info(cache / f'{name}-{version}.crate', name, version, row['checksum'], blobs,
                              supplements.get((name, version)), src / DATA_DIR)
        elif patched and (name, version) == patched['identity']:
            # This is the one external path materialized by the verified preview recipe.
            # Never treat any other outside path as part of the archived project.
            root = patched['root']
            require(Path(resolved['manifest_path']).resolve() == root / 'Cargo.toml'
                    and resolved['id'] not in metadata['workspace_members'], 'wrong patched dependency path')
            info = local_info(root, resolved, (), blobs)
            info.update(source='patched-crates.io', base_crate_sha256=patched['base_sha256'],
                        patches=patched['patches'])
        else:
            info = local_info(src, resolved, metadata['workspace_members'], blobs)
        records.append({'name': name, 'version': version, **info})
    project_notices = {}
    for rel in PROJECT_NOTICES:
        f = (src / rel).resolve(strict=True)
        require(f.is_relative_to(src) and f.stat().st_size <= LIMIT, f'invalid project notice: {rel}')
        data = f.read_bytes()
        key = sha(data)
        blobs[key] = data
        project_notices[rel] = key
    manifest = {'format': 1, 'commit': commit, 'source_cargo_lock_sha256': sha(lock), 'target': target,
                'variant': 'stock', 'project_notices': project_notices, 'root_package': 'purrminal', 'features': 'default', 'edges': ['normal', 'build'],
                'cargo': readout('cargo', '-V', cwd=src).strip(), 'rustc': readout('rustc', '-V', cwd=src).strip(),
                'packages': records}
    if catalog_sha:
        manifest['supplement_catalog_sha256'] = catalog_sha
    return manifest, blobs


def write_zip(path, manifest, blobs, *, evidence=None):
    with zipfile.ZipFile(path, 'x') as z:
        # Stored bytes, explicit metadata and no timestamps or build paths.
        for name, data in [('inventory.json', (json.dumps(manifest, indent=2, sort_keys=True) + '\n').encode()),
                           *((f'texts/{key}.txt', blobs[key]) for key in sorted(blobs)),
                           *sorted((evidence or {}).items())]:
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (stat.S_IFREG | 0o644) << 16
            z.writestr(entry, data)


def review_rows(manifest):
    for pkg in sorted(manifest['packages'], key=lambda p: (p['name'], p['version'])):
        if not pkg['review']:
            continue
        missing = pkg.get('supplement', {}).get('unverified_full_texts', [])
        extra = '; missing full texts: ' + ', '.join(missing) if missing else ''
        if 'upstream_review_dirty_base' in pkg:
            extra += '; dirty working tree: recorded revision for comparison only'
        yield f"{pkg['name']} {pkg['version']}: {', '.join(pkg['review'])}{extra}"


def generate(commit, cache, output, list_review=False):
    require(re.fullmatch('[a-f0-9]{40}', commit) and
            readout('git', 'rev-parse', '--verify', f'{commit}^{{commit}}', cwd=ROOT).strip() == commit,
            'supply the full reviewed commit present in this checkout')
    output = output.absolute()
    require(not output.resolve().is_relative_to(ROOT) and not os.path.lexists(output),
            'use a new output ZIP outside the checkout')
    require(cache.is_dir(), 'supply the Cargo crates.io registry cache directory containing the .crate files')
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        tmp = Path(tmp).resolve()
        src = tmp / 'source'
        src.mkdir()
        subprocess.run(['git', 'archive', '--format=tar', '-o', tmp / 'source.tar', commit], cwd=ROOT, check=True)
        # This is the reviewed project tree, not one of the downloaded crate archives.
        subprocess.run(['tar', '-xf', tmp / 'source.tar', '-C', src], check=True)
        rust = readout('rustc', '-vV', cwd=src)
        target, = re.findall(r'^host: ([\w.-]+)$', rust, re.M)
        manifest, blobs = collect(src, commit, target, cache)
        write_zip(tmp / 'inventory.zip', manifest, blobs)
        os.link(tmp / 'inventory.zip', output)  # Atomic no-overwrite, including concurrent runs.
    pending = sum(bool(p['review']) for p in manifest['packages'])
    supplied = sum('supplement' in p for p in manifest['packages'])
    print(f"{target}: {len(manifest['packages'])} packages, {len(blobs)} distinct texts, "
          f"{supplied} packages with pinned upstream texts, "
          f"{pending} packages with an automatic review flag. NOT legal or release clearance.\n{output}")
    if list_review:
        for line in review_rows(manifest):
            print(line)
    return pending


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--commit', required=True)
    ap.add_argument('--crate-cache', required=True, type=Path)
    ap.add_argument('--output', required=True, type=Path)
    ap.add_argument('--fail-on-review', action='store_true', help='write a completed inventory but exit 2 if flagged')
    ap.add_argument('--list-review', action='store_true', help='print pending packages, reasons and incomplete terms')
    args = ap.parse_args()
    try:
        pending = generate(args.commit.lower(), args.crate_cache, args.output, args.list_review)
        return 2 if pending and args.fail_on_review else 0
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError, subprocess.SubprocessError) as e:
        print('Cargo notice inventory failed:', e, file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
