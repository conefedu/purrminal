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
