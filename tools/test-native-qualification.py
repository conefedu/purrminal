"""Offline CLI checks, using synthetic run metadata for the committed recipes."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[1]
CHECK = ROOT / "tools/check-native-qualification.py"
REPO = "conefedu/purrminal"
LINUX = "linux-native-pilot"
MAC = "macos-native-pilot"
WINDOWS = "windows-preview-pilot"


def git(*args):
    return subprocess.check_output(["git", "--no-lazy-fetch", "--no-replace-objects", "-C", ROOT, *args]).decode().strip()


def fixture(commit, stem, index):
    path = f".github/workflows/{stem}.yml"
    doc = yaml.load(git("cat-file", "blob", f"{commit}:{path}"), Loader=yaml.BaseLoader)
    native = doc["jobs"]["native"]
    run_id, job_id = 100 + index, 200 + index
    api = f"https://api.github.com/repos/{REPO}/actions"
    url = f"{api}/runs/{run_id}"
    link = f"https://github.com/{REPO}/actions/runs/{run_id}"
    repo = {"full_name": REPO, "private": False, "id": 1485449005}
    common = dict(head_sha=commit, head_branch="dot/named-split-readiness", run_attempt=1,
                  status="completed", conclusion="success")
    run = dict(common, id=run_id, name=doc["name"], event="push", path=path,
               head_commit={"id": commit, "tree_id": git("rev-parse", "--verify", f"{commit}^{{tree}}")},
               workflow_id=index, workflow_url=f"{api}/workflows/{index}", repository=repo,
               head_repository=repo.copy(), url=url, jobs_url=f"{url}/jobs", html_url=link)
    steps = [{"name": "Set up job"}, *native["steps"], {"name": "Complete job"}]
    job = dict(common, id=job_id, name="native", workflow_name=doc["name"], run_id=run_id,
               run_url=url, url=f"{api}/jobs/{job_id}", html_url=f"{link}/job/{job_id}",
               labels=[native["runs-on"]], steps=[
                   dict(name=s["name"], status="completed", number=n,
                        conclusion="skipped" if "'failure'" in s.get("if", "") else "success")
                   for n, s in enumerate(steps, start=1)])
    return run, dict(total_count=1, jobs=[job])


class Receipts(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.commit = git("rev-parse", "HEAD")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.args = ["--commit", self.commit, "--receipts", str(self.folder)]
        self.files = {}
        for i, stem in enumerate((LINUX, MAC, WINDOWS), 1):
            run, page = fixture(self.commit, stem, i)
            self.files[stem + ".run.json"] = run
            self.files[stem + ".jobs.json"] = page

    def invoke(self, *args, code=0):
        result = subprocess.run([sys.executable, "-B", CHECK, *args], cwd=self.folder,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(result.returncode, code, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        if code:
            self.assertEqual(result.stdout, "")
        return result.stdout

    def save(self):
        for name, obj in self.files.items():
            (self.folder / name).write_text(json.dumps(obj), encoding="utf-8")

    def test_exact_and_matching_attempts(self):
        self.files[MAC + ".run.json"]["run_attempt"] = 2
        self.files[MAC + ".jobs.json"]["jobs"][0]["run_attempt"] = 2
        self.save()
        summary = self.invoke(*self.args)
        self.assertIn("attempt=2 job=202", summary)
        self.assertIn("not proof of execution or release", summary)
        self.assertEqual(summary.count("https://github.com/"), 3)

    def test_routes_remain_separate(self):
        self.assertEqual(self.invoke(), "OK: three native pilot routes\n")
        for args in (self.args[:2], self.args[2:], [*self.args, "--before", "."]):
            self.invoke(*args, code=2)
        self.invoke("--commit", "HEAD", *self.args[2:], code=1)

    def test_incomplete_local_objects_do_not_start_fetch(self):
        repo = self.folder / "incomplete.git"
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_ALLOW_PROTOCOL="file")
        subprocess.run(["git", "init", "--bare", "-q", repo], env=env, check=True)
        env["GIT_DIR"] = str(repo)
        for key, value in (("remote.origin.promisor", "true"), ("remote.origin.url", repo.as_uri())):
            subprocess.run(["git", "config", key, value], env=env, check=True)
        raw = subprocess.check_output(["git", "--no-lazy-fetch", "--no-replace-objects",
                                       "-C", ROOT, "cat-file", "commit", self.commit])
        stored = subprocess.check_output(["git", "hash-object", "-t", "commit", "-w", "--stdin"],
                                         input=raw, env=env)
        self.assertEqual(stored.decode().strip(), self.commit)
        env["GIT_TRACE2_EVENT"] = "1"
        result = subprocess.run([sys.executable, "-B", CHECK, *self.args], cwd=self.folder, env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("cat-file", result.stderr)
        events = [json.loads(line)["event"] for line in result.stderr.splitlines() if line.startswith("{")]
        self.assertIn("start", events)
        self.assertNotIn("child_start", events)

    def test_duplicate_or_missing_receipt(self):
        self.save()
        path = self.folder / (MAC + ".run.json")
        path.write_bytes(b'{"event":"push",' + path.read_bytes()[1:])
        self.invoke(*self.args, code=1)
        path.unlink()
        self.invoke(*self.args, code=1)

    def test_no_substitution_or_partial_success(self):
        run = self.files[MAC + ".run.json"]
        page = self.files[MAC + ".jobs.json"]
        job = page["jobs"][0]
        for record, key, value in (
                (run, "head_sha", "0" * 40), (job, "head_sha", "0" * 40), (run, "head_branch", "main"),
                (run["head_commit"], "tree_id", "0" * 40), (run["repository"], "id", 1),
                (run["head_repository"], "id", 1485449005.0),
                (run, "event", "workflow_dispatch"), (run, "path", ".github/workflows/other.yml"),
                (run["head_repository"], "full_name", "fork/purrminal"), (run, "id", 101),
                (job, "id", 201), (job, "run_id", 101), (job, "run_attempt", 2),
                (run, "run_attempt", True), (page, "total_count", 2), (job, "labels", ["ubuntu-24.04"]),
                (job, "conclusion", "skipped"), (run, "status", "in_progress"),
                (job["steps"][-2], "conclusion", "success"), (job, "steps", job["steps"][:-1])):
            with self.subTest(key=key):
                old, record[key] = record[key], value
                self.save()
                self.invoke(*self.args, code=1)
                record[key] = old

    def test_late_or_skipped_gates(self):
        for stem, text in ((WINDOWS, "terminal geometry and clean close"),
                           (LINUX, "installed default binary"), (LINUX, "staged two-patch preview"),
                           (MAC, "replace, roll back and remove")):
            steps = self.files[stem + ".jobs.json"]["jobs"][0]["steps"]
            step, = (s for s in steps if text in s["name"])
            for outcome in ("failure", "skipped"):
                with self.subTest(stem=stem, text=text, outcome=outcome):
                    step["conclusion"] = outcome
                    self.save()
                    self.invoke(*self.args, code=1)
                    step["conclusion"] = "success"


if __name__ == "__main__":
    unittest.main()
