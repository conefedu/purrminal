#!/usr/bin/env bash
# Exercise packaging only. Cargo is replaced with a fixture; no app is built or run.
set -euo pipefail
if [[ "$(uname -s)" != Linux || $# != 1 || ! -f "$1" ]]; then
    echo "usage: $0 /path/to/gpui-0.2.2.crate" >&2
    exit 2
fi
repo="$(dirname "$(dirname "$(realpath "$0")")")"
pack="$repo/tools/build-linux-focus-preview.sh"
export GPUI_CRATE_ARCHIVE="$(realpath "$1")"
commit="$(git -C "$repo" rev-parse --verify HEAD)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
out="$tmp/out"
mkdir "$tmp/bin"
cat > "$tmp/bin/cargo" <<'FIXTURE'
#!/usr/bin/env bash
set -eu
case "$1" in
    -V) echo 'cargo fixture (packaging test only)' ;;
    test) [[ -z "${FAIL_FIXTURE_TEST:-}" ]] ;;
    build)
        [[ "$2" == --locked && "$3" == --target ]]
        mkdir -p "$CARGO_TARGET_DIR/$4/debug"
        printf 'packaging fixture, not an application\n' > "$CARGO_TARGET_DIR/$4/debug/purrminal"
        ;;
    *) exit 2 ;;
esac
FIXTURE
chmod +x "$tmp/bin/cargo"
export PATH="$tmp/bin:$PATH"
export PURRMINAL_PREVIEW_TARGET_DIR="$tmp/target"

if PURRMINAL_EXPECTED_COMMIT="not-$commit" "$pack" "$out"; then exit 1; fi
[[ ! -e "$out" ]]
export PURRMINAL_EXPECTED_COMMIT="$commit"
if FAIL_FIXTURE_TEST=1 "$pack" "$out"; then exit 1; fi
[[ ! -e "$out/purrminal" && ! -e "$out/SHA256SUMS" ]]
"$pack" "$out"
cd "$out"
sha256sum --strict --check SHA256SUMS
cmp purrminal <(printf 'packaging fixture, not an application\n')
grep -Fx "Commit: $commit" build-info.txt
source_sha="$(git -C "$repo" show "$commit:Cargo.lock" | sha256sum | cut -d' ' -f1)"
grep -Fx "Source Cargo.lock SHA-256: $source_sha" build-info.txt
grep -Fx 'cargo fixture (packaging test only)' build-info.txt
members=(LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md THIRD_PARTY_LICENSES
    crates/purrminal-themes/README.md patches/LICENSE-GPUI-APACHE-2.0.txt
    patches/xattr-0.2.3/LICENSE-MIT patches/xattr-0.2.3/LICENSE-APACHE)
diff -u <(printf '%s\n' "${members[@]}" | sort) <(tar -tf notices.tar | sort)
for name in "${members[@]}"; do
    tar -xOf notices.tar -- "$name" | cmp - <(git -C "$repo" show "$commit:$name")
done
if "$pack" "$out"; then exit 1; fi
sha256sum --strict --check SHA256SUMS
printf 'edited\n' >> build-info.txt
if sha256sum --check SHA256SUMS >/dev/null 2>&1; then exit 1; fi
echo 'Linux preview packaging checks passed (fixture Cargo, not a desktop build).'
