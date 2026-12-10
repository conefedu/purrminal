# Purrminal design system

Purrminal's interface language is **industrial precision**: crisp geometry, thin
rule lines, 45° corner cuts, small data labels, one restrained accent and a
strong type hierarchy. It frames the terminal; it never competes with it.
Everything here is original to Purrminal. Do not import assets, logos, names
or layouts from games or other products.

Code lives in `src/design/`:

| Module | Contents |
| --- | --- |
| `tokens.rs` | Themes, color roles, spacing, radii, cuts, elevation, type scale, motion durations, easings, springs, contrast helpers |
| `components.rs` | GPUI builders: chamfer, panel, button, kbd/keys, badge, tab chip, tooltip, toast, input frame, caret, list row, section header, slash, status segment, readout, toggle, meter, brackets, focus ring |
| `mark.rs` | The geometric cat-head mark (glyph, static, animated hero) |
| `gallery.rs` | The component gallery view |
| `mod.rs` | `tk()`, `theme()`, `set_theme()`, `init_from_env()` |

Workspace surfaces built on it: `src/workspace_welcome.rs` (Home), the tab strip,
the brand/Home button and the status bar in `src/workspace.rs`.

## Principles

1. **Terminal first.** Chrome is quiet; the pane is the brightest thing on screen.
   Terminal colors always come from the profile's color scheme.
2. **One accent.** `accent` marks the active tab, focus, the primary action and
   the current selection. Nothing else. `signal` is a second, rarer data color
   (scan line, highlights), never a button.
3. **Geometry over decoration.** Shapes are rectangles with chamfers, hairlines
   and brackets. No gradients, no glow, no rounded pills.
4. **Labels are data.** Small mono caps for indices, codes and units
   (`TAB 02 / 03`, `GR-01`, `SSH 22`). Sentence case for anything a person reads
   as prose.
5. **Motion explains state.** Short, decisive transitions; ambient loops only
   on Home and the gallery, never behind a working terminal.

## Themes

| Theme | Code | Character | Accent | Signal | Paired terminal scheme |
| --- | --- | --- | --- | --- | --- |
| Graphite (default dark) | GR-01 | graphite, cold teal | `#5EE6D0` | `#F2C14E` | Tabby Default |
| Vellum (light) | VL-02 | warm paper, ink rules | `#0F7F72` | `#C2410C` | Tomorrow |
| Ember (signature) | EM-03 | near-black, hazard amber | `#FF9A2E` | `#E8E2D6` | Tabby Default |
| Halcyon (signature) | HC-04 | night blue, ice cyan, magenta trace | `#7FD7FF` | `#FF6FD1` | Tabby Default |

Pick at startup with `PURRMINAL_UI_THEME=graphite|vellum|ember|halcyon`. Switch
at runtime from the status-bar theme chip, the Home theme cards, or the
gallery (`T`). After `set_theme`, call `cx.refresh_windows()`.

**Coexisting with terminal schemes.** The UI theme and the terminal scheme are
independent. The UI theme never recolors terminal output; the paired scheme is
only a suggestion shown in docs. A light UI theme with a dark terminal is valid
and looks intentional because panes are framed by `line` rules.

### Color roles

| Role | Use |
| --- | --- |
| `canvas` | Window backdrop, Home background |
| `chrome` | Tab bar, status bar, rails, gallery header |
| `surface` | Default panels, settings body, side columns |
| `raised` | Cards, active tab, popovers, tooltips, toasts |
| `sunken` | Inputs, wells, keycaps, plots |
| `hover` / `pressed` | Interaction washes |
| `line` / `line_strong` | Hairline rules / emphasized rules and resting outlines |
| `text` / `text_muted` / `text_faint` | Primary / secondary / data captions and disabled |
| `accent` / `accent_wash` / `on_accent` | Active and focus / selected backgrounds / text on solid accent |
| `signal` | Secondary data highlight |
| `success` `warning` `danger` `info` | Status tones (badges, toasts, status chips) |
| `scrim` | Shadow and modal backdrop color |

