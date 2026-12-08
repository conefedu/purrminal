#!/usr/bin/env bash
# Run the production desktop model tests without fetching crates or building GPUI.
# Requires a Rust 2024 toolchain and linker. Usage from any directory:
#   tools/check-desktop-models.sh                 # whole headless suite
#   tools/check-desktop-models.sh palette::tests  # forward normal libtest filters
# Rendering, real IME input and PTY interactions still require native UI tests.
set -euo pipefail

tools="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
scratch="$(mktemp -d)"
trap 'rm -rf -- "$scratch"' EXIT
"${RUSTC:-rustc}" --edition=2024 --test "$tools/desktop_model_tests.rs" -o "$scratch/models"
"$scratch/models" "$@"
