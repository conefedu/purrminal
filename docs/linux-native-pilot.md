# Linux hosted workspace, SSH and X11 pilot

The [workflow](../.github/workflows/linux-native-pilot.yml) runs when a push to
`dot/named-split-readiness` in the public `conefedu/purrminal` repository changes
its own workflow file or the [shared qualification marker](native-qualification.md). Ordinary source backups do
not trigger it. It uses a standard Ubuntu 24.04 x64 VM, which GitHub
[provides free for public repositories](https://docs.github.com/en/actions/how-tos/write-workflows/choose-where-workflows-run/choose-the-runner-for-a-job).
It checks out the event commit anonymously, grants no token permissions,
and does not upload artifacts, persist build caches or publish a package.

* **Stock workspace:** a separate, unfiltered, locked, default-feature
  `cargo test --workspace --no-fail-fast` runs on the checked-out revision,
  without the preview build override. Starting with R24, the normal build
  includes the reviewed GPUI focus-reset change; the separately built
  preview also includes the key-repeat change. The pilot checks the Cargo exit
  code, inventory of binary/integration/doc-test targets from workspace
  metadata, each outer harness summary and absence of optional fixture skip
  messages. Nested tests launched by a test are not counted twice.
  Intentionally ignored cases (e.g. privileged password fixtures and
  timing benchmarks) remain ignored. The job checks for Node and installs
  socat for its virtual serial tests. No raw workspace log is uploaded.
* **OpenSSH:** both test binaries run unfiltered as the ordinary runner
  user with fresh test keys, loopback servers and private agent sockets.
  The job checks the exit status, named cases, aggregate count and lack of
  optional-dependency skips. The required list includes the 10 PTY and two
  agent cases blocked by the [restricted Linux host](linux-native-check.md).
  Four staged-SFTP regressions are also named: a cancelled transfer must
  preserve existing files, and a transfer with a changing source size must
  be rejected, in both directions. Native refusal and recursive directory
  controls are also required. These two dedicated test binaries overlap
  the stock workspace run; do not add their totals.
* **X11:** independently of the SSH result, the job builds and verifies the
  staged development ELF with both pinned GPUI patches. A private Xvfb
  display, Mesa Lavapipe and real PTY children exercise split resizing by
  keyboard and mouse, including child dimensions and input routing. A
  build without this interaction step does not count as GUI evidence.
  A second Xvfb run on the same executable checks Linux Duplicate tab
  (the live shell's directory, not its command or environment), new windows
  via shortcut and palette, the surviving source shell and an unchanged
  session checkpoint. It uses only the fresh-window subset of the broader
  interaction script; a pass does not certify all Settings UI flows.
  These resize/window checks are not IME evidence. The Pinyin gate below
  exercises both binaries separately. Neither covers Wayland, a hardware GPU,
  a system installer or a release package.

For parser-only regression checks, run
`python3 tools/linux-ssh-pilot.py --self-test` and
`python3 tools/linux-workspace-pilot.py --self-test`. Synthetic logs do not attest
to a running SSH server or a displayed window. Consult the **exact commit
and step outcomes** of a completed hosted run before recording a native pass.

## Verified on Ubuntu 24.04 x64

[The native run](https://github.com/conefedu/purrminal/actions/runs/48219622551)
checked [29a33bd](https://github.com/conefedu/purrminal/commit/29a33bd45a344157438212232e91d1f7a60761ec).
All 10 `openssh` and nine `live_sshd` tests passed with their prerequisites
present, including the 12 cases blocked on the restricted Debian host and
four staged SFTP cases. This is a pass for those two test binaries, **not**
a full Ubuntu workspace run. The separate [Debian workspace
results](linux-native-check.md#integrated-r10-candidate) are unchanged.

On the same revision, the runner verified the patched X11 preview's ELF,
build-info and notice digests. With that executable displayed in Xvfb, the
GUI test observed child PTY sizes under keyboard and mouse resizing on both
axes, nested splits, minimum size, pointer release outside the window,
reset, per-tab isolation, stable focus and no leaked input. For example,
keyboard resizing changed the right pane from 56 to 32 columns; dragging
the nested divider changed the two children from 14/14 to 19/9 rows.
Nothing was uploaded. This is not a Wayland, IME or release sign-off.

## R15: full workspace and fresh windows

[The Ubuntu 24.04 x64 run](https://github.com/conefedu/purrminal/actions/runs/48301482042)
on [3ae7fe3](https://github.com/conefedu/purrminal/commit/3ae7fe3d51f0562bfe757b20d136cc2f4f4ffca8)
recorded **765 passed, zero failed and 18 ignored** in the locked,
default-feature stock workspace. The outer Cargo target inventory and
exit status matched; nested child-test output was not counted twice.
Both dedicated OpenSSH targets passed all their required cases:
**10/10** in `openssh` and **14/14** in `live_sshd`, with no missing
prerequisites. These targets overlap the workspace total.

The staged X11 preview passed the executable, build-info and notice
checksums and the keyboard/mouse split-resize and input-routing checks.
A separate private Xvfb display produced all seven fresh-window receipts:
the duplicate opened in the live source shell's current directory without
inheriting its shell-only marker, and closing it left the source running.
Both the shortcut and the palette opened independent default shells;
after each closed, the original shell and its single tab survived. The
explicit launch's saved layout stayed byte-for-byte unchanged.

The runner uploaded no artifacts. This is a result for a software-rendered X11
preview, not Wayland, IME, hardware graphics or public release acceptance.
The [confined Debian run](linux-native-check.md#integrated-r15-candidate)
on the same revision still had twelve SSH fixture failures.

## R23: real Pinyin across split panes

[Attempt 1 on Ubuntu 24.04 x64](https://github.com/conefedu/purrminal/actions/runs/48531944149)
**failed the default-build IME gate** at [`df98bf4`](https://github.com/conefedu/purrminal/commit/df98bf401485a0e495d9b02aaff1de14cd590df5).
The gate ran Fcitx 5 Pinyin on a private Xvfb display for each build, recording 16
snapshots from two separate terminal child PTYs. A pending `你好` produced no
child bytes before or during the focus transfer. Pressing Space afterwards gave
these results:

| Focus transfer | Default build: newly focused child | Preview with pinned GPUI patches: newly focused child |
|---|---|---|
| Mouse, left to right | `你好` (`e4bda0e5a5bd`) | Space (`20`) |
| Keyboard, right to left | `你好` (`e4bda0e5a5bd`) | Space (`20`) |

Fresh normal commits (`你好`, `中国`), Escape cancellation and plain input were
also checked. The stock workspace passed 827 tests with no failures and 24
ignored (the nested child is not counted twice); the preceding OpenSSH and X11
checks also passed. Nothing was uploaded. A passing preview does not qualify
the default build, Wayland, another input method or another platform.

## R24: installed default and preview Pinyin

[Ubuntu 24.04 x64, attempt 1](https://github.com/conefedu/purrminal/actions/runs/48552530874)
passed on [`e8d27bf`](https://github.com/conefedu/purrminal/commit/e8d27bfc6e4efea0032aa2a1817d8c39eb911ec6).
With Fcitx 5 Pinyin on X11, both builds cancelled a held `你好` at both
focus changes. Each recorded 16 ordered snapshots from two separate PTY
children. In the table, the bytes are **increments** after Space, not the
children's cumulative buffers. No bytes arrived during the focus transfer.

| Executable from this commit | Mouse, left to right | Keyboard, right to left |
|---|---|---|
| Ordinary dev-profile `cargo install --path . --locked --offline --debug`, default features, vendored GPUI focus fix | Right: `20`; left unchanged | Left: `20`; right unchanged |
| Separately staged dev preview, GPUI focus and key-repeat fixes | Right: `20`; left unchanged | Left: `20`; right unchanged |

The installed binary's SHA-256 was
`2c95676b944dd5f087cd91282425d3bf33583d8751a2cdf81ab1612b53012cc5`;
the preview's was
`14b6cd5194c655a2df29f425cec0285b5d2d24cd3f2150af204eb7939b0088c8`.
Fresh `你好` and `中国` commits, Escape cancellation and plain input also
passed. The default workspace recorded 827 passed, 0 failed and 24 ignored.
The dedicated real OpenSSH suites passed 10/10 and 15/15 (already in that
workspace total); the separate preview checks for split resizing, input
routing, Duplicate tab and fresh windows also passed. No artifacts were
uploaded. This closes the R23 failure for this installed **X11, Fcitx 5
Pinyin, dev-profile** combination, not for an optimized release build,
Wayland, other IMEs, Windows or macOS.
