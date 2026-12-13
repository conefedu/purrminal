#!/usr/bin/env python3
"""Check pilot routes or saved run metadata offline; never starts a workflow."""
import argparse
import json
from pathlib import Path
import re
import subprocess

import yaml

ROOT = Path(__file__).resolve().parents[1]
REPO = "conefedu/purrminal"
REPO_ID = 1485449005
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


def git(root, *args):
    return subprocess.check_output(["git", "--no-lazy-fetch", "--no-replace-objects", "-C", root, *args])


def check(before=None, root=ROOT, commit=None):
    if commit is not None:
        require(re.fullmatch("[0-9a-f]{40}", commit)
                and git(root, "rev-parse", "--verify", f"{commit}^{{commit}}").decode().strip() == commit,
                "provide a reviewed full commit present in this checkout")
        git(root, "cat-file", "blob", f"{commit}:{MARKER}")
    else:
        require((root / MARKER).is_file(), f"missing {MARKER}")
    workflows = {}
    for stem, (runner, limit, guard) in PILOTS.items():
        path = f".github/workflows/{stem}.yml"
        raw = git(root, "cat-file", "blob", f"{commit}:{path}") if commit else (root / path).read_bytes()
        doc = yaml.load(raw, Loader=UniqueKeys)
        trigger = {"push": {"branches": [BRANCH], "paths": [path, MARKER]}}
        require(set(doc) == {"name", "on", "permissions", "jobs"}
                and doc["on"] == trigger and doc["permissions"] == {}, f"{stem}: trigger/permissions")
        require(set(doc["jobs"]) == {"native"}, f"{stem}: job count")
        job = doc["jobs"]["native"]
        require(set(job) == {"if", "runs-on", "timeout-minutes", "defaults", "env", "steps"}
                and (job["runs-on"], job["timeout-minutes"], job["if"]) == (runner, limit, guard),
                f"{stem}: native job scope")
        workflows[stem] = doc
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
    return workflows


def distinct(pairs):
    record = dict(pairs)
    require(len(record) == len(pairs), "duplicate receipt field")
    return record


def check_steps(stem, recipe, steps):
    diagnostics = {
        "Check child-observed geometry independently if packaging stopped early": "preview",
        "Report safe prior-build failure locations (no upload)": "baseline_zip",
        "Report safe failure locations and native app, config and refusal results (no upload)": "preview",
    }
    expected = [("Set up job", "success")]
    for step in recipe:
        name = step["name"]
        require("continue-on-error" not in step, f"{stem}: unsupported optional step")
        if name in diagnostics:
            condition = "${{ !cancelled() && steps." + diagnostics[name] + ".outcome == 'failure' }}"
            require(step.get("if") == condition, f"{stem}: unexpected diagnostic condition")
            expected.append((name, "skipped"))
        else:
            expected.append((name, "success"))
    expected.append(("Complete job", "success"))
    require(isinstance(steps, list) and len(steps) == len(expected), f"{stem}: incomplete step list")
    for number, (step, (name, conclusion)) in enumerate(zip(steps, expected), start=1):
        require(type(step["number"]) is int and step["number"] == number and step["name"] == name
                and step["status"] == "completed" and step["conclusion"] == conclusion,
                f"{stem}: expected step {number} ({name}) to be {conclusion}")


def receipts(directory, commit, workflows, root=ROOT):
    def record(stem, suffix):
        return json.loads((directory / f"{stem}.{suffix}.json").read_bytes(), object_pairs_hook=distinct)

    def positive(value):
        return type(value) is int and value > 0

    tree = git(root, "rev-parse", "--verify", f"{commit}^{{tree}}").decode().strip()
    seen = set()
    summaries = []
    for stem, doc in workflows.items():
        run, page = record(stem, "run"), record(stem, "jobs")
        require(type(page["total_count"]) is int and page["total_count"] == 1
                and isinstance(page["jobs"], list) and len(page["jobs"]) == 1, f"{stem}: expected one job")
        job = page["jobs"][0]
        for key, value in (("workflow", run["workflow_id"]), ("run", run["id"]), ("job", job["id"])):
            require(positive(value) and (key, value) not in seen, f"{stem}: invalid or repeated {key} ID")
            seen.add((key, value))
        api = f"https://api.github.com/repos/{REPO}/actions"
        url = f"{api}/runs/{run['id']}"
        link = f"https://github.com/{REPO}/actions/runs/{run['id']}"
        require(all(r["full_name"] == REPO and r["private"] is False
                    and positive(r["id"]) and r["id"] == REPO_ID
                    for r in (run["repository"], run["head_repository"]))
                and run["event"] == "push" and run["head_commit"]["id"] == commit
                and run["head_commit"]["tree_id"] == tree
                and run["path"] == f".github/workflows/{stem}.yml"
                and run["name"] == doc["name"] == job["workflow_name"]
                and run["url"] == url == job["run_url"] and run["html_url"] == link
                and run["workflow_url"] == f"{api}/workflows/{run['workflow_id']}"
                and run["jobs_url"] == f"{url}/jobs"
                and job["url"] == f"{api}/jobs/{job['id']}" and job["html_url"] == f"{link}/job/{job['id']}"
                and positive(job["run_id"]) and job["run_id"] == run["id"]
                and job["name"] == "native" and job["labels"] == [PILOTS[stem][0]],
                f"{stem}: unexpected workflow or mismatched run/job")
        require(positive(run["run_attempt"]) and positive(job["run_attempt"])
                and run["run_attempt"] == job["run_attempt"]
                and all(r["head_sha"] == commit and r["head_branch"] == BRANCH
                        and r["status"] == "completed" and r["conclusion"] == "success"
                        for r in (run, job)), f"{stem}: commit, branch, attempt or result mismatch")
        check_steps(stem, doc["jobs"]["native"]["steps"], job["steps"])
        summaries.append(f"{stem}: {link} attempt={run['run_attempt']} job={job['id']}")
    return summaries


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, help="clean source tree before marker adoption")
    parser.add_argument("--commit", help="full reviewed Git commit for the saved receipts")
    parser.add_argument("--receipts", type=Path, help="directory of <pilot>.run.json and <pilot>.jobs.json")
    args = parser.parse_args()
    if (args.receipts is None) != (args.commit is None) or (args.before and args.receipts):
        parser.error("use --commit and --receipts together, without --before")
    try:
        workflows = check(args.before, commit=args.commit)
        if args.receipts:
            print(*receipts(args.receipts, args.commit, workflows), sep="\n")
            print(f"Consistent saved run metadata for {args.commit}; not proof of execution or release.")
        else:
            print("OK: three native pilot routes" + ("; original jobs byte-identical" if args.before else ""))
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError, yaml.YAMLError) as exc:
        parser.exit(1, f"qualification contract failed: {exc}\n")
