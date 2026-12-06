#!/usr/bin/env bash
# Build a disposable Tabby Linux preview with the pinned GPUI X11 preview patches.
# This does not modify Cargo.toml, Cargo.lock, or your normal build.
set -euo pipefail

if [[ "$(uname -s)" != Linux ]] || (( $# > 1 )); then
    echo "usage on Linux: $0 [OUT_DIR]" >&2
    exit 2
fi
repo="$(dirname "$(dirname "$(realpath "$0")")")"
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-focus-preview.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
for path in purrminal SHA256SUMS; do
    [[ ! -e "$out/$path" ]] || { echo "Output already exists: $out/$path" >&2; exit 2; }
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
git -C "$repo" archive HEAD | tar -x -C "$tmp/project"
patch --directory="$tmp/gpui-$base" -p1 --batch --fuzz=0 \
    < "$tmp/project/patches/gpui-0.2.2-x11-focus.patch"
patch --directory="$tmp/gpui-$base" -p1 --batch --fuzz=0 \
    < "$tmp/project/patches/gpui-0.2.2-x11-detectable-repeat.patch"
cd "$tmp/project"
python3 - "$base" "$expected" <<'PY'
from pathlib import Path
import sys
base, expected = sys.argv[1:]
manifest = Path("Cargo.toml")
s = manifest.read_text()
patch_section = "[patch.crates-io]\n"
assert s.count(patch_section) == 1
manifest.write_text(s.replace(patch_section, patch_section + f'gpui = {{ path = "../gpui-{base}" }}\n'))
lock = Path("Cargo.lock")
s = lock.read_text()
pin = f'name = "gpui"\nversion = "{base}"\n'
registry = 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
checksum = f'checksum = "{expected}"\n'
assert s.count(pin + registry + checksum) == 1
lock.write_text(s.replace(pin + registry + checksum, pin))
PY
export CARGO_TARGET_DIR="${PURRMINAL_PREVIEW_TARGET_DIR:-$tmp/target}"
cargo test --locked -p purrminal --jobs "${PURRMINAL_PREVIEW_JOBS:-4}"
cargo build --locked -p purrminal --jobs "${PURRMINAL_PREVIEW_JOBS:-4}"
install -m 755 "$CARGO_TARGET_DIR/debug/purrminal" "$out/purrminal"
(cd "$out" && sha256sum purrminal > SHA256SUMS && sha256sum --check SHA256SUMS)
echo "Preview executable: $out/purrminal"
