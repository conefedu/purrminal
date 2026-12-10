# GPUI 0.2.2 in normal builds

`patches/gpui-0.2.2/` is the complete [crates.io GPUI 0.2.2 source
archive](https://static.crates.io/crates/gpui/gpui-0.2.2.crate), modified
by [the X11 focus patch](gpui-0.2.2-x11-focus.patch) and a one-line change
notice in each of the four modified files. Cargo resolves it
through the root `[patch.crates-io]` in ordinary locked builds; no bootstrap,
registry cache edit, fork, or build-time download of this source is needed.

- Upstream archive SHA-256: `979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`.
- Focus patch SHA-256: `7d287571c095844b5cd620a7e81eebb24368890e997684e2137783bbeeeb546d`.
- Final source inventory SHA-256: `e9506a1df1014081c41e2bcc7eca534160b461d4c8c3edf815bb918f44648643`.
- Origin: [Zed GPUI](https://github.com/zed-industries/zed/tree/69e2130295c2649963eb639fc70b4f2ee8ea1624/crates/gpui).
  The published crate records that revision with `dirty: true`; the archive,
  not a fresh checkout of that commit, is the authoritative input.
- License: [upstream Apache-2.0 text](gpui-0.2.2/LICENSE-APACHE), unmodified.
  All 183 upstream files are present, including original notices, manifests,
  resources and examples. No archive member is omitted. File-specific notices
  still apply:
  - The example [Dragon clip art](https://commons.wikimedia.org/wiki/File:Dragon_clip_art.svg)
    by Ebaychatter0 is [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/).
    Purrminal preserves GPUI's copy unchanged; it is not an application asset.
  - The [X11 clipboard source](gpui-0.2.2/src/platform/linux/x11/clipboard.rs)
    credits Zed Industries and the Arboard contributors. The [macOS display
    link source](gpui-0.2.2/src/platform/mac/display_link.rs) retains the
    original [display-link MIT notice reference](https://github.com/BrainiumLLC/display-link/blob/master/LICENSE-MIT).

Purrminal modifies exactly `src/platform.rs`, `src/window.rs`,
`src/platform/linux/x11/window.rs` and `src/platform/linux/x11/client.rs`.
When a GPUI window changes its logical focus, its X11 backend resets the
focused window's compose/XIM state so a new pane cannot inherit an old XIM
composition. The platform hook is empty for other backends. The separate
[detectable-repeat patch](gpui-0.2.2-x11-detectable-repeat.patch) is **not**
part of this default source.

To audit a checkout, obtain the upstream archive above (or use Cargo's cached
`gpui-0.2.2.crate`). Run from the repository root with Python 3 and GNU patch:

```sh
python3 tools/check-gpui-source.py --archive /path/to/gpui-0.2.2.crate
```

The checker verifies the archive and patch hashes before replaying the patch
with zero fuzz in a temporary directory. It then prepends the same Purrminal
change notice to the four changed files (Apache-2.0 §4(b)). It compares all files,
including binary resources and dotfiles, with the checked-in tree and rejects
extra, changed, missing, executable or symlinked entries. The inventory digest
hashes sorted UTF-8 file paths, each followed by NUL and the raw 32-byte SHA-256
of its contents. To reproduce the
tree independently, add `--write-new /path/that/does/not/exist`. Neither
operation edits the registry or the existing vendored tree.
