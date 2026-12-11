# Tabby → Purrminal feature parity / 功能对照清单

Reference: [Eugeny/tabby](https://github.com/Eugeny/tabby) @ `4f0654d` (2026-12-02, MIT).
Tabby is an Electron + Angular app split into plugins (`tabby-core`, `tabby-terminal`,
`tabby-local`, `tabby-ssh`, `tabby-serial`, `tabby-telnet`, `tabby-settings`,
`tabby-plugin-manager`, `tabby-electron`, `tabby-linkifier`, `tabby-community-color-schemes`, …).
Purrminal is a from-scratch Rust rewrite using GPUI (Zed's UI framework),
`alacritty_terminal` for emulation and `portable-pty` for local shells.

Priority / 优先级: **P0** = MVP, **P1** = next, **P2** = later, **P3** = maybe never.
Status / 状态: ✅ done · 🟡 partial · ⬜ not started

## 发布前优先补哪三条用户路径？

以下按用户迁移后的影响排序，不是完成率。查的是 Purrminal `84c0ff5`，对照 [Tabby v1.0.238 固定源码](https://github.com/Eugeny/tabby/tree/54869e108aaa336fdd01bc4de5b160fd8feccf7b)，不是页首较新的架构参考版本。下方旧表的空白列不表示“未实现”。[三平台验收记录](RELEASE-READINESS.md)对应候选 `7bf54fb`；随后的 `84c0ff5` 只补文档。

1. **保存本地与 SSH 混合分屏，第二天按原布局打开。** Tabby 的[命名布局](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/profiles.ts#L37-L56)保存不带会话内容的模板；[恢复逻辑](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/components/splitTab.component.ts#L1041-L1066)按类型还原子窗格，[SSH 标签](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-ssh/src/components/sshTab.component.ts#L195-L209)也有自己的恢复信息。后续版本已支持在 Linux 上[保存和只读预览符合条件的本地与 SSH 混合模板](usage.md#named-split-layouts-and-mixed-recipes-linux)。只有全本地布局能重新打开；混合预览不会启动本地程序或连接 SSH。[单独的 YAML 布局导入](usage.md#import-a-tabby-local-split-as-a-purrminal-layout-linux)保留部分结构，但明确把可导入的窗格映射到内置 shell。

   **验收：** Ubuntu/X11 上用一个本地 shell 和一个已保存的回环 SSH 配置，保存、重启、显式重开，核对比例、焦点及两个不同的子会话。保存时不发起新连接；删除或替换连接配置后，不能误开同名配置、退回本地 shell 或改写原模板。先验原生布局，再单列 Tabby 导入；两者都不同于自动恢复上次会话。

2. **将桌面配置从 A 同步到 B，不用逐机导入。** Tabby 可[选择远端配置并上传、下载](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-settings/src/components/configSyncSettingsTab.component.pug#L39-L108)；[同步服务](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-settings/src/services/configSync.service.ts#L87-L135)区分本地连接设置与可同步内容。Purrminal 有离线导入和[本地凭据库](../crates/purrminal-vault/src/lib.rs)，但在[设置入口](../src/settings_view.rs)与[配置模型](../crates/purrminal-config/src/model.rs)未找到桌面同步流程。

   **验收：** 用两个临时配置目录和本地测试服务，同步一项外观设置及一个不含凭据的配置；检查取消、断线或两端同时修改不会静默覆盖，范围外的设置和凭据不传输。模拟服务只验证客户端；宣称与 Tabby Web 互通，还需固定服务版本的实际往返。能同步配置不等于能在浏览器运行终端。

3. **找到一个扩展，安装、更新、卸载，再重启。** Tabby 的[插件管理器](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-plugin-manager/src/services/pluginManager.service.ts#L27-L107)区分可发现与已安装的软件包，支持按版本安装和卸载。Purrminal [明确不能运行原版插件](../README.md)。内置配色和原生协议模块不是插件宿主。

   **验收：** 可先用本地、无脚本的测试主题包走通两个版本的安装、切换和移除；损坏的更新不影响原主题，重启后已移除的主题不再出现。即使通过也只算声明式主题管理；原版插件兼容还须列明支持哪些接口，用具名样本验证加载、行为和故障隔离，不能泛称兼容 npm/Angular 插件。

### 哪些发布阻断现在就能验？

| 验收对象 | 现有基础设施能做什么 | 不能据此关闭什么 |
|---|---|---|
| 中文输入不串到相邻窗格 | [R23 旧默认版](https://github.com/conefedu/purrminal/actions/runs/48531944149)实测候选词串入新窗格。[R24 的 Ubuntu 24.04 X11/Fcitx5 拼音实测](https://github.com/conefedu/purrminal/actions/runs/48552530874)中，带焦点修复的默认开发安装版与双补丁预览版，都在鼠标和键盘切换后只向新窗格输入空格。两版可按[使用说明](usage.md#native-linux-verification--原生-linux-验收)分别复测。 | 只有预览版带额外的 X11 自动重复按键修复。此结果不覆盖优化发布包、其他输入法、Wayland、Windows 或 macOS。 |
| 模板、配置、已安装项不被误替换 | 现有 Ubuntu/X11 加 OpenSSH 回环可验第 1 项；临时目录、假数据和受控本地服务可先验第 2、3 项的冲突与回退。以上是下一步，不是已通过记录。 | 协议回环不能证明原生桌面交互；离线样本不能证明外部服务或原版插件兼容。 |
| 按平台交付 | [同一 SHA 的三平台验收](native-qualification.md)已覆盖原生回归；Windows x64 和 macOS ARM64 还实测了临时目录内两个便携包的升级、回滚与移除。 | 不是系统安装器、正式签名/公证或已公开产物；也不替代真实 Windows/macOS 桌面、Intel Mac 或物理串口的验收。 |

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
