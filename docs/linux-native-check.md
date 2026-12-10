# Native Linux build and display-free checks

This is the default-feature `purrminal` binary with the GPUI and Alacritty
dependencies in the workspace lockfile. It is not the stand-alone desktop
model harness, a preview package, or a test of a displayed window.

## Run

Use a native Debian x86_64 environment with the build dependencies in the
[README](../README.md), plus the udev and ALSA development files. From the
reviewed checkout, with the Rust toolchain on PATH:

```sh
git rev-parse HEAD
cargo fetch --locked --target x86_64-unknown-linux-gnu
# Once fetched, neither of these steps needs a registry connection.
cargo test --locked --offline -p purrminal
cargo run --locked --offline -p purrminal -- --help
```

The normal suite includes real binary invocations. On Linux the reviewed
Tabby-layout test checks a dry run, rejection of a changed plan, confirmation
into a temporary catalog, and refusal to overwrite an earlier save. It does
not use a display or a real user's settings. To run it in isolation:

```sh
cargo test --locked --offline -p purrminal --test tabby_layout_cli
```

## Evidence and environment

At [acb7725](https://github.com/conefedu/purrminal/commit/acb772534e49a0a6f91bded18135bc6215854153),
on Debian 13 amd64 with rustc 1.100.1 and the locked, stock GPUI 0.2.2,
the full application linked. Its suite passed 368 binary unit tests and one
process-level startup test. Two unit entries are deliberately ignored by the
default runner: a child entry for the PTY round-trip and a timing experiment.
The resulting ELF also returned the expected usage for `--help`. The
Tabby-layout process test above was added and passed on that same binary.

The check did not require installing packages system-wide. On the test host,
APT used the signed Debian trixie main index with its own package list, cache
and empty status file, outside the checkout. Download-only dependencies were
extracted with `dpkg-deb -x` into a private directory (no package maintainer
scripts). The host supplied glibc, GCC and the system linker; its glibc was
not replaced. The CMake and Clang used here were 3.31.6 and 19.1.7.
For an equivalent directory already populated from the matching distribution:

```sh
: "${SYSROOT:?set to your verified extracted Debian development files}"
multi=x86_64-linux-gnu
export PATH="$SYSROOT/usr/bin:$PATH"
export PKG_CONFIG_SYSROOT_DIR="$SYSROOT"
export PKG_CONFIG_PATH="$SYSROOT/usr/lib/$multi/pkgconfig:$SYSROOT/usr/share/pkgconfig"
export CPATH="$SYSROOT/usr/include/$multi:$SYSROOT/usr/include"
export LIBRARY_PATH="$SYSROOT/usr/lib/$multi"
export LD_LIBRARY_PATH="$LIBRARY_PATH"
pkg-config --modversion xkbcommon xkbcommon-x11 wayland-client x11 x11-xcb xcb \
  vulkan fontconfig freetype2 libudev alsa
```

Use those environment changes only in the build shell. On the resource-limited
host we kept Cargo's cache and target directory outside the checkout and used
`CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`
and `cargo --config 'profile.dev.package."*".opt-level=0' --config 'profile.dev.opt-level=0' test --locked --offline -p purrminal -j3`.
Timing from this build is not a release performance measurement.

**Still open:** the isolated X11 server could not open its local listening
socket on this host. A Mesa software Vulkan device alone is not a rendered
window. Run the X11 interaction scripts on a host that permits a private test
display; check Wayland and the other supported OSes separately. This check
does not certify a release build, installation, upgrade or V1.0.0 readiness.

## Workspace and transfer evidence

At [5266172](https://github.com/conefedu/purrminal/commit/52661724a169ef1297bb047b35ec13c520d320be)
on Debian 13 x86_64, the complete default-feature workspace and its test
binaries compiled from the lockfile. The following **selected** targets ran
with a temporary home, config/data directories and no display or personal SSH
agent. Install the normal build dependencies and `socat`, OpenSSH server and
client tools first. For this check, private test keys and an ephemeral
loopback port were used, not an external host.

```sh
cargo test --workspace --locked --offline --no-run
cargo test --locked --offline -p purrminal -p purrminal-config \
  -p purrminal-serial -p purrminal-telnet -p purrminal-sftp -- --show-output
cargo test --locked --offline -p purrminal-remote --test live_sshd staged_sftp -- --show-output
```

491 passed in these commands: 375 application (373 unit and two CLI process
tests), 69 config, 14 serial (including virtual ports), 29 Telnet, two SFTP
unit and two SFTP/OpenSSH transfer tests. The application also reported three
intentionally ignored entries: a PTY child fixture and two opt-in timing
experiments. Its linked executable printed the expected help. Check captured
output for conditional skips: the serial and SSH fixtures can return early
if optional tools are missing. The two transfer tests exercised a real server
without requesting a terminal; they did not exercise the SFTP GUI.

Before the transfer fix, cancelling an upload to an existing file removed
that file, and cancelling a download could remove a different transfer's
`.name.part`. Both tests failed against the old code, then passed with the
fix. The new cases also check completed transfers and a publication failure
with an existing directory. These are per-file guarantees with a connected
server. A disconnected server can retain a staging file; directory trees
are not transactional and resumable transfers are not certified here.

**Full workspace execution is not green on this host.** A separate run of
`cargo test --workspace --locked --offline --no-fail-fast -- --show-output`
at [d325c16](https://github.com/conefedu/purrminal/commit/d325c168d8d2b7fb6ef6cf04755bd3be7ad97ce8)
with the optional `socat` fixture present returned 587 passed, 12 failed and
five ignored. Ten OpenSSH scenarios failed because the fixture server could
not set the group of its allocated PTY in this environment. Two private
SSH-agent scenarios could not create their Unix sockets. These existing tests
were not weakened or marked ignored; rerun them on a host with working SSH
PTY allocation and private Unix sockets. Compiling the workspace or passing
the selected tests above does not close those gates or certify GUI behavior.

## Child-observed PTY resizing and feature configurations

At [2eda0a9](https://github.com/conefedu/purrminal/commit/2eda0a9514a4a19305dbf8c91d1468bc4f381087),
the real local Unix PTY test started a shell at 80×16, grew it to 103×27,
then shrank it to 43×9. The child ran `stty size` on its terminal at each
step. After each resize, the parent sent a short label, **not** the expected
dimensions; the child's labelled reply appeared in the Alacritty grid. This
checks PTY propagation, grid dimensions and bidirectional input after a resize,
not window layout, Windows ConPTY, or a macOS test result. To repeat just this
case, confirm the named test actually ran (a filter matching zero tests can
otherwise exit successfully):

```sh
cargo test --locked --offline -p purrminal --bin purrminal \
  session::tests::local_pty_geometry_reaches_the_child_after_grow_and_shrink \
  -- --exact --show-output
# Expected: 1 passed; 0 failed; 0 ignored.
```

On Debian 13 x86_64 the complete native workspace and its test executables
compiled. The following **selected**, default-feature checks passed on the
same source: application 383 (380 unit, three CLI), config 72, keymap 14,
serial 14, session 3, SFTP unit 2, Telnet 29, themes 5, remote models 59,
SSH library and in-process server 19, and real OpenSSH staged SFTP 2:
**602 passed**, four app entries ignored (one child fixture and three timing
experiments). This total excludes the nested child run of an SSH unit test.
Both virtual-serial scenarios, the SSH startup-output scenario, and both
staged transfer cases were confirmed in the test output, with no optional
dependency skip messages. The default binary also printed its expected help.

```sh
cargo test --workspace --locked --offline --no-run
cargo test --locked --offline -p purrminal -p purrminal-config \
  -p purrminal-keymap -p purrminal-serial -p purrminal-session \
  -p purrminal-sftp -p purrminal-telnet -p purrminal-themes -- --show-output
cargo test --locked --offline -p purrminal-remote --lib
cargo test --locked --offline -p purrminal-ssh --lib --test russh_server
cargo test --locked --offline -p purrminal-remote --test live_sshd staged_sftp -- --show-output
cargo test --locked --offline -p purrminal --no-default-features
```

The last command independently linked and ran the application without the
optional settings UI: **357 passed**, four intentionally ignored. It is a
second configuration, not 357 additional distinct checks. Neither result
resolves the previously recorded full-workspace SSH PTY/agent failures or
establishes real-window, installation, or release readiness.

## Real Linux preview: build, stage, and run the delivered executable

At [b6f0541](https://github.com/conefedu/purrminal/commit/b6f0541f0e05e0962dab1fedd79ea67db267ec9c),
Debian 13 x86_64 built the preview from a clean Git archive with the locked
GPUI 0.2.2 crate and **both** repository X11 patches. This was a real Cargo
build, not the packaging fixture. The patched app passed 391 unit and three
CLI process tests (394 passed, five ignored). The builder copied the ELF
into staging and, in a fresh home with no display, required valid help and an
unknown-profile diagnostic with exit code 2 **before** exposing the output.
A non-ELF and a test ELF returning success for the missing profile both left
the output directory empty in the separate fixture suite.

To repeat on a prepared native Linux host with the locked dependencies cached:

```sh
commit=$(git rev-parse HEAD)     # inspect the intended source first
out=$(mktemp -d)
PURRMINAL_EXPECTED_COMMIT="$commit" CARGO_NET_OFFLINE=true \
  GPUI_CRATE_ARCHIVE=/path/to/gpui-0.2.2.crate \
  tools/build-linux-focus-preview.sh "$out"
(cd "$out" && sha256sum --strict --check SHA256SUMS)
```

On the delivered copy, all three recorded digests, the source lockfile hash
and all eight bundled notice files matched. The recorded binary SHA-256 for
this development build was
`3ae80827ce9df25d85bc20941528080e9847329ffed886e676d75534203c9bb6`;
this is a build receipt, not a signature or claim of reproducible bytes.
Without a display or private library path, that exact executable printed help
and reviewed a synthetic 25% split in a fresh config directory. Changing the
name invalidated the plan; confirming the original plan created one layout,
then a duplicate save was refused. Both the source and saved record remained
unchanged by the duplicate request. Nothing was installed or published.

On the same commit the **stock** workspace and all test executables compiled.
The selected commands above, adding `-p purrminal-vault` to the first runtime
group, passed **626 distinct checks**: app 394, config 77, keymap 14,
serial 15, session 4, SFTP unit 2, Telnet 30, themes 5, vault 5, remote
models 59, SSH library/in-process server 19, and OpenSSH staged SFTP 2. Five
app entries were intentionally ignored. Real serial/Telnet stream, local PTY
resize, SSH startup, SFTP preservation, font-picker model and concealed-link
checks were present; no optional fixture skip was reported.
The no-default-features app separately passed 363 checks (five ignored);
these counts and the patched-build counts overlap the stock run. The recorded
12 full-workspace SSH fixture failures, real-window X11/Wayland interactions,
clean installs, other platforms, and formal release validation remain open.

## Private-prefix lifecycle for Linux x86-64 previews

This opt-in layout keeps complete versions in a directory you choose, and
switches the `current` symlink atomically. It is for the four-file native
GNU/Linux x86-64 preview above; not a system installer, signature, desktop
entry, auto-update service, or configuration migration. It never downloads or
launches the package, edits PATH, or removes your settings. Do not use sudo.
Choose an existing parent you control on a local filesystem supporting POSIX
flock and symlink rename. The prefix itself **must not already exist** at init.

For each package obtain the reviewed 40-character source commit and a trusted
SHA-256 of the **SHA256SUMS file itself**, independently of an untrusted
download. A nearby hash file alone cannot authenticate the package. The
install checks that manifest, the three file digests, the source/target
metadata and ELF architecture before activating the staged bytes.

```sh
tool=tools/linux-preview-prefix.py
prefix="$HOME/purrminal-previews"       # new directory, not ~/.local or ~/.config
python3 "$tool" init --prefix "$prefix"
python3 "$tool" install --prefix "$prefix" --package "$old_package" \
  --commit "$old_commit" --manifest-sha256 "$old_manifest_sha"
"$prefix/current/purrminal" --help
python3 "$tool" install --prefix "$prefix" --package "$new_package" \
  --commit "$new_commit" --manifest-sha256 "$new_manifest_sha"

# Recheck and roll back to the preserved earlier executable.
python3 "$tool" activate --prefix "$prefix" \
  --commit "$old_commit" --manifest-sha256 "$old_manifest_sha"

# Remove only these known versions. Modified/extra package files are refused.
python3 "$tool" remove --prefix "$prefix" \
  --commit "$new_commit" --manifest-sha256 "$new_manifest_sha"
python3 "$tool" deactivate --prefix "$prefix" \
  --commit "$old_commit" --manifest-sha256 "$old_manifest_sha"
python3 "$tool" remove --prefix "$prefix" \
  --commit "$old_commit" --manifest-sha256 "$old_manifest_sha"
python3 "$tool" deinit --prefix "$prefix"    # requires an empty managed prefix
```

Run `python3 tools/check-linux-preview-prefix.py` for the display-free fixtures.
To additionally run an installed program, give the checker **two trusted real
Purrminal builds**; it launches only those, within a temporary test home:

```sh
python3 tools/check-linux-preview-prefix.py \
  --old "$old_package" "$old_commit" "$old_manifest_sha" \
  --new "$new_package" "$new_commit" "$new_manifest_sha"
```

On Debian 13 x86-64, two locally built previews,
[0cda743](https://github.com/conefedu/purrminal/commit/0cda74366ad3b048492b1ff23157619cd629d8b7)
and [b6f0541](https://github.com/conefedu/purrminal/commit/b6f0541f0e05e0962dab1fedd79ea67db267ec9c),
completed this lifecycle without a display or private runtime library path.
The installed old binary saved a 25% split; after upgrade **and** rollback,
the selected binary started, refused an unknown profile and recognized the
existing named layout without overwriting it. After all versions and the
prefix were removed, the saved layout, config and source YAML were unchanged.
The fixture also rejected wrong commits/hashes, a changed package, a foreign
directory, a busy prefix, and a locally modified version without replacing
the active installation. Rollback switches the program, not user data; this
test is not a general promise of compatibility with future config formats.

## Integrated Linux workspace run and refused-port fixture

At [64831a5](https://github.com/conefedu/purrminal/commit/64831a5975adac04dbc52822e0ff7f11bccbd4a2)
the entire stock workspace compiled and ran on Debian 13 x86-64 with
`cargo test --locked --offline --workspace --no-fail-fast -- --show-output`:
**650 passed, 13 failed and nine ignored** (excluding nested libtest
receipts). Four hundred passes were application checks, including three
process tests. The separate no-default-features application suite passed
365 with six ignored; these results overlap, not add. Real serial tests
used socat; the staged transfer tests used a private OpenSSH server.
The ten existing OpenSSH PTY and two local SSH-agent restrictions still
prevent full-workspace acceptance here.

The additional failing test expected a refused TCP connection, but got a
protocol disconnect. Its temporary listener had already released the port.
In [abaf5d3](https://github.com/conefedu/purrminal/commit/abaf5d351738189acffc835c4dc8576a058d345a),
both refusal fixtures instead hold a bound, **non-listening** loopback socket
for the entire assertion, and explicitly verify an operating-system refusal.
Without changing the expected classifications, both cases then passed
**24/24** in a four-worker repeat (12 per target). This is a targeted retest,
not a successful rerun of the entire workspace after the fixture change.
Native GUI, Windows and macOS acceptance are still separate.

The next full stock-workspace run used an unmodified Git archive of
[6752ae3](https://github.com/conefedu/purrminal/commit/6752ae3d8b7372e7c95394417f5097f7e2cef9f7)
and included the fixed refusal fixture. It finished with **651 passed,
12 failed, nine ignored**. Both refusal tests passed in the same full run.
The twelve failures were the same four remote OpenSSH session cases plus
six SSH PTY and two SSH-agent cases; the non-PTY SSH command and both
staged SFTP file-preservation checks passed. The result is **not** a green
workspace run. Totals exclude nested filtered libtest receipts. Earlier
scoped X11 runs recorded in the [release ledger](RELEASE-READINESS.md) are
independent of these display-free checks.

### Integrated R7 candidate

On an unmodified archive of
[6a3e3b1](https://github.com/conefedu/purrminal/commit/6a3e3b1fb2a376c212c8144794239465da3ec076),
the full stock Linux workspace completed with **667 passed, 12 failed, ten
ignored**. All 12 failures were the same restricted SSH/SSH-agent fixtures
above, not additional failures. The default application subset contributed
404 passes (401 unit and three process tests). A separate
`--no-default-features -p purrminal` run passed **369** (six ignored);
the suites overlap. These numbers do not cover GUI interactions or another OS.

### Integrated R8 candidate

On the exact Linux x86-64 source [ecfc7f3](https://github.com/conefedu/purrminal/commit/ecfc7f358658b0f0051ecf3fbf63f2a394d34bb1), the full workspace found an extra regression: saving a configuration with opaque fields serialized the pane-resize step differently from a direct save (`0.10000000149011612` versus `0.1`). The run recorded 683 passed, 13 failed and 11 ignored.

The rerun on [3897957](https://github.com/conefedu/purrminal/commit/38979571e8512fd737a83e58bdabc12527934027) passed both the original guard and a new default/custom-step regression. The full workspace finished with **685 passed, 12 failed and 11 ignored**. All 12 failures are the same OpenSSH PTY and agent fixture restrictions described above. The separate no-default-features app suite passed **377** with seven ignored (overlapping coverage). Neither run is a GUI or release acceptance.

### Integrated R9 candidate

The full stock Linux workspace ran on a fresh archive of
[eea7755](https://github.com/conefedu/purrminal/commit/eea7755d67d71014c61bdab204cea3ff1c0addf1)
with the same display-free, isolated settings and SSH/serial prerequisites.
**694 passed, 12 failed, 12 ignored**; the twelve failed test names match R8.
The new headless cursor-query test passed: a real Unix PTY child received two
parser-generated cursor-position replies before it printed its completion
marker. This is evidence for the test driver's reply handling, not Windows
or GUI acceptance. The separate no-default-features app run passed **379**
with seven ignored (overlapping coverage). Neither count includes filtered
child-test receipts.

### Integrated R10 candidate

On a clean archive of [29a33bd](https://github.com/conefedu/purrminal/commit/29a33bd45a344157438212232e91d1f7a60761ec),
the stock Debian x86-64 workspace recorded **705 passed, 12 failed and 13
ignored**. The twelve failures have the same names as in R9. There were no
missing-prerequisite skip messages. The four new local-tab tests passed,
including a real second shell in the live working directory without rerunning
the first shell's command. All four staged SFTP tests passed against the
ephemeral OpenSSH server, including both changed-size rejection cases.
The separate no-default-features app suite recorded **384 passed, zero
failed and eight ignored** (overlapping coverage). Neither run opened a
window. The [Ubuntu pilot](linux-native-pilot.md) exercises its SSH and X11
targets separately; its results do not change this workspace total.

### Integrated R11 candidate

On a fresh archive of [e74b11a](https://github.com/conefedu/purrminal/commit/e74b11aa7d2ae1dd11739e73f560f8964895bd86),
the locked, offline Debian x86-64 workspace recorded **717 passed, 12 failed,
14 ignored**. All twelve failing names match the preceding run; the local
OpenSSH PTY and SSH-agent restrictions remain. No fixture reported a missing
prerequisite. The separate `--no-default-features -p purrminal` run had
**385 passed, zero failed, nine ignored**; it overlaps the full run.

Six SFTP cases ran against a private loopback OpenSSH server, including
cancelling a recursive upload and download at an empty directory. The
desktop preview tests covered SSH authentication/route diagnostics and stale
file-selection results; these do not exercise a displayed settings window.
The 106 config/CLI tests exercised authentication inheritance and literal key
path selection without reading the referenced files. These are Linux results,
not a repeat of the hosted Ubuntu X11 pilot or a cross-platform release pass.

### Integrated R12 candidate

On an unmodified archive of [c5810cd](https://github.com/conefedu/purrminal/commit/c5810cdbdd469b9d54161c4ceb601720e27d5300),
the locked, offline Debian x86-64 workspace recorded **726 passed, 12 failed,
15 ignored** (excluding a nested filtered test receipt). The same twelve
OpenSSH PTY and SSH-agent fixtures failed as in R11; none reported a
missing prerequisite. The overlapping no-default-features app run recorded
**388 passed, zero failed, ten ignored**. Neither run opened a window.

Both real SFTP loopback checks for a directory upload or download encountering
an existing file passed. The Telnet hex-input tests verified bytes on the
wire, not a rendered hex view. The separate [macOS pilot](macos-preview.md#第十二轮原生结果)
tested the same commit and has its own results.

### Integrated R13 candidate

On a clean archive of [c425e05](https://github.com/conefedu/purrminal/commit/c425e05f22ed9011d06a414b21f7b682bd9e8e35),
the locked, offline Debian x86-64 workspace recorded **734 passed, 12 failed,
16 ignored**, excluding a filtered child-test receipt. The failed cases
are the same twelve OpenSSH PTY and agent fixtures as R12. The separate
no-default-features application run recorded **391 passed, zero failed,
ten ignored** (overlapping coverage).

The integrated run included the real local-shell `--cwd` checks, the SFTP
upload that rejects unrepresentable child names without replacing an existing
remote file, and both OS-specific copy-default regressions. Both loopback
connection-refusal controls passed on Linux; they failed in the
[Apple Silicon run on this commit](macos-preview.md#第十三轮原生结果).
The Linux runs opened no windows and do not establish macOS or release readiness.

### Integrated R14 candidate

On an unmodified archive of [dabed68](https://github.com/conefedu/purrminal/commit/dabed682f3de5e481a255fe8ec23398247dc1ee9), the locked, offline Debian x86-64 workspace recorded **742 passed, 12 failed, 17 ignored** (excluding one nested child-test receipt). The twelve failed names match R13's OpenSSH PTY and agent restrictions; neither run reported any missing SSH or serial fixture prerequisite. The separate no-default-features application run recorded **394 passed, zero failed, 11 ignored** and overlaps the workspace run.

Both connection-refusal tests observed real loopback refusals with the new connected-endpoint fixture. The Telnet receive tests checked all peer payload byte values, newline handling, and separation of protocol commands and local echo from the hex display. The search visibility equivalence and effective shortcut-hint tests also passed. These are not GUI interaction or frame-latency measurements.

### Integrated R15 candidate

The locked, offline Debian x86-64 workspace ran on an unmodified archive of
[3ae7fe3](https://github.com/conefedu/purrminal/commit/3ae7fe3d51f0562bfe757b20d136cc2f4f4ffca8).
It recorded **753 passed, 12 failed and 18 ignored**. The count excludes a
filtered child test launched by another test. All twelve failed names match
R14's OpenSSH PTY and SSH-agent fixture failures. No fixture reported a
missing prerequisite. The separate no-default-features application run
recorded **400 passed, zero failed and 12 ignored** (overlapping coverage).

The run exercised hotkey import, top-level SFTP upload selection, independent
Telnet send/receive settings and terminal search snapshot equivalence. It did
not open a GUI. The [hosted Ubuntu checks](linux-native-pilot.md) run
separately; their results must not be added to or substituted for these totals.

### Integrated R16 candidate

On a clean archive of [b4d92c4](https://github.com/conefedu/purrminal/commit/b4d92c4278fce275872a2afdd8af0cfc7f2c64db), the locked, offline Debian x86-64 workspace recorded **762 passed, 12 failed and 19 ignored** (exit 101, excluding one nested child-test receipt). The twelve failures match R15 by test name: ten OpenSSH PTY fixture cases and two SSH-agent socket cases. No fixture reported a missing prerequisite. The separate no-default-features application run passed **405, with zero failures and 13 ignored**; it overlaps the workspace run.

All nine additional functional cases passed: four CLI tests for selecting a safe default after Tabby import, two SFTP multi-selection tests for duplicate remote names and literal-name handling, and three desktop tests for the active shortcut hints and keycaps. The new timing test was ignored by default. In a separate optimized Linux run, preparing the 51 default palette hints took a median **5.816 µs** using the live matcher versus **6613.358 µs** rebuilding the effective keymap per hint (nine alternating samples). This times hint preparation only, not the full palette, rendering or input latency.

The [Telnet receive-editor fixture](telnet-receive-editor-check.md) also passed an independent offline check against the importer; this is not a native-window pass. These Debian runs opened no window and are not a repeat of the R15 Ubuntu X11 run.

### Integrated R17 candidate

The first combined [765e9ba](https://github.com/conefedu/purrminal/commit/765e9ba9d08acccf7404df0c728f4cddd9373ee8) stopped at compile time: the default desktop build did not handle two new palette import errors. Its feature-reduced application tests passed, but did not compile the settings UI. [afc6865](https://github.com/conefedu/purrminal/commit/afc686530b36962f1217566865716816e27b26c9) fixed both preview cases.

On a fresh archive of that fix, the locked, offline Debian x86-64 workspace compiled and ran all 46 expected targets: **773 passed, 12 failed and 20 ignored** (exit 101). One nested, filtered child-test result is not counted again. The twelve failed names match R16: ten OpenSSH PTY cases encountered an ownership error and two SSH-agent fixtures could not obtain a PID. No fixture reported a missing prerequisite. The separate no-default-features app run had **406 passed, zero failed and 13 ignored** across its three targets; it overlaps the workspace run.

All four palette import CLI regressions passed, including distinct same-named palettes and refusal of unknown or ambiguous references. Both English and Chinese preview diagnostics, the portable SFTP upload planner, Linux real byte-name file/directory tests, and Telnet parser equivalence across read boundaries also passed. These runs opened no GUI. The [Mac installation and rollback checks](macos-preview.md#第十七轮apple-silicon-临时安装与回滚) tested an earlier commit, before the palette import changes.

In a separate optimized Linux run of the frozen Telnet parser, a plain 8 KiB read took a median of **0.698 µs instead of 10.396 µs**; an 8 KiB read containing a negotiation was slower in that run (**12.375 µs instead of 10.351 µs**). This times parsing and event allocation/drop over nine alternating samples, not network throughput or UI latency.

### Integrated R18 candidate

On a clean archive of [75c74a9](https://github.com/conefedu/purrminal/commit/75c74a9228996d074bb331cb2edd6e9d90bcd170), the locked, offline Debian x86-64 run reached all 46 expected workspace targets: **779 passed, 12 failed, 21 ignored** (exit 101). The count excludes the filtered child test; no optional SSH or serial fixture reported an early return. The same twelve OpenSSH tests failed by name as in R16/R17: ten reported a PTY ownership error and two could not obtain a test SSH-agent PID. The separate no-default-features app run passed **407, with zero failures and 14 ignored**, across its three targets; the coverage overlaps.

The new SFTP panel test exercised directory creation, rename, permissions, preview and deletion against a loopback OpenSSH server without requesting a terminal. The original variant that requests a PTY still failed on this host. Tests for SSH username import and the Sessions search model also passed. Neither suite opened a desktop window or measured rendering latency.

### Integrated R19 candidate

On a clean archive of [473cdf7](https://github.com/conefedu/purrminal/commit/473cdf71986567ae7f437453c8498e8420c4d4ed), locked, offline tests ran all 46 Debian x86-64 workspace targets: **782 passed, 12 failed, 21 ignored** (exit 101). This excludes a nested filtered child result. No optional fixture reported a skip. The twelve failures match R18 by name: ten OpenSSH PTY cases hit `chown` errors and two SSH-agent fixtures could not obtain a PID. The overlapping no-default-features app run passed **407, with zero failures and 14 ignored**, across three targets.

The two loopback refusal tests, two Telnet close tests and named-layout profile replacement test that failed on Windows in R18 all passed on this Linux host. The full run also passed the Tabby animation-preference CLI test, concurrent peer EOF/local close, and the test that wakes local waiters without a socket event. These runs did not exercise a GUI and cannot establish whether the Windows failures were fixed.

### Integrated R20 candidate

On a clean archive of [df3c92e](https://github.com/conefedu/purrminal/commit/df3c92ee18ab7f3a5306f80e677d7c5c75a3e8f8), the locked, offline Debian x86-64 workspace ran all 46 expected targets: **791 passed, 12 failed, 22 ignored** (Cargo exit 101). One nested filtered child result is excluded. No optional fixture reported an early return. All twelve failures match R19 by name: ten OpenSSH PTY cases encountered a group ownership error, and two SSH-agent fixtures failed to obtain a PID. The separate no-default-features app run passed **414, with zero failures and 15 ignored**, across its three targets; do not add these overlapping counts.

The staged upload and download cases exercised cancellation against real loopback OpenSSH before replacing existing files. The integrated run also checked fixed-title inheritance through the importer CLI, whole-grapheme keyboard deletion through session search, and cold literal-search counts against the original matcher. No Linux window was opened. These results do not qualify Windows packaging or a release.
