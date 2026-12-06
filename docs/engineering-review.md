# Tabby-GPUI engineering review: first measured pass

Baseline: offline-profile-preview commit `531bf1e440d91b9f76540a95f5c6165762d61735`.
Measure the same workload and verify behavior before replacing a component. A
faster operation is not a faster application; fewer physical lines are not a
reason to remove a feature, test, or platform path.

## Decisions and changes

- **Terminal Find:** cache one compiled literal for the lifetime of the open
  find bar. Replace on committed-query change and free on close. The grid is
  still searched on every navigation or refresh, so new output, wraparound,
  concealment, and the selected pane keep the existing semantics. Compilation
  no longer holds the grid lock. Nothing is cached across panes.
- **Pane and tab identity:** edit a surviving tab instead of closing and
  rebuilding the tab list when one pane exits. Stable IDs, tab order, active
  tab, and the remaining pane's session stay intact. Use stable identity, not
  a display index, for tab-strip clicks.
- **Settings admission:** parse TOML once and validate the original version
  before migration. Absent/version-zero legacy files still migrate. Invalid
  and future versions block saving rather than being silently normalized and
  overwritten. Verification compares original file bytes.

## What to fix next

| Area | Evidence or open question | Acceptance gate |
| --- | --- | --- |
| PTY input backpressure | In a native two-pane Linux fixture, an unrelated pane’s key arrived about 30 ms with a reading peer, versus 720/1,477 ms when the other child paused reads for 0.8/1.6 s. The caller writes synchronously. | Add one bounded, ordered input lane per session. Repeat with two isolated raw children, verify exact accepted bytes, no silent drops, and close/cancel while a writer is blocked. |
| Rendering and output bursts | Painting holds the terminal lock across shaping/drawing; wakeups queue per output read. Dense row batching re-counts text. | Measure grid-lock hold time, p95 input latency, dropped frames and memory during sustained input/output. Separate immutable render data from GPUI work, and coalesce only repaint notifications, never data or lifecycle events. |
| Full-history search | A missing query must scan the retained grid; reusing the compiled literal does not reduce scan cost. | Profile 1k/10k/capped histories, found/missing, wide cells, concealment, changes and resize. Do not cache positions without a validated generation. |
| Config durability and identity | Review uncovered further candidates: atomic first-save no-clobber, temporary-file permissions, mixed legacy IDs, imported numeric extremes and live-vs-restart font ranges. | Confirm red fixtures individually, then test byte preservation, permissions, legacy migration plus exact selected profile. No real user config. |
| Desktop input and layout | A stock X11 test observed a held picker opener toggle closed. It does not establish behavior on Windows, Wayland, or macOS. | Test actual key release/repeat and native IME commit/cancel/focus transfer per backend. Test ConPTY byte/resize behavior on Windows. |
| Duplicate UI code | Most existing layout and event paths implement different focus, placement, and text-entry contracts. | Share field rendering and pane-cell visuals first. Prove layout, cursor anchors, accessibility and isolation. Do not flatten distinct events into a generic overlay just to reduce line count. |

## Clean-sheet recommendation

Keep GPUI, Alacritty's terminal engine, and existing local/SSH/serial/Telnet
adapters. Extract a headless workspace state machine with typed stable IDs and
separate presentation positions. Keep launch, terminal writes, clipboard,
focus, and config save behind explicit, separately tested effects, revalidating
session identity and configuration immediately before committing. Keep
offline preview purely descriptive. Do not promise original Tabby plugin
compatibility from the current Rust implementation.

Migrate one workflow at a time from the backed-up app: instrument the current
product, move pure state transitions, then isolate session I/O and painting.
Replace the desktop UI or split out a daemon only if reproducible measurements
or a concrete lifecycle requirement justify it. Keep rollback commits and
feature-parity gates per platform. Native Linux acceptance is not a Windows or
macOS result.

## Reproduction and accounting

Run `cargo test --locked -p purrminal --bin purrminal compare_find_navigation_cpu -- --ignored --nocapture`.
This is CPU time for repeated Find operations on a warmed, synthetic grid, not
a measurement of keyboard-to-display latency. The benchmark alternates arm
order over seven trials and reports median time. The old arm compiles the same
literal for every operation. On the first optimized Linux run:

| Workload | Recompile on every lookup | Reuse compiled query |
| --- | ---: | ---: |
| Existing match near the current viewport | 72.099 µs | 0.676 µs (about 107×) |
| Missing match, 10,000 rows of synthetic history | 17.77 ms | 18.69 ms (no speedup shown) |

Before this pass, 70 tracked Rust files totaled 20,783 physical lines, including
tests and comments. After the first pass they total 20,991, including the new
tests and benchmark. The tab-list update removes a reconstruction path rather
than moving that code. The repository-wide line count has not been halved, and
the first result does not establish 100× across the application.

Use the native Find fixture with the same window size and real Fcitx mode before
and after. For config, exercise malformed, enormous future, absent, zero, and
current versions. Run `tools/check-tab-strip-stale-click.sh` for the tab-strip regression. Hold
a pointer press on one local tab while an earlier one exits. Release only
after its neighbor occupies the original coordinates. Before the fix, the
neighbor could be selected or closed; the same fixture now preserves it.

