"""Offline checks for a Git worktree. Requires Git, Cargo, Python 3 and PyYAML."""
import argparse
import json
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]


def run(label, *args, capture=False):
    print(f"==> {label}", flush=True)
    try:
        return subprocess.run(args, cwd=ROOT, check=True,
                              stdout=subprocess.PIPE if capture else None).stdout
    except subprocess.CalledProcessError as err:
        print(f"FAILED: {label} (status {err.returncode})", file=sys.stderr)
        raise SystemExit(err.returncode if err.returncode > 0 else 128 - err.returncode)


def check_libraries():
    data = json.loads(run("workspace manifests", "cargo", "metadata", "--locked",
                          "--offline", "--no-deps", "--format-version", "1", capture=True))
    app = ROOT / "Cargo.toml"
    expected = {app, *(ROOT / "crates").glob("*/Cargo.toml")}
    found = set()
    for package in data["packages"]:
        manifest = Path(package["manifest_path"])
        found.add(manifest)
        if manifest != app and any(d["name"] == "gpui" for d in package["dependencies"]):
            raise SystemExit(f"{manifest}: direct gpui dependency in a headless crate; "
                             "move UI bindings to the desktop app under src/")
    if found != expected:
        raise SystemExit("Expected only the desktop app and crates/* as workspace members; "
                         f"check {sorted(map(str, found ^ expected))}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("static", "headless"), help=(
        "static: whitespace, direct library dependencies and workflow routes (no build); "
        "headless: also compile and run desktop models and layout storage tests "
        "(requires Bash, rustc, linker and cached crates). Neither starts the app or CI."))
    args = parser.parse_args()
    run("staged whitespace", "git", "diff", "--cached", "--check", "--")
    run("unstaged whitespace", "git", "diff", "--check", "--")
    check_libraries()
    run("workflow routes", sys.executable, "-B", "tools/check-native-qualification.py")
    if args.mode == "headless":
        run("desktop models", "tools/check-desktop-models.sh")
        run("layout storage", "tools/check-named-layout-storage.sh", "--offline")
    print(f"OK: {args.mode} only; no GUI or release qualification")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError) as err:
        raise SystemExit(f"Local verification failed: {err}")
