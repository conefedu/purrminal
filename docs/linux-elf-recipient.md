# Linux ELF recipient preflight (static, x86-64)

Can the **declared system libraries** on one recipient provide the names and
version nodes required by this particular ELF? Run this static check inside
the proposed minimum Debian or Ubuntu x86-64 image with its runtime packages
already installed. Select the image and its package manifest independently.
Nothing here designates an officially supported release or distro minimum.

Obtain the ordinary optimized Purrminal ELF, its SHA-256, and the full source
commit from the [trusted producer receipt](#producer-capture-an-ordinary-optimized-build),
independently of the file you are checking. That receipt must establish the normal release profile and provenance;
the checker verifies **the bytes**, not the source commit, flags, or signature.
Do not copy a digest calculated from a downloaded ELF into the expected input.

```sh
# Example recipient identity only; substitute the exact, independently chosen
# OS ID, VERSION_ID, and glibc version. The command rejects a different host.
env -i PATH=/usr/bin:/bin LC_ALL=C /usr/bin/python3 -I -B \
  tools/check-linux-elf-recipient.py --baseline debian:13:2.41 \
  --profile normal-release --commit "$RECEIPT_COMMIT" \
  --sha256 "$RECEIPT_SHA256" -- /path/to/purrminal
```

A zero exit and JSON field `"result": "static-needed-and-version-preflight-only"`
mean the following checks passed on the reported baseline:

* The input is a regular, non-symlink, digest-matched dynamic Linux x86-64
  ELF with the standard interpreter. The checker gives its open descriptor
  to GNU `readelf`; it never calls the target, its interpreter, or `ldd`.
* Each direct and transitive `DT_NEEDED` names a unique x86-64 provider in
  the system's `ldconfig -p` cache and standard library directories. The
  checker reads providers as data too. It rejects embedded search paths
  (including relative RUNPATHs), dependency names with paths, nonstandard
  cached locations, hardware-specific alternatives, extra audit/filter
  libraries, and configured system preloads. It never searches the build
  directory or `LD_LIBRARY_PATH`. This intentionally rejects some valid
  packages with private libraries; they need a separately defined policy.
* Each **required** ELF version node exists in the **named provider**. A
  missing node with the `VER_FLG_WEAK` flag is reported, not treated as
  mandatory. The artifact's numeric GLIBC nodes are listed by strength; do
  not take the largest string from the binary or infer the strength solely
  from a symbol binding. Non-numeric nodes are checked by exact name too.

**Limits.** Use a trusted, quiescent image and tools (Python 3.10+, procfs,
GNU readelf and glibc ldconfig); do not install anything as part of this check.
The label does not identify an immutable image or its packages. A green
report does not resolve all symbols or relocations, inspect late `dlopen`
drivers, or test the CPU, kernel, startup, graphics, or input. Repeat on the
actual oldest supported image and test the actual normal release through
staged launch and desktop checks separately. A newer host with a different
label is not a substitute. `development-control` and `fixture` profile
labels are for diagnostics only; a commit is optional for those artifacts.

To test the checker itself, use a disposable normal Linux development
environment with the system C compiler/binutils (including i386 object
support; no 32-bit runtime required):

```sh
env -i PATH=/usr/bin:/bin LC_ALL=C /usr/bin/python3 -I -B \
  tools/test-linux-elf-recipient.py
```

The tests compile tiny local fixtures; none of their binaries is launched.
References: [GNU readelf](https://sourceware.org/binutils/docs/binutils/readelf.html),
[glibc dynamic-linker guidance](https://www.sourceware.org/glibc/manual/2.41/html_node/Dynamic-Linker-Hardening.html),
and [glibc's per-provider version check](https://codebrowser.dev/glibc/glibc/elf/dl-version.c.html).

## Producer: capture an ordinary optimized build

The recipient checker cannot tell how the bytes were built. An installation
tracker that says `release` is not enough either: Cargo records that name
even when a profile override disables optimization. Use a **trusted, quiescent
native x86-64 Linux producer** with the approved compiler and development
packages already installed. Use a fresh checkout of the independently reviewed
commit, a separate empty build volume with space for a cold optimized build,
and an isolated, already populated, **credential-free offline Cargo home**.
Do not reuse preview/home build products. Do not run this on a nearly full
volume or interpret an old debug cache's size as the peak space requirement.

Example for Bash, from the checkout, with a direct trusted toolchain bin
directory (not an unconfigured rustup shim). All builds stay local; this does
not fetch, publish, install system packages, or start Purrminal.

```bash
set -euo pipefail
umask 077
: "${SOURCE_COMMIT:?reviewed full Git commit}"
: "${RUN_PARENT:?trusted private directory on a sufficiently large build volume}"
: "${RUST_BIN:?absolute directory containing the reviewed cargo and rustc}"
: "${OFFLINE_CARGO_HOME:?trusted isolated prefetched locked dependencies}"
: "${GPUI_CRATE_ARCHIVE:?independently obtained pinned gpui-0.2.2.crate}"
src=$(pwd -P)
[[ "$RUST_BIN" == /* && -x "$RUST_BIN/cargo" && -x "$RUST_BIN/rustc" ]] || exit 1
[[ "$RUN_PARENT" == /* && "$OFFLINE_CARGO_HOME" == /* ]] || exit 1
# Cargo walks ancestor and home configuration even without shell overrides.
check_cfg() { test ! -e "$1/config" && test ! -L "$1/config" &&
              test ! -e "$1/config.toml" && test ! -L "$1/config.toml"; }
check_cfg "$OFFLINE_CARGO_HOME" || exit 1
d=$src
while :; do
    check_cfg "$d/.cargo" || exit 1
    [[ "$d" == / ]] && break
    d=$(dirname "$d")
done
run=$(mktemp -d "$RUN_PARENT/purrminal-release.XXXXXXXX")
mkdir "$run/home" "$run/target" "$run/prefix" "$run/tmp"
clean=(env -i PATH="$RUST_BIN:/usr/bin:/bin" LC_ALL=C HOME="$run/home"
       TMPDIR="$run/tmp" CARGO_HOME="$OFFLINE_CARGO_HOME"
       CARGO_TARGET_DIR="$run/target" CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true)
triple=x86_64-unknown-linux-gnu
"${clean[@]}" cargo -Vv > "$run/cargo-version.txt"
"${clean[@]}" rustc -vV > "$run/rustc-version.txt"
grep -Fx "host: $triple" "$run/rustc-version.txt"
"${clean[@]}" /usr/bin/python3 -IB tools/check-linux-release-build.py \
    --source "$src" --commit "$SOURCE_COMMIT" --source-only
"${clean[@]}" /usr/bin/python3 -IB tools/check-gpui-source.py --archive "$GPUI_CRATE_ARCHIVE"
"${clean[@]}" cargo metadata --format-version 1 --locked --offline \
    --filter-platform "$triple" > "$run/metadata.json"
"${clean[@]}" cargo install --path . --bin purrminal --locked --offline \
    --profile release --target "$triple" --jobs 1 --root "$run/prefix" \
    --message-format=json > "$run/build.jsonl" 2> "$run/cargo-stderr.log"
"${clean[@]}" /usr/bin/python3 -IB tools/check-linux-release-build.py \
    --source "$src" --commit "$SOURCE_COMMIT" --evidence "$run" > "$run/producer.json"
cat "$run/producer.json"
```

Keep the producer result with the trusted build record, separately from a
distributed ELF; share only the necessary public digest and revision. The raw
build inputs/logs may contain local paths. The checker binds the clean Git
tree and lockfile, resolved ordinary vendored GPUI, application default
features, fresh Cargo artifacts for the app and GPUI, the reported optimization
settings, the release install tracker, and the installed/build-output bytes.
It also requires both verbose toolchain reports captured above: one release,
native host, and a full build commit consistent with each standard Cargo/rustc
banner. The complete rustc report must match the Cargo install tracker. The JSON
includes only each release, tool build revision, and hash of its raw report;
it does not print the reports’ machine-specific text. Older incomplete records or
custom toolchains without this identity are not comparable evidence for this gate.
Those two ELF files can be hard links; this is not independent signing.

**Trust boundary:** Cargo JSON reports the profile, not all actual compiler or
linker arguments. A caller-supplied `RUSTFLAGS` can change code generation
without changing that JSON; the clean build environment and trusted toolchain
are mandatory. This is a producer consistency check, not a tamper-proof build
attestation, proof of dependency source authenticity, or bit reproducibility.
In particular, a matching banner is not the compiler binary’s hash, and the
standalone Cargo report does not establish which Cargo process ran the build.
It does not by itself test launch, package licenses, GUI, upgrades or
distribution. Use `install_sha256` from the independently obtained build
record as the recipient's expected SHA, then run the static recipient check
and independent staged CLI/desktop acceptance on the declared runtime.

The producer regression suite builds tiny project-shaped Rust fixtures with
no registry dependencies. It never runs the generated executables:
`python3 -IB tools/test-linux-release-build.py`, with the reviewed Cargo
toolchain on PATH. These fixtures are not Purrminal builds. Cargo's
[structured build output](https://doc.rust-lang.org/cargo/reference/external-tools.html#json-messages)
and [profile overrides](https://doc.rust-lang.org/cargo/reference/profiles.html)
explain why both a trusted invocation and build messages are required.
