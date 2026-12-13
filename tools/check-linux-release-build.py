#!/usr/bin/env python3
"""Read a trusted producer's Cargo install evidence. Never build or execute the ELF."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
from urllib.parse import unquote_to_bytes

TRIPLE = 'x86_64-unknown-linux-gnu'
GPUI = '0.2.2'
PROFILE = {'opt_level': '3', 'debuginfo': 0, 'debug_assertions': False,
           'overflow_checks': False, 'test': False}


def need(ok, reason):
    if not ok:
        raise ValueError(reason)


def evidence_json(raw):
    def unique_members(pairs):
        obj = dict(pairs)
        need(len(obj) == len(pairs), 'duplicate JSON member in Cargo evidence')
        return obj
    return json.loads(raw, object_pairs_hook=unique_members)


def digest(p):
    with p.open('rb') as f:
        h = hashlib.sha256()
        for block in iter(lambda: f.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def regular(p, limit):
    st = p.lstat()
    need(p == p.resolve(strict=True) and stat.S_ISREG(st.st_mode)
         and 0 < st.st_size <= limit, 'expected bounded regular file')
    return p


def source(root, revision):
    need(re.fullmatch('[0-9a-f]{40}', revision), 'expected full trusted source commit')
    def git(*args):
        return subprocess.check_output(
            ['/usr/bin/git', '--no-optional-locks', '--no-replace-objects',
             '-c', 'core.fsmonitor=false', '-c', 'core.untrackedCache=false',
             '-C', root, *args],
            env={'PATH': '/usr/bin:/bin', 'LC_ALL': 'C',
                 'GIT_CONFIG_GLOBAL': '/dev/null', 'GIT_CONFIG_NOSYSTEM': '1'})
    need(Path(os.fsdecode(git('rev-parse', '--show-toplevel').rstrip(b'\n'))) == root
         and git('rev-parse', 'HEAD').decode().strip() == revision, 'source HEAD differs')
    need(not git('diff', '--cached', '--name-only', '--no-ext-diff', '-z', revision, '--'),
         'staged source changes')
    # Without --exclude-standard, ignored/untracked build inputs are included.
    need(not git('ls-files', '--others', '-z'), 'source has untracked inputs')
    entries = git('ls-tree', '-rz', revision).split(b'\0')[:-1]
    need(entries, 'empty source tree')
    for record in entries:
        entry, name = record.split(b'\t', 1)
        mode, kind, expected = entry.split()
        p = root / os.fsdecode(name)
        st = p.lstat()
        need(kind == b'blob' and mode in (b'100644', b'100755') and
             stat.S_ISREG(st.st_mode) and p == p.resolve(strict=True) and
             bool(st.st_mode & 0o111) == (mode == b'100755'), 'source file mode differs')
        h = hashlib.sha1(b'blob ' + str(st.st_size).encode() + b'\0')
        with p.open('rb') as f:
            for block in iter(lambda: f.read(1024 * 1024), b''):
                h.update(block)
        need(h.hexdigest().encode() == expected, 'source file bytes differ')
    return git('rev-parse', revision + '^{tree}').decode().strip()


def graph(root, meta):
    need(meta['version'] == 1 and Path(meta['workspace_root']) == root, 'wrong workspace')

    def graph_id(value):
        need(isinstance(value, str) and value, 'invalid Cargo graph ID')
        return value

    def index(rows):
        by_id = {}
        for row in rows:
            by_id.setdefault(graph_id(row['id']), []).append(row)
        return by_id

    packages = index(meta['packages'])
    nodes = index(meta['resolve']['nodes'])

    def selected(package_id):
        key = graph_id(package_id)
        need(len(packages.get(key, ())) == len(nodes.get(key, ())) == 1,
             'missing or duplicate selected Cargo graph record')
        return packages[key][0], nodes[key][0]

    def normal_unconditional(record):
        return (isinstance(record, dict)
                and 'kind' in record and record['kind'] is None
                and 'target' in record and record['target'] is None)

    app, node = selected(meta['resolve']['root'])
    need(app['name'] == 'purrminal' and app['source'] is None and
         Path(app['manifest_path']) == root / 'Cargo.toml', 'wrong application source')
    features = sorted({'default', *app['features']['default']})
    need(features == ['default', 'settings-ui'] and sorted(node['features']) == features,
         'unexpected application features')
    edges = [e for e in node['deps'] if e['name'] == 'gpui']
    need(len(edges) == 1, 'expected one GPUI dependency')
    edge = edges[0]
    gpui_id = edge['pkg']
    gpui, _ = selected(gpui_id)
    need(isinstance(node.get('dependencies'), list) and gpui_id in node['dependencies']
         and isinstance(edge.get('dep_kinds'), list)
         and any(normal_unconditional(k) for k in edge['dep_kinds']),
         'missing unconditional normal GPUI dependency')
    need(gpui['name'] == 'gpui' and gpui['version'] == GPUI and gpui['source'] is None
         and Path(gpui['manifest_path']) == root / 'patches' / ('gpui-' + GPUI) / 'Cargo.toml'
         and [p['id'] for p in meta['packages'] if p['name'] == 'gpui'] == [gpui_id],
         'not the ordinary vendored GPUI graph')
    return app, gpui, features


def toolchain_reports(bundle, tracked_rustc):
    """Summarize bounded, producer-reported banners; do not emit raw machine details."""
    reports = {}
    for name in ('cargo', 'rustc'):
        try:
            raw = regular(bundle / (name + '-version.txt'), 16 << 10).read_bytes()
            banner = raw.decode('utf-8')
        except (OSError, UnicodeError):
            raise ValueError('missing or unreadable toolchain capture') from None
        if name == 'rustc':
            need(banner == tracked_rustc, 'rustc capture differs from install tracker')
        lines = banner.splitlines()
        def field(key):
            hits = [line.removeprefix(key + ': ') for line in lines[1:] if line.startswith(key + ': ')]
            need(len(hits) == 1, 'ambiguous or missing toolchain field')
            return hits[0]
        release, commit = field('release'), field('commit-hash')
        need(re.fullmatch(r'[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}(?:-(?:beta|nightly|dev)(?:\.[0-9]{1,3})?)?', release)
             and re.fullmatch(r'[0-9a-f]{40}', commit) and field('host') == TRIPLE,
             'unexpected toolchain release, revision or host')
        # Only emit bounded, validated identifiers. Even trusted verbose reports may include OS details.
        header = re.fullmatch(re.escape(name + ' ' + release) + r' \(([0-9a-f]{7,40}) [0-9]{4}-[0-9]{2}-[0-9]{2}\)(?: .*)?',
                              lines[0])
        need(header and commit.startswith(header.group(1)), 'inconsistent toolchain banner')
        reports[name] = {'release': release, 'commit': commit, 'report_sha256': hashlib.sha256(raw).hexdigest()}
    return reports


def receipt(root, bundle, tree, revision):
    meta = evidence_json(regular(bundle / 'metadata.json', 64 << 20).read_bytes())
    app, gpui, features = graph(root, meta)
    target = bundle / 'target'
    need(Path(meta['target_directory']) == target, 'wrong Cargo target directory')
    exe = target / TRIPLE / 'release' / 'purrminal'
    installed = bundle / 'prefix' / 'bin' / 'purrminal'
    tracker = evidence_json(regular(bundle / 'prefix' / '.crates2.json', 1 << 20).read_bytes())['installs']
    # Cargo's source URL leaves characters such as '+' and '@' literal, unlike Path.as_uri().
    source_id, separator, _ = app['id'].partition('#')
    prefix = 'path+file://'
    need(separator and source_id.startswith(prefix) and '?' not in source_id
         and unquote_to_bytes(source_id[len(prefix):]) == os.fsencode(root),
         'unexpected application source URL')
    identity = f"purrminal {app['version']} ({source_id})"
    need(set(tracker) == {identity}, 'unexpected install prefix')
    info = tracker[identity]
    need(info['profile'] == 'release' and info['target'] == TRIPLE
         and info['features'] == [] and info['bins'] == ['purrminal']
         and info['all_features'] is False and info['no_default_features'] is False
         and ('host: ' + TRIPLE) in info['rustc'].splitlines(), 'unexpected install tracker')
    reports = toolchain_reports(bundle, info['rustc'])
    count = {'app': 0, 'gpui': 0}
    finished = False
    log = regular(bundle / 'build.jsonl', 128 << 20)
    with log.open('rb') as f:
        for line in f:
            need(not finished and len(line) <= 8 << 20, 'invalid or nonterminal build log')
            msg = evidence_json(line)
            if msg['reason'] == 'build-finished':
                need(msg['success'] is True, 'Cargo reported failure')
                finished = True
            if msg['reason'] != 'compiler-artifact':
                continue
            t = msg['target']
            if msg['package_id'] == app['id'] and t['kind'] == ['bin'] and t['name'] == 'purrminal':
                need(t['crate_types'] == ['bin'] and Path(t['src_path']) == root / 'src/main.rs'
                     and sorted(msg['features']) == features and msg['executable'] == str(exe)
                     and msg['filenames'] == [str(exe)], 'wrong application artifact')
                key, pkg = 'app', app
            elif msg['package_id'] == gpui['id'] and t['name'] == 'gpui' and t['kind'] in (['lib'], ['rlib']):
                need(Path(t['src_path']) == Path(gpui['manifest_path']).parent / 'src/gpui.rs'
                     and msg['executable'] is None, 'wrong GPUI library artifact')
                key, pkg = 'gpui', gpui
            else:
                continue
            need(msg['manifest_path'] == pkg['manifest_path'] and msg['fresh'] is False,
                 'unmatched or cached build event')
            need(all(type(msg['profile'].get(k)) is type(v) and msg['profile'][k] == v
                     for k, v in PROFILE.items()), 'unexpected Cargo artifact profile')
            count[key] += 1
    need(finished and count == {'app': 1, 'gpui': 1}, 'missing or duplicate fresh build evidence')
    for p in (exe, installed):
        regular(p, 1 << 30)
        need(p.stat().st_mode & 0o111, 'not executable')
        with p.open('rb') as f:
            hdr = f.read(20)
        need(len(hdr) == 20 and hdr[:7] == b'\x7fELF\x02\x01\x01'
             and hdr[16:18] in (b'\x02\0', b'\x03\0') and hdr[18:20] == b'\x3e\0',
             'not an x86-64 Linux ELF executable')
    expected = digest(exe)
    need(expected == digest(installed), 'installed bytes differ from the build output')
    return {'result': 'producer-cargo-evidence-only', 'commit': revision, 'tree': tree,
            'target': TRIPLE, 'profile': 'normal-release', 'app_features': features,
            'app_and_gpui_cargo_profile': PROFILE, 'gpui_source': 'vendored-' + GPUI,
            'rustc': 'rustc ' + reports['rustc']['release'], 'toolchain_reports': reports,
            'lock_sha256': digest(root / 'Cargo.lock'), 'install_sha256': expected,
            'build_log_sha256': digest(log)}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--source', required=True, type=Path)
    ap.add_argument('--commit', required=True)
    mode = ap.add_mutually_exclusive_group(required=True)
    mode.add_argument('--evidence', type=Path)
    mode.add_argument('--source-only', action='store_true', help='check clean pinned source before compiling')
    args = ap.parse_args()
    root = args.source.resolve(strict=True)
    tree = source(root, args.commit)
    if args.source_only:
        print(json.dumps({'result': 'source-only', 'commit': args.commit, 'tree': tree}, sort_keys=True))
        return
    bundle = args.evidence.resolve(strict=True)
    need(root != bundle and root not in bundle.parents and bundle not in root.parents,
         'keep source and build evidence in separate directories')
    print(json.dumps(receipt(root, bundle, tree, args.commit), sort_keys=True))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, KeyError, IndexError, TypeError, subprocess.CalledProcessError) as err:
        raise SystemExit(f'Linux producer check failed: {err}')
