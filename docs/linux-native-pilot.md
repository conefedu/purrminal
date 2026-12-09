# Linux hosted SSH and X11 pilot

The [workflow](../.github/workflows/linux-native-pilot.yml) runs only after
a change to **that workflow file** is pushed to `dot/named-split-readiness`
in the public `conefedu/purrminal` repository. Ordinary source backups do
not trigger it. It uses a standard Ubuntu 24.04 x64 VM, which GitHub
[provides free for public repositories](https://docs.github.com/en/actions/how-tos/write-workflows/choose-where-workflows-run/choose-the-runner-for-a-job).
It checks out the event commit anonymously, grants no token permissions,
and does not upload artifacts, persist build caches or publish a package.

* **OpenSSH:** both test binaries run unfiltered as the ordinary runner
  user with fresh test keys, loopback servers and private agent sockets.
  The job checks the exit status, named cases, aggregate count and lack of
  optional-dependency skips. The required list includes the 10 PTY and two
  agent cases blocked by the [restricted Linux host](linux-native-check.md).
  Four staged-SFTP regressions are also named: a cancelled transfer must
  preserve existing files, and a transfer with a changing source size must
  be rejected, in both directions. A hosted pass covers these two test
  binaries, not the full workspace.
* **X11:** independently of the SSH result, the job builds and verifies the
  staged development ELF with both pinned GPUI patches. A private Xvfb
  display, Mesa Lavapipe and real PTY children exercise split resizing by
  keyboard and mouse, including child dimensions and input routing. A
  build without this interaction step does not count as GUI evidence.
  This is not a Wayland, IME, hardware GPU, installer or release test.

For parser-only regression checks, run
`python3 tools/linux-ssh-pilot.py --self-test`. Synthetic logs do not attest
to a running SSH server or a displayed window. Consult the **exact commit
and step outcomes** of a completed hosted run before recording a native pass.
