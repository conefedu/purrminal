# Purrminal

Purrminal 是受 [Tabby](https://github.com/Eugeny/tabby) 启发、并用 Rust + [GPUI](https://www.gpui.rs/) 部分移植的桌面终端。它使用 `alacritty_terminal` 做终端仿真，本地会话按平台使用原生 PTY 或 `portable-pty`。这是独立的非官方实现，与 Tabby 及其作者没有从属或合作关系，也不是原版 Tabby 的完整替代品，不能直接运行原版插件。

Purrminal is a Rust and GPUI terminal inspired by and partly ported from [Tabby](https://github.com/Eugeny/tabby). It uses `alacritty_terminal` for terminal emulation and a platform-specific local PTY path. It is unofficial and not affiliated with Tabby or its authors. It does not run original Tabby plugins.

## 状态 / Status

仍在开发中。库 crate 已就绪：`purrminal-config`、`purrminal-keymap`、`purrminal-themes`、`purrminal-ssh`、`purrminal-session`、`purrminal-serial`、`purrminal-telnet`、`purrminal-vault`。应用侧已接入这些 crate，并包含设置界面、工作台（VECTOR）、连接选择与离线预览、标签与分屏、查找、简体中文 / English 界面等；细节仍在迭代，平台验收也不完整。

Still in development. The library crates (config, keymap, themes, ssh, session, serial, telnet, vault) are in place and wired into the app, which also has Settings, the VECTOR workbench, profile picking and offline preview, tabs and splits, Find, and a Simplified Chinese / English interface. Work continues, and native validation is incomplete outside tested Linux / X11 flows.

See [docs/usage.md](docs/usage.md), [分屏与窗格编号 / Directional splits](docs/pane-navigation.md), [终端字体选择 / Terminal fonts](docs/font-picker.md), [查找设置分区 / Settings finder](docs/settings-finder.md), [docs/vector-workbench.md](docs/vector-workbench.md), [Tabby 功能对齐与发布验收 / Release readiness](docs/RELEASE-READINESS.md), and [docs/windows-preview.md](docs/windows-preview.md).

## 快速开始 / Build

Linux x86_64 默认构建请使用较新的稳定版 Rust。当前 `Cargo.lock` 中的依赖（包括 `russh 0.63.3`）要求 Rust 至少为 1.89；仅支持 2024 edition 还不够。1.89 是依赖声明的下限，不是已实测的最低版本。

For the default Linux x86-64 build, use a recent stable Rust toolchain. The locked dependencies (including `russh 0.63.3`) require at least Rust 1.89; edition 2024 support alone is not enough. This is a dependency lower bound, not a tested minimum.

Debian/Ubuntu 依赖 / Build dependencies:

```sh
sudo apt-get install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev mesa-vulkan-drivers \
  libfontconfig-dev libfreetype-dev pkg-config cmake clang

cargo run --locked
cargo test --locked --workspace
```

Linux 需要可用的 Vulkan 驱动。没有硬件 Vulkan 时，可使用 Mesa Lavapipe（ICD 路径依发行版而异）：

Linux needs a Vulkan driver; Mesa Lavapipe works for software rendering:

```sh
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json cargo run --locked
```

应用参数放在 `--` 之后。Put app arguments after `--`:

```sh
cargo run --locked -- --help
demo_dir=$(mktemp -d) &&
PURRMINAL_CONFIG="$PWD/config.demo.toml" \
PURRMINAL_SESSION="$demo_dir/session.toml" \
PURRMINAL_RECENT="$demo_dir/recent.tsv" \
PURRMINAL_NO_RESTORE=1 \
  cargo run --locked -- --profile local:demo
```

## 配置 / Config

将下面的示例保存为 `config.demo.toml`，即可运行上面的演示。演示不读取或覆盖日常会话与最近使用记录。

Save the example below as `config.demo.toml` for the demo above. The demo leaves your usual session and Recent history alone.

Linux 默认读取 `${XDG_CONFIG_HOME:-$HOME/.config}/purrminal/config.toml`，也可用 `PURRMINAL_CONFIG` 指定独立文件。

```toml
version = 1
default_profile = "local:demo"

[appearance]
language = "zh-CN" # "en" for English
font_size = 14.0

[[profiles]]
id = "local:demo"
name = "Local shell"
type = "local"

[profiles.options]
command = "" # Use the platform default shell.
```

设置里切换语言会立即生效，点击 **保存更改 / Save changes** 才会写盘。原版 Tabby 的 YAML 可以先离线预览，再用 `purrminal-config-import` 转换。见[使用指南](docs/usage.md)。

Language changes take effect immediately; use **Save changes** to persist them. You can preview a Tabby `config.yaml` offline and convert it with `purrminal-config-import`.

## 许可证 / License

Purrminal 自有代码以 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双重许可发布（Copyright 2026 Purrminal contributors）。

从 Tabby（MIT，© 2017 Tabby Developers）移植的配色、默认快捷键及其他第三方材料的完整声明见 [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES) 和 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

Purrminal’s own code is dual-licensed under MIT OR Apache-2.0. Upstream Tabby and other third-party notices are in `THIRD_PARTY_LICENSES`.