### Render lock follow-up

The renderer takes an owned viewport snapshot under the grid lock, then releases
the lock before GPUI shapes glyphs or paints. Text runs also maintain their
Unicode scalar count incrementally; combining marks and wide-cell run boundaries
retain the existing visual behavior. The new snapshot unit test compares wide
and combining cells and keeps cursor state stable after later parser changes.
Use the native Find and pane-swap fixtures to verify display and input behavior.
This does not change the synchronous PTY writer or establish a speedup for the
whole application.

A separate Linux fixture reproduced close-to-input delay even without a paste:
about 216 ms to the next key in the other pane, versus about 1.50 s when a
96 KiB paste was already blocked in the closing pane. A Linux local-only
asynchronous writer must therefore verify input admission, cancelable I/O and
child reaping independently. Do not infer compatibility from an isolated driver
spike or apply Linux teardown behavior to ConPTY.

### Linux local PTY input and teardown follow-up

On Linux, each local session admits complete input items into one FIFO, bounded
to 1 MiB and 2,048 items including work in flight. A single nonblocking PTY I/O
worker owns the master read/write descriptor. Resize uses the existing master
handle. A separate child owner handles termination and reaping after close;
the pane does not wait for it. While the app is still running, a natural exit
continues to drain terminal output. Other platforms and remote transports
retain their existing backend.

An accepted item is queued, not promised delivered. Full or oversized input is
refused as a whole. A pane-local notice doesn't alter the terminal geometry.
If input stops after admission, a read-only pane explains that delivery may
have been partial. A user closing a session cancels undelivered input rather
than replaying it into another pane. Configured close/keep behavior still
applies to ordinary EOF with no undelivered input.

On a matched Linux/X11 baseline and candidate run, a 96 KiB paste into a pane
that withheld reads raised the other pane's key delay to 1,333 ms before the
change and 21 ms after. Once reading resumed, the complete ordered left payload
and following byte matched exactly. Closing with a pending paste took 1,564 ms
to the next right key before versus 14 ms after. With no paste, the matched close
case went from 207 ms to 27 ms. The close tests independently confirmed the
direct child was reaped and that a new pane did not receive old input. These are
controlled local fixture values, not cross-device or whole-app guarantees.

Run `tools/check-local-pty-backpressure.sh` on an isolated Linux/X11 display
with the built application. Use `AUDIT_EXPECT=red` for the predecessor and
`AUDIT_EXPECT=green` for this implementation. Reports separate unrelated key
latency, last-paste delivery, and child cleanup.

The optional `tools/check-local-pty-lifecycle.sh` also tests last-window
shutdown, a synthetic helper retaining the slave, and the paste limit. Select
`last-close`, `retained-slave`, or `oversize` with
`PURRMINAL_PTY_LIFECYCLE_CASE`. The matching Linux candidate reaped its direct
child on last-window shutdown; the retained-slave case observed the precise
I/O worker disappear even while the separate helper still owned the slave.
The oversize fixture delivered exactly 1 MiB, refused 1 MiB plus one byte
without forwarding any of it, and accepted a fresh key afterward.

### Settings publication follow-up

First-run Save and a CLI import without `--force` publish only into an absent
destination. Publication itself refuses to overwrite a file that another editor
created after staging began. Normal saves of loaded settings still compare the
existing bytes just before replacement under the shared Tabby writer lock.
Explicit `--force` continues to replace via the platform's existing rename
operation. This is not a compare-and-swap for existing files against editors
that ignore the lock.

Settings are staged in a fresh same-directory temporary file and synced before
publication. On Unix, the resulting config is owner-private even if the usual
umask would allow group or other readers. No claim is made about preserving
Windows ACLs or about parent-directory durability after power loss. Tests cover
an ordinary late-created file, cleanup after refusal, first and repeated saves,
and relative-path import with and without force.

### Numeric settings use one runtime policy

Font controls, startup, live updates, and keyboard zoom now use the same
4–128 point range. Supported fractional sizes are retained, and non-finite
sizes fall back to the default font size. Temporary zoom is not a saved font
edit: an unrelated setting leaves zoom in place, and Reset Zoom restores the
configured effective size.

The scrollback control and new sessions share a 0–1,000,000 line range; zero
disables history. Stepping clamps the starting value before signed arithmetic.
Saving an unrelated setting does not normalize the stored font or history
value on disk. The history limit is applied when opening a terminal, not by
truncating already-open scrollback.

In the matched Linux/X11 fixture, entering 49 from 48 left the old live terminal
at 10 rows × 43 columns and resized it to 10 × 42 only after restart. The new
build reaches 10 × 42 both live and after restart, with the full kernel-reported
PTY geometry equal. Run `tools/check-settings-numeric.sh` on Linux/X11; set
`PURRMINAL_NUMERIC_HISTORY=1` on the new build to also exercise extreme history
input, temporary zoom preservation, and Reset Zoom. These checks do not
require growing a large scrollback buffer.