Contrast is enforced by `tokens::tests::text_roles_meet_contrast_on_every_surface`
for every theme on `chrome`, `surface`, `raised` and `sunken`:
`text` ≥ 7:1, `text_muted` ≥ 4.5:1, `text_faint` and `accent` ≥ 3:1, and
`on_accent` on `accent` ≥ 4.5:1. Add a theme only if it passes.

## Spacing, radii, cuts

- Spacing scale `SPACE` (px): `0 2 4 6 8 12 16 20 24 32 48` (`S0`..`S10`). Bars
  use 10px insets; panels 12–24px padding; section gaps 18–28px.
- Radii (`radius::`): `NONE 0`, `XS 1`, `SM 2`, `MD 4`. Only keycaps and tiny
  controls use a radius. Everything else is square or chamfered.
- Cuts (`cut::`): `XS 3`, `SM 5`, `MD 8`, `LG 14`, `XL 22`. Shapes (`Cuts`):
  - `Cuts::diagonal(v)`: top-left + bottom-right, the default "data plate"
    (buttons, cards, inputs, toasts).
  - `Cuts::tab(v)`: top-right only (tab chips, badges, monograms, swatches).
  - `Cuts::all(v)`: all four (hero frames, special emphasis).
  Scale the cut with the element: small controls `XS`–`SM`, cards `MD`, hero `LG`+.

**How chamfers render.** GPUI fills rectangles, so `chamfer(cuts, backdrop,
stroke, hover_stroke)` is a canvas layered on top that masks each corner with
the `backdrop` color and strokes the angled outline. Rules:

- Always pass the color of the surface *behind* the element as `backdrop`
  (`Button::on(color)` for buttons). A wrong backdrop shows as light or dark
  corner triangles.
- The chamfer must paint after the element's children. `panel()` returns a
  `Panel` that appends it last automatically; when composing by hand, add
  `chamfer(...)` as the last child.
- Hover outlines work by reading the pointer position at paint time; the host
  element must declare a `.hover(...)` style so GPUI repaints on enter/leave.

## Elevation

| Level | Shadow | Border | Use |
| --- | --- | --- | --- |
| `FLAT` | none | `line` | Bars, panes, inline panels |
| `RAISED` | 18% / 6px blur / y2 | `line` | Cards, lists |
| `OVERLAY` | 32% / 18px / y6 | `line_strong` | Tooltips, toasts, popovers |
| `MODAL` | 45% / 36px / y12 | `line_strong` | Sheets above a scrim |

Shadows use `scrim`. Prefer a stronger border over a bigger shadow.

## Type

UI face: Noto Sans CJK SC (covers Chinese). Data face: DejaVu Sans Mono.

| Style | Size / line | Weight | Face | Case | Use |
| --- | --- | --- | --- | --- | --- |
| `DISPLAY` | 44 / 48 | 300 | UI | caps | Home wordmark only |
| `HEADING` | 22 / 28 | 600 | UI | sentence | Page headings |
| `TITLE` | 15 / 22 | 600 | UI | sentence | Panel and dialog titles |
| `BODY` | 13 / 20 | 400 | UI | sentence | Default text and controls |
| `SMALL` | 12 / 18 | 400 | UI | sentence | Secondary detail |
| `LABEL` | 11 / 16 | 600 | UI | caps | Section titles |
| `MICRO` | 10 / 14 | 500 | mono | caps | Indices, codes, units, status segments |

Apply with `text_style(div(), typ::BODY)`; uppercase with `caps()` (author
strings in sentence case so translations stay natural). Never put prose in
`MICRO`.

## Motion

