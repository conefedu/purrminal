# Linux ELF recipient preflight (static, x86-64)

Can the **declared system libraries** on one recipient provide the names and
version nodes required by this particular ELF? Run this static check inside
the proposed minimum Debian or Ubuntu x86-64 image with its runtime packages
already installed. Select the image and its package manifest independently.
Nothing here designates an officially supported release or distro minimum.

Obtain the ordinary optimized Purrminal ELF, its SHA-256, and the full source
commit from the trusted build receipt, independently of the file you are
checking. That receipt must establish the normal release profile and provenance;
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
