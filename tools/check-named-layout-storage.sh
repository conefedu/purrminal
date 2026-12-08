#!/usr/bin/env bash
# Run the app's named-layout persistence tests without building GPUI.
set -euo pipefail

repo="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
# Keep compiled dependencies between runs without sharing the app build dir.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo/target/named-layout-storage}"
scratch="$(mktemp -d)"
trap 'rm -rf -- "$scratch"' EXIT

# A relative path to the checkout avoids quoting absolute paths in TOML.
ln -s -- "$repo" "$scratch/repo"
cp -- "$repo/Cargo.lock" "$scratch/Cargo.lock"
cat > "$scratch/Cargo.toml" <<'TOML'
[package]
name = "purrminal-named-layout-check"
version = "0.0.0"
edition = "2024"

[lib]
path = "repo/src/named_layout.rs"

[dependencies]
purrminal-config = { path = "repo/crates/purrminal-config" }
serde = { version = "1", features = ["derive"] }
sha2 = "0.10"
tempfile = "3"
toml = "1"
libc = "0.2"
TOML

# Cargo removes unrelated workspace entries from the temporary lockfile.
cargo test --manifest-path "$scratch/Cargo.toml" --lib "$@"