| Token | Duration | Use |
| --- | --- | --- |
| `motion::INSTANT` | 80ms | Press feedback, color swaps |
| `motion::FAST` | 140ms | Hover and small state changes |
| `motion::BASE` | 220ms | Panels entering, focus settle |
| `motion::SLOW` | 380ms | Toasts, sheets, Home intro |
| `motion::AMBIENT` | 2.4s+ | Scan line, caret blink (Home/gallery only) |

Easings (`easing::`): `standard` (0.2,0,0,1) for on-screen changes, `enter`
(0.05,0.7,0.1,1) for arrivals, `exit` (0.3,0,0.8,0.15) for departures,
`mechanical` (0.6,0,0.2,1) for data readouts, `pulse` for loops.

Springs (`Spring`): `SNAPPY` (420/32, no visible overshoot) for focus rings,
toggles and indicators; `GENTLE` (180/24) for panels; `PLAYFUL` (260/14,
visible overshoot) at most once per screen.

**GPUI caveat:** `Animation::with_easing` asserts the eased value stays within
0..=1 (debug builds panic). Spring curves overshoot, so animate linearly and
apply `Spring::easing()(t)` inside the animator closure, as `focus_ring` and
`toggle` do. Animations restart whenever their element reappears, which is
how the focus ring replays on every focus.

Keep ambient motion off working surfaces: a repeating animation requests a
frame every vsync.

### Reduced motion / 减少动态效果

Turn on **Settings → Appearance → Reduce motion** for a steady cursor and
instant transitions in the current workspace; save settings to keep the choice.
A neighboring open window retains its own live preference. Focus outlines,
connection state, localized toasts and their normal dismissal delay still work.
The Home/gallery mark stops scanning/blinking, controls settle immediately,
and terminal cursor glide and smooth scrolling are disabled.

With the switch off, the GUI uses its launch preference: set
`PURRMINAL_REDUCE_MOTION=1` for reduced motion or `0` to explicitly allow full
motion. Without a recognized override, Linux desktops identifying as GNOME
use the startup `org.gnome.desktop.interface enable-animations` value if
`/usr/bin/gsettings` is available; unsupported, missing, or timed-out desktop
checks fall back to full motion. Restart the app to pick up environment or
desktop changes. Native Windows/macOS accessibility preferences are not queried.

在「设置 → 外观 → 减少动态效果」中开启后，当前窗口的光标保持常亮，焦点框与提示仍可见；
其他已打开的窗口不受影响。关闭此开关时，应用沿用启动时的环境或受支持的 GNOME 偏好。
例如，`PURRMINAL_REDUCE_MOTION=1` 可在启动时启用减少动效。

## Components

All builders read `tk()` at render time.

- **`panel(cuts, fill, backdrop, elevation)`**: chamfered container (`Panel`,
  supports `Styled` + `ParentElement`).
- **`button(id, label, kind)`** → `Button` with `.size()`, `.on(backdrop)`,
  `.shortcut()`, `.leading(glyph)`, `.focused(bool, motion)`, `.disabled(bool)`,
  then `.build()` (a `Stateful<Div>` for `.on_click`, `.track_focus`,
  `.tooltip`). Kinds: `Primary` (solid accent, one per view), `Secondary`
  (raised + outline, accent outline on hover), `Ghost` (toolbar actions),
  `Danger`. Sizes: `Small` 22px, `Medium` 28px, `Large` 36px. States: hover
  wash, press wash, 42% opacity disabled, animated focus brackets.
- **`focus_ring(id, motion)`**: corner brackets that spring from 8px to 3px outside the
  host. Render only while focused; host must be `relative()`.
- **`tab_chip(...)`**: index tag, title, pane count, close; active tab is raised
  with a 2px accent rule and a cut outer corner.
- **`badge(text, tone)` / `badge_on(..., backdrop)`**: mono caps, tone dot, tone wash.
- **`kbd(key)` / `keys("Ctrl+Shift+T")`**: keycaps for shortcuts.
- **`tooltip(title, shortcut)`**: pass to `.tooltip(...)`; `tooltip_card` for
  static use.
