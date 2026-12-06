# Purrminal interaction audit — main @ 6c900b4

Audited 2026-12-06 by the interaction lane. The app was built (`cargo build --locked`)
and run under Xvfb with Mesa lavapipe (`tools/screenshot.sh`). Baseline
`cargo test --locked --workspace`: all green (≈257 passed, 4 ignored).

Screenshots of the audited build:
`/workspace/shots/purrminal-interaction/audit/split-panes.png`,
`/workspace/shots/purrminal-interaction/audit/settings.png`.

## What main can do today

| Area | Works today | Notes |
|---|---|---|
| Window & chrome | VECTOR chrome: tab bar, Deck / + / Open profile / ⚙ toolbar, status footer (tab n/m, pane n/m, bell cue) | Flat colors, no motion anywhere (zero `with_animation` uses). Hover = background swap only; no press or focus-ring states. |
| Terminal core | alacritty_terminal grid, truecolor, wide glyphs, IME preedit, mouse reporting (SGR), alt-screen wheel → arrows, scrollback with wheel accumulator | Wheel scroll jumps whole lines; no smooth/kinetic scrolling. |
| Cursor | Block / beam / underline, hollow when unfocused | `appearance.cursor_blink` is exposed in Settings but **never rendered** (cursor never blinks). No cursor motion. |
| Selection & copy | Drag / double (semantic) / triple (line) select, copy-on-select on Linux, Ctrl-Shift-C | No visual confirmation that anything was copied. |
| Paste | Bracketed paste encoding; multi-line paste confirmation overlay (Esc / Ctrl-Enter) | Confirmation replaces the whole pane area; no preview of line count. |
| Find | Ctrl-Shift-F literal, case-insensitive, current hit highlighted, wraps, Enter / Shift-Enter | Only the current hit is highlighted; no match count; no regex / case toggles. |
| Links | — | No URL or file-path detection; nothing clickable. |
| Context menu | — | Right-click only focuses the pane. |
| Tabs | Click to select, × close, overflow scroll, Alt-1..0, next/prev, move left/right by key, Top/Bottom/Left/Right placement, OSC titles, rename via Deck | No drag reorder, no tear-off, no pinning, no middle-click close, no inline rename, no background activity indicator, bell cue only for the visible pane, no open/close/slide animation. |
| Split panes | Split right/bottom, nested tree, drag divider, double-click divider resets, Ctrl-Alt-arrows navigation, next/prev, maximize (zoom), swap via Deck | No broadcast input (Tabby `pane-focus-all`), no visual zoom indicator, no focus transition. |
| Command palette | "Deck" (Ctrl-Shift-P): 12 fixed actions, substring + alias scoring, Open sessions scope, rename, swap | Not fuzzy; no profiles, themes or recent hosts; plain Enter does nothing (Ctrl-Enter required); no animation. |
| Profiles | Open-profile chooser with search, groups, split placement, offline plan preview (F2) | Recent hosts are not remembered. |
| Settings UI | Ctrl-, : Appearance / Terminal / Color scheme / Profiles / Hotkeys / Problems / Language, Save changes | No motion / accessibility section (reduced motion). |
| Quake mode | — | `toggle-window` (Ctrl-Space) exists in the keymap data but has no action; GPUI 0.2 has no global hotkey API. |
| i18n | zh-CN / en for UI strings | |

## Gaps this lane owns (priority order)

1. **Command palette** — fuzzy (subsequence, word-boundary bonus, highlight ranges) over all
   actions, profiles, color schemes and recent hosts; Enter executes; animated open/close.
2. **Tabs** — drag reorder with drop indicator, pin/unpin, middle-click close, inline rename
   (double-click), background activity + bell dots, slide-in animation; tear-off later.
3. **Panes** — broadcast input to every pane in the tab with a visible banner; zoom badge.
4. **Terminal UX** — clickable URLs / file paths (Ctrl-click, hover underline), copy toast,
   right-click context menu, real cursor blink (+ smooth fade), all-match find highlights
   with count, smooth scrolling.
5. **Motion system** — spring + easing helpers, a single reduced-motion switch that
   collapses every animation to an instant state change.
6. **Quake dropdown** and settings page additions if time permits.

## Constraints noted

- Workspace state machine (`src/workspace.rs`, 2.4k lines) guards many races (stale clicks,
  overlays owning focus, IME). New overlays must follow the same "dismiss on dispatch,
  restore focus via `focus_active`" pattern.
- Design tokens are being built in `lane/design`; this lane keeps colors in one local
  module so they can be swapped for the design components once they land.
