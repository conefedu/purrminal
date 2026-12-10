#!/usr/bin/env bash
# Build a detached two-patch preview, distinct from the regular focus-only vendored build.
# This does not modify Cargo.toml, Cargo.lock, or your normal build.
set -euo pipefail

if [[ "$(uname -s)" != Linux ]] || (( $# > 1 )); then
    echo "usage on Linux: $0 [OUT_DIR]" >&2
    exit 2
fi
repo="$(dirname "$(dirname "$(realpath "$0")")")"
commit="$(git -C "$repo" rev-parse --verify 'HEAD^{commit}')"
if [[ -n "${PURRMINAL_EXPECTED_COMMIT:-}" && "$commit" != "$PURRMINAL_EXPECTED_COMMIT" ]]; then
    echo "Expected a different source commit; refusing to build $commit." >&2
    exit 2
fi
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-focus-preview.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
for path in purrminal build-info.txt notices.tar SHA256SUMS; do
    [[ ! -e "$out/$path" && ! -L "$out/$path" ]] || { echo "Output already exists: $out/$path" >&2; exit 2; }
done
tmp="$(mktemp -d "${TMPDIR:-/tmp}/tabby-focus-source.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/project"

base=0.2.2
archive="$tmp/gpui.crate"
expected=979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707
if [[ -n "${GPUI_CRATE_ARCHIVE:-}" ]]; then
    cp -- "$GPUI_CRATE_ARCHIVE" "$archive"
else
    curl -fsSL --proto '=https' --retry 2 \
        "https://static.crates.io/crates/gpui/gpui-$base.crate" -o "$archive"
fi
printf '%s  %s\n' "$expected" "$archive" | sha256sum --check -
tar -xf "$archive" -C "$tmp"
git -C "$repo" archive "$commit" | tar -x -C "$tmp/project"
patch --directory="$tmp/gpui-$base" -p1 --batch --fuzz=0 \
    < "$tmp/project/patches/gpui-0.2.2-x11-focus.patch"
patch --directory="$tmp/gpui-$base" -p1 --batch --fuzz=0 \
    < "$tmp/project/patches/gpui-0.2.2-x11-detectable-repeat.patch"
cd "$tmp/project"
source_lock_sha="$(sha256sum Cargo.lock | cut -d' ' -f1)"
python3 - "$base" <<'PY'
from pathlib import Path
import sys
import tomllib
base = sys.argv[1]
manifest = Path("Cargo.toml")
original = manifest.read_text()
vendored = f"patches/gpui-{base}"
assert tomllib.loads(original)["patch"]["crates-io"]["gpui"] == {"path": vendored}
old = f'gpui = {{ path = "{vendored}" }}'
assert original.count(old) == 1
# The ordinary lock already records a local gpui. Switch only the disposable
# manifest; the preview source was independently replayed from the pinned crate.
manifest.write_text(original.replace(old, f'gpui = {{ path = "../gpui-{base}" }}'))
gpui, = (p for p in tomllib.loads(Path("Cargo.lock").read_text())["package"] if p["name"] == "gpui")
assert gpui["version"] == base and "source" not in gpui and "checksum" not in gpui
PY
export CARGO_TARGET_DIR="${PURRMINAL_PREVIEW_TARGET_DIR:-$tmp/target}"
rust="$("${RUSTC:-rustc}" -vV)"
host="$(sed -n 's/^host: //p' <<< "$rust")"
[[ "$host" == *-linux-* ]] || { echo "Expected a native Linux Rust host." >&2; exit 2; }
cargo test --locked --target "$host" -p purrminal --jobs "${PURRMINAL_PREVIEW_JOBS:-4}"
cargo build --locked --target "$host" -p purrminal --jobs "${PURRMINAL_PREVIEW_JOBS:-4}"

stage="$(mktemp -d "$out/.purrminal-preview.XXXXXX")"
trap 'rm -rf -- "$tmp" "$stage"' EXIT
install -m 755 "$CARGO_TARGET_DIR/$host/debug/purrminal" "$stage/purrminal"
# Exercise the copied distribution file, not an executable left in Cargo's
# target directory. A missing runtime library or unusable artifact must not
# leave a recipient with a checksummed but non-starting preview. These two
# CLI routes take no display and create no real user profile or terminal.
smoke="$tmp/smoke"
mkdir -m 700 -p "$smoke"/{home,config,data,cache,runtime}
if [[ "$(od -An -tx1 -N4 "$stage/purrminal" | tr -d ' \n')" != 7f454c46 ]]; then
    echo 'Staged Linux preview is not an ELF executable.' >&2
    exit 1
fi
smoke_env=(env -i PATH=/usr/bin:/bin HOME="$smoke/home" SHELL=/bin/sh LANG=C
    XDG_CONFIG_HOME="$smoke/config" XDG_DATA_HOME="$smoke/data"
    XDG_CACHE_HOME="$smoke/cache" XDG_RUNTIME_DIR="$smoke/runtime"
    PURRMINAL_CONFIG="$smoke/config/fixture.toml")
# Also supports legitimate development-only builds with private runtime libs.
if [[ -n "${LD_LIBRARY_PATH:-}" ]]; then smoke_env+=("LD_LIBRARY_PATH=$LD_LIBRARY_PATH"); fi
(
    cd "$smoke"
    "${smoke_env[@]}" timeout -k 1s 10s "$stage/purrminal" --help >help.txt
    grep -Fq 'usage: purrminal' help.txt
    grep -Fq -- '--import-tabby-layout' help.txt
    status=0
    "${smoke_env[@]}" timeout -k 1s 10s "$stage/purrminal" --profile preview:absent >out.txt 2>err.txt || status=$?
    if [[ "$status" != 2 ]] || ! grep -Fq 'Unknown profile' err.txt; then
        echo 'Staged CLI did not reject the isolated missing profile (expected exit 2).' >&2
        exit 1
    fi
)
{
    printf 'Artifact: Linux X11 focus preview (development build, not a release)\n'
    printf 'Source: https://github.com/conefedu/purrminal/tree/%s\nCommit: %s\n' "$commit" "$commit"
    printf 'Target: %s\nSource Cargo.lock SHA-256: %s\n' "$host" "$source_lock_sha"
    printf 'Patched Cargo.lock SHA-256: '; sha256sum Cargo.lock | cut -d' ' -f1
    printf 'GPUI crate SHA-256: %s\n' "$expected"
    printf 'GPUI source: pinned archive + X11 focus + detectable repeat (disposable preview)\n'
    printf 'Staged ELF CLI smoke: --help; unknown profile rejected with exit 2 (no display)\n'
    cargo -V
    printf '%s\n' "$rust"
} > "$stage/build-info.txt"
tar --owner=0 --group=0 --numeric-owner --mtime=@0 --mode=u=rw,go=r \
    -cf "$stage/notices.tar" -- LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md THIRD_PARTY_LICENSES \
    crates/purrminal-themes/README.md patches/LICENSE-GPUI-APACHE-2.0.txt \
    patches/xattr-0.2.3/LICENSE-MIT patches/xattr-0.2.3/LICENSE-APACHE
(
    cd "$stage"
    sha256sum purrminal build-info.txt notices.tar > SHA256SUMS
    sha256sum --strict --check SHA256SUMS
    # Publish the manifest last. Links won't overwrite another build's files.
    for path in purrminal build-info.txt notices.tar SHA256SUMS; do ln -T -- "$path" "$out/$path"; done
)
echo "Preview executable: $out/purrminal"
