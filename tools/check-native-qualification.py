#!/usr/bin/env python3
"""Check the three literal push routes offline; never starts a workflow."""
import argparse
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
BRANCH = "dot/named-split-readiness"
MARKER = ".github/native-qualification"
GUARD = "github.repository == 'conefedu/purrminal' && github.event.repository.visibility == 'public'"
PILOTS = {
    "linux-native-pilot": ("ubuntu-24.04", "100", GUARD),
    "macos-native-pilot": ("macos-15", "120", GUARD + " && !github.event.deleted"),
    "windows-preview-pilot": ("windows-2025", "120", GUARD
        + " && github.ref == 'refs/heads/dot/named-split-readiness' && !github.event.deleted"),
}


class UniqueKeys(yaml.BaseLoader):
    # Do not treat the Actions 'on' keyword as a YAML 1.1 boolean.
    def construct_mapping(self, node, deep=False):
        pairs = self.construct_pairs(node, deep=deep)
        out = dict(pairs)
        if len(out) != len(pairs):
            raise ValueError("duplicate YAML key")
        return out


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(before=None, root=ROOT):
    require((root / MARKER).is_file(), f"missing {MARKER}")
    for stem, (runner, limit, guard) in PILOTS.items():
        path = f".github/workflows/{stem}.yml"
        raw = (root / path).read_bytes()
        doc = yaml.load(raw, Loader=UniqueKeys)
        trigger = {"push": {"branches": [BRANCH], "paths": [path, MARKER]}}
        require(set(doc) == {"name", "on", "permissions", "jobs"}
                and doc["on"] == trigger and doc["permissions"] == {}, f"{stem}: trigger/permissions")
        require(set(doc["jobs"]) == {"native"}, f"{stem}: job count")
        job = doc["jobs"]["native"]
        require(set(job) == {"if", "runs-on", "timeout-minutes", "defaults", "env", "steps"}
                and (job["runs-on"], job["timeout-minutes"], job["if"]) == (runner, limit, guard),
                f"{stem}: native job scope")
        if before:
            old_raw = (before / path).read_bytes()
            old = yaml.load(old_raw, Loader=UniqueKeys)
            single = {"push": {"branches": [BRANCH], "paths": [path]}}
            require(old["on"] == single, f"{stem}: baseline is not the single-pilot trigger")
            old["on"] = trigger
            require(old == doc, f"{stem}: change outside path opt-in")
            delimiter = b"\npermissions: {}\n"
            require(old_raw.count(delimiter) == raw.count(delimiter) == 1
                    and old_raw.split(delimiter)[1] == raw.split(delimiter)[1],
                    f"{stem}: job payload differs byte-for-byte")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, help="clean source tree before marker adoption")
    args = parser.parse_args()
    try:
        check(args.before)
    except (OSError, ValueError, KeyError, TypeError, yaml.YAMLError) as exc:
        parser.exit(1, f"qualification contract failed: {exc}\n")
    print("OK: three native pilot routes" + ("; original jobs byte-identical" if args.before else ""))