- **`toast(id, tone, motion, title, body, lifetime)`**: tone strip, caps tone label,
  countdown rule; slides in with `enter`. Stack bottom-right, newest last,
  max 3.
- **`input_frame(id, label, content, focused, invalid, motion)`**: sunken field with a
  caps label; accent outline and focus ring when focused, `danger` outline when
  invalid. Put error text below in `SMALL` `danger`.
- **`list_row(id, glyph, title, subtitle, meta, selected)`**: 42px rows with a
  monogram plate; selection = `accent_wash` + 2px accent edge.
- **`section_header(index, title, meta)`**: `01  TITLE ──────── META ▬`.
- **`status_segment(key, value, tone)`**, **`slash(color, h)`**,
  **`readout(key, value)`**: status bar and data plates.
- **`toggle(id, on, motion)`**, **`meter(fraction, segments, tone)`**, **`caret(id, motion)`**,
  **`brackets(color, arm, weight)`**.

## The mark

An original geometric cat head (`mark.rs`): a ten-point silhouette with two
chamfered ears and a cut chin, inner-ear chevrons, a `>` prompt for the left eye
and a block cursor for the right. Sizes: `glyph(18)` in the tab bar (no ear
detail), 32–64px static, `hero(id, 110–150, motion)` with a slow scan line in `signal`
and a blinking cursor. Always single color (`accent`, or `text` on accent fills)
with an optional 7% wash. Do not add whiskers, mouths, gradients or tilt.

## Surfaces

- **Tab bar** (36px, `chrome`): Home button with the mark, tab strip, Deck,
  new tab, Open profile, settings gear at the far right (layout relied on by
  `tools/check-tab-strip.sh`).
- **Status bar** (24px, `chrome`): flush-left `VECTOR` mode plate with a cut
  trailing edge, tab position, warning/bell chips in `warning` wash, pane
  position, and a clickable UI theme chip (≥720px).
- **Home** (Ctrl+Shift+H, the tab-bar mark, or `PURRMINAL_HOME=1`): blueprint
  grid, hero mark and wordmark, six action cards with shortcuts, profiles list,
  live system readouts and theme cards. The sidebar's **Preview profiles** rows open a
  read-only connection plan, not a command or connection. Use **Back to profiles → Open
  selected** to launch, or use the **Open profile** card directly. Duplicate IDs are
  not actionable, including duplicates outside the first five rows. With Settings enabled,
  **Preview Tabby YAML** focuses **Choose YAML** without reading a file, changing settings,
  or starting a connection. The dialog opens only on a second, explicit action.
  Esc returns to the session; plain typing
  is not sent to the hidden terminal while Home is open. Any action closes it.
- **Component gallery** (Ctrl+Shift+G, the Home card, or
  `PURRMINAL_GALLERY=1`): every token and component in the current theme.
  Keys: Esc close, T next theme, Tab/Shift-Tab focus, Space/Enter activate,
  ↑/↓ list selection.

## Adding UI

1. Use roles from `tk().c`, never raw hex. If a role is missing, add it to
   `Colors` for all four themes and extend the contrast test.
2. Use the type styles and spacing scale; no ad-hoc sizes.
3. Interactive elements need hover, press, focus and disabled states.
4. Translate strings at the render boundary (`self.tr(...)`, `src/i18n.rs`).
5. Check it in all four themes in the gallery and capture screenshots with
   `tools/design-shots.sh OUT graphite vellum ember halcyon`.

## Migration status

Theme-aware today: tab bar, tab strip, side tab rails, status bar, Home,
gallery, command deck, profile picker and preview, find bar, paste
confirmation, terminal notices and the settings view. The only remaining
literal colors are the settings profile-type tints (SSH/serial/telnet/local
plates), which should become tone washes when that list is redesigned, and
the terminal palette itself, which belongs to color schemes by design.
