#!/usr/bin/env python3
"""Offline contract checks for the pilot's strict receipt gate; never launch a display or IME."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ORACLE = ROOT / 'tools/pinyin-pane-receipt.py'
spec = importlib.util.spec_from_file_location('oracle', ORACLE)
oracle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(oracle)


def save(path, rows):
    path.write_text(''.join(json.dumps(r) + '\n' for r in rows))


def check(tmp, mode, case):
    out = tmp / (mode + '-' + case)
    out.mkdir()
    trace, log, subject = out / 'pinyin-trace.jsonl', out / 'driver.log', tmp / 'subject'
    mouse = oracle.PENDING if case in ('mouse', 'both', 'wrong-status') else b' '
    key = oracle.PENDING if case in ('key', 'both') else b' '
    rows = oracle.synthetic(mouse, key)
    save(trace, rows)
    result = subprocess.run([sys.executable, '-IB', ORACLE, 'verify', trace, mode, subject],
                            capture_output=True, text=True)
    assert result.returncode == (3 if oracle.PENDING in (mouse, key) else 0)
    lines = result.stdout.splitlines()
    sha = hashlib.sha256(subject.read_bytes()).hexdigest()
    if case == 'wrong-hash': lines[-1] = lines[-1].replace(sha, '0' * 64)
    if case == 'drop-row': lines.pop(0)
    if case == 'wrong-row': lines[0] = lines[0].replace('raw-left:', 'fake:')
    if case == 'duplicate': lines.append(lines[-1])
    if case == 'missing-trace': trace.unlink()
    if case == 'misordered': rows[0], rows[1] = rows[1], rows[0]; save(trace, rows)
    if case == 'same-pty': rows[0]['panes'][1]['tty'] = rows[0]['panes'][0]['tty']; save(trace, rows)
    if case == 'counterfeit': save(trace, oracle.synthetic(oracle.PENDING, oracle.PENDING))
    log.write_text('\n'.join(lines) + '\n')
    status = 0 if case == 'wrong-status' else result.returncode
    gate = subprocess.run(['bash', '-c', 'source tools/linux-pinyin-pilot.sh; check_receipts "$@"',
                           'fixture', out, log, mode, subject, sha, str(status)],
                          cwd=ROOT, env={**os.environ, 'GITHUB_SHA': 'a' * 40}, capture_output=True, text=True)
    assert (gate.returncode == 0) == (case == 'safe'), (mode, case, gate)
    if case in ('mouse', 'key', 'both'):
        assert 'a held Pinyin candidate committed into another PTY' in gate.stdout, (mode, case, gate)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder)
        (tmp / 'subject').write_bytes(b'fixture subject, not an executable\n')
        for mode in ('stock', 'patched'):
            for case in ('safe', 'mouse', 'key', 'both', 'wrong-status', 'wrong-hash', 'drop-row',
                         'wrong-row', 'duplicate', 'missing-trace', 'misordered', 'same-pty', 'counterfeit'):
                check(tmp, mode, case)
    print('OK: 26 strict pilot receipt cases (synthetic fixtures, not native IME)')
