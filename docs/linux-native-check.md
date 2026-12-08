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
