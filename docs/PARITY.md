# Tabby → Purrminal feature parity / 功能对照清单

Reference: [Eugeny/tabby](https://github.com/Eugeny/tabby) @ `4f0654d` (2026-12-02, MIT).
Tabby is an Electron + Angular app split into plugins (`tabby-core`, `tabby-terminal`,
`tabby-local`, `tabby-ssh`, `tabby-serial`, `tabby-telnet`, `tabby-settings`,
`tabby-plugin-manager`, `tabby-electron`, `tabby-linkifier`, `tabby-community-color-schemes`, …).
Purrminal is a from-scratch Rust rewrite using GPUI (Zed's UI framework),
`alacritty_terminal` for emulation and `portable-pty` for local shells.

Priority / 优先级: **P0** = MVP, **P1** = next, **P2** = later, **P3** = maybe never.
Status / 状态: ✅ done · 🟡 partial · ⬜ not started

## Architecture mapping / 架构对照

| Tabby (TS) | Purrminal (Rust) |
|---|---|
| `tabby-core` AppService / TabsService, `BaseTabComponent` | `src/tabs.rs` (`TabModel`), `src/workspace.rs` |
| `SplitTabComponent` (recursive split tree) | `src/panes.rs` (`PaneTree`) |
| `tabby-terminal` xterm.js frontend | `alacritty_terminal::Term` + `src/terminal_view.rs` (GPUI element) |
| `tabby-local` node-pty session | `src/pty.rs` (`portable-pty`) |
| `tabby-ssh` | Native `russh` sessions via `crates/purrminal-ssh`; saved profiles can be selected in the workspace |
| `ConfigService` (YAML, platform defaults) | `src/config.rs` (TOML, `~/.config/purrminal/config.toml`) |
| `HotkeysService` (`Ctrl-Shift-T` strings) | `src/keymap.rs` (same string syntax, Linux defaults ported) |
| `ProfilesService` | `src/config.rs` `Profile` |
| Color schemes (`colorSchemes.ts`, community schemes) | `src/theme.rs` |

## Checklist

### Core / 核心
| Feature | Pri | Status |
|---|---|---|
| Window, dark theme close to Tabby default | P0 | |
| Tab bar: new / close / switch / Alt-1..9 / next/prev | P0 | |
| Tab title from OSC title (dynamic title) | P0 | |
| Rename tab (Ctrl-Shift-R) | P1 | |
| Reopen closed tab (Ctrl-Shift-Z) | P2 | |
| Move tab left/right, drag-reorder tabs | P2 | |
| Split panes right/bottom (Ctrl-Shift-S / Ctrl-Shift-D) | P1 | |
| Pane navigation (Ctrl-Alt-Arrows), maximize pane, resize panes | P1 | |
| Tab recovery on restart | P2 | |
| Command palette (Ctrl-Shift-P), profile selector (Ctrl-Shift-E) | P2 | |
| Quake / dock mode + global hotkey | P3 (needs global hotkey support in GPUI) | |
| Tray icon | P3 | |

### Terminal / 终端
| Feature | Pri | Status |
|---|---|---|
| VT emulation (alacritty_terminal): colors 16/256/truecolor, bold/italic/underline, alt screen | P0 | |
| Cursor (block), blinking | P0 / P2 | |
| Keyboard input incl. Ctrl/Alt/arrows/function keys, app-cursor mode | P0 | |
| Scrollback + mouse wheel + Shift-PageUp/Down | P0 | |
| Resize → PTY SIGWINCH | P0 | |
| Copy (Ctrl-Shift-C) / paste (Ctrl-Shift-V, Shift-Insert), bracketed paste | P0 | |
| Mouse selection | P0 | |
| Zoom in/out/reset (Ctrl-= / Ctrl-- / Ctrl-0) | P1 | |
| Mouse reporting to apps (htop/vim mouse) | P1 | |
| Search (Ctrl-Shift-F) | P1 | |
| Link detection (tabby-linkifier) | P2 | |
| Bell (visual/audible) | P2 | |
| Copy-on-select, right-click menu | P2 | |
| Ligatures, font fallback config | P2 | |
| Session logging / save output | P3 | |
| Auto sudo password, UAC (Windows) | P3 | |

### Profiles & connections / 配置与连接
| Feature | Pri | Status |
|---|---|---|
| Local shell profiles (command, args, cwd, env) | P0 | |
| Profiles in TOML config | P1 | |
| SSH profile (spawn `ssh` in PTY) | P1 | |
| Native SSH (russh): keys, agent, jump hosts, port forwarding | P2 | |
| SFTP panel | P3 | |
| Serial profiles (`serialport` crate) | P2 | |
| Telnet profiles | P3 | |
| Vault (encrypted secrets) | P3 | |
| Config sync | P3 | |

### Settings & appearance / 设置与外观
| Feature | Pri | Status |
|---|---|---|
| Config file with platform defaults | P0 | |
| Hotkeys configurable via config | P1 | |
| Color schemes (Tabby Default / Light + community schemes) | P1 | |
| Settings UI tab (GUI editor) | P2 | |
| Font family/size settings | P1 | |
| Opacity / vibrancy | P3 | |
| i18n (zh-CN etc.) | P2 | |

### Plugins / 插件
| Feature | Pri | Status |
|---|---|---|
| Plugin system | P3 — Tabby's npm/Angular plugins can't be reused. Options: compile-time Cargo features, or WASM plugins later. |
| Plugin manager UI | P3 | |
