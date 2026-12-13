# Usage and Linux verification / 使用与 Linux 验收

Start with the [README](../README.md) for setup and project status.

## Daily use / 日常使用

Profile IDs must be unique (display names may repeat). Duplicate IDs cannot be
opened or made the default, and ambiguous SSH jump references are rejected
before connecting. If the configured default ID is duplicated, startup, new
tabs and splits use the built-in local shell and display a warning. A missing
default still falls back to a unique local profile. These checks never rewrite
your settings. To exercise the live Linux behavior using only disposable local
profiles, run `tools/check-profile-identity.sh [OUT_DIR]` (same X11/OCR tools
as the Settings check).

New session checkpoints identify a built-in shell separately from a saved
profile ID. This keeps the built-in pane on restart, even if its former
temporary ID now belongs to a saved profile. Older checkpoints that only
saved an ID cannot recover that distinction. Older builds may not read a
checkpoint containing the new built-in pane type; use separate state when
rolling back as described below.

An explicit `--profile`, `--exec`, or `--cwd` launch does not restore, replace, or
clear the saved session layout. After it exits, start Purrminal without these
options to resume the previous layout. This isolates the layout only, not
configuration or Recent history.

使用 `--profile`、`--exec` 或 `--cwd` 启动时，不读入、不覆盖、不清除已有会话布局。
退出后不带这些参数启动，即可恢复原布局。此规则只隔离布局，不隔离配置或最近使用记录。

**Open in a directory (Linux).** Run `purrminal --cwd '/path/to/your project'`
or `purrminal --cwd .` for a fresh system shell, not the configured default
profile. Pass one literal path; relative paths start at the caller’s directory.
Quote paths in your calling shell. Purrminal does not expand `~` or variables,
or run a `cd` command. The directory must still exist when the shell starts;
there is no home-directory or default-profile fallback. Do not combine this
option with `--profile` or `--exec`. As usual, everything after an `--exec`
command is that program’s argument, not an option to Purrminal. Other OSes
reject `--cwd`; no file-manager menu or registry entry is installed.

**在指定目录打开（Linux）**：运行 `purrminal --cwd '/路径/项目 1'`，或用
`purrminal --cwd .` 在当前目录打开新的系统 shell，不会启动默认配置。
参数是一个原样使用的目录路径，无需手写 `cd` 命令。请在调用方 shell 中正确
加引号；Purrminal 不展开 `~` 或变量。目录失效时不会改到主目录或启动其他配置。
此选项不能与 `--profile`、`--exec` 组合；其他系统暂不支持，也不会添加文件管理器菜单。

**New window** (Ctrl+Shift+N on Linux/Windows, Cmd+N on macOS) opens a normal
window with a fresh session using the configured default profile. It does not
move the active tab, rerun the program passed to `--exec`, or load the previous
session layout a second time. The two windows start with the same applied
settings and can then be edited independently. Recovery follows the existing
process policy: new windows of an explicit launch still leave the checkpoint
alone. Find **New window** under F1, or rebind `new-window` in Settings →
Hotkeys → Windows. Use **Move tab to new window** instead to detach a live tab.

**新窗口**（Linux / Windows：Ctrl+Shift+N，macOS：Cmd+N）会用默认配置启动独立会话，
不会移动当前标签页、重跑启动命令或再次载入上次的布局。新窗口沿用原窗口已应用的设置，
以后可分别调整；显式启动的进程仍不会修改会话存档。在 F1 面板中可搜索“新窗口”，
也可在**设置 → 快捷键 → 窗口**中重新绑定。想保留同一个会话并移出标签时，请选
**将标签页移到新窗口**。

**Duplicate tab** (F1, or bind `duplicate-tab` in Settings → Hotkeys → Tabs)
opens a fresh system shell in the current directory of one live local tab on
Linux. For example, after `cd` into your project, duplicate the tab to get
a second shell there without disturbing the first. No source command,
arguments, profile environment overrides, or terminal buffer are replayed.
This works even in a local `--exec` tab. Split and remote tabs are not copied;
if the live directory cannot be verified, no tab opens. There is no default
shortcut. The copy opens beside the original, or after the pinned group if
the original is pinned.

**复制标签页**（F1，或在**设置 → 快捷键 → 标签页**中绑定）会在当前工作目录打开
一个新的系统 shell。例如，在 Linux 本地标签页中进入项目目录后，可复制出第二个
shell，两个会话互不影响。即使从 `--exec` 启动，也不会重跑命令、复制参数、
配置环境变量或终端缓冲。暂不支持分屏、远程标签页及其他平台；无法核对当前目录时，
不会退回主目录或打开新标签。此操作默认不绑定快捷键。

This is narrower than Tabby v1.0.238's [recovery-based duplication](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/tabs.service.ts#L42-L54)
and [local directory selection](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-local/src/components/terminalTab.component.ts#L71-L84);
it does not duplicate configured programs or split/connection recovery tokens.

Turning off **Settings → Windows & session → Restore session**, or importing
Tabby's `recoverTabs: false`, starts the app fresh without replacing or deleting
the previous checkpoint. Either `appearance.restore_session = false` or
`terminal.recover_tabs = false` disables recovery. Choose **On** and **Save
changes** to enable it for future launches; this does not reopen old tabs in a
running window.

关闭**设置 → 窗口与会话 → 恢复会话**，或导入 Tabby 的 `recoverTabs: false` 后，
启动时会打开新标签页，不会覆盖或删除原有会话存档。选择**开启**并保存更改，
即可为后续启动重新启用恢复；当前窗口不会立即打开旧标签页。

Settings will not overwrite a config that changed since startup or the last
successful Save. Restart Purrminal to load the new file. This also covers an
editor creating the file during first run. Tabby writers share a sibling lock
file; external editors are checked before saving but do not take that lock.

### Selecting a serial device / 选择串口设备

When adding or editing a **Serial** connection, use **Device → Browse** or press
F2 in the editor. Purrminal scans on request; scanning does not open a device.
Use the arrow keys and Enter or the picker’s controls to fill the **Device**
field. Press Tab to continue editing, then save the profile separately.
Escape returns to the draft. To discard it from there, press Tab and then Escape.
A listed device is not necessarily available to open.

If a scan is empty or fails, or a stable path such as `/dev/serial/by-id/…`
isn't listed, return to the editor and type or keep the exact path. Scanning,
refreshing, and canceling never substitute another device.

新建或编辑**串口**连接时，选择**设备 → 浏览**或按 F2。扫描不会打开设备；
用方向键、回车或鼠标选择只会填写**设备**字段；按 Tab 继续编辑，仍需另行保存配置。按 Esc 返回草稿；如要放弃草稿，先按 Tab，再按 Esc。列出设备不代表一定可以打开。
如果列表为空、扫描失败，或找不到 `/dev/serial/by-id/…` 等固定路径，可以返回手填或保留原路径。
扫描、刷新或取消都不会自动替换设备。

### Telnet input modes / Telnet 输入模式

In **Connections**, add or edit a Telnet profile and choose **Input mode**.
Use the arrows or Space to switch modes, then save the profile. **Immediate**
sends each key without local echo. **Local echo** also sends each key immediately
and echoes input locally unless the peer takes over. **Send on Enter** keeps
your current line local until Enter. **Hex on Enter** sends byte pairs, not
the characters you type. For example, `41 0x4243 ff` sends the four bytes
`41 42 43 FF`; Enter adds no newline. To include a newline, enter its
bytes and check the profile’s transmit newline rule: it applies **after**
decoding. Incomplete pairs or non-hex characters discard the whole line
without sending any part. This option changes sending only.

In the same editor, **Receive display** controls incoming data independently.
Use the arrows or Space to choose **Hex bytes**, then save. Choose **Terminal
text** to return to the default display. You can also set `output_mode = "hex"`
under the Telnet profile's `[profiles.options]` in TOML or import Tabby's
`outputMode: hex`. The saved profile preview indicates when hex is enabled. Each
decoded application chunk is shown immediately in rows of up to 16 bytes,
with a chunk-local offset and a printable ASCII column. The receive newline
rule is applied first; use `input_newlines = "keep"` in TOML (or explicitly
`outputNewlines: null` in Tabby YAML) to inspect unchanged application bytes.
Telnet negotiation is omitted, escaped IAC becomes one `ff`, and local echo
is not formatted as received data. The default display remains unchanged.

For a one-off session, type `telnet://host:port` in **Quick connect**, then
choose **Connect · Send on Enter** or press Shift+Enter. The ordinary
**Connect** action and Enter keep the standard immediate-send behavior.
The one-off action does not create a saved profile or change the default. For
IPv6 with a port, keep the address in brackets, as in `telnet://[::1]:2323`.

在**连接**中心新建或编辑 Telnet 配置，在**输入模式**用左右箭头或空格切换，
再保存配置。**逐键发送**不在本地回显；**本地回显**也逐键发送，但在对端接管前
在本地显示输入；**回车发送**会先在本地编辑整行。**十六进制发送**按字节而非文本发送：
例如 `41 0x4243 ff` 对应 `41 42 43 FF` 四个字节。按回车不会追加换行；
要发送换行请写出对应字节，发送方向的换行规则在解码后生效。
半个字节或非法字符会取消整行，不会发送前缀。此选项只影响发送。

同一编辑器中的**接收显示**只影响收到的数据，不改变发送模式。用左右箭头或空格选择
**十六进制字节**后保存；选择**终端文本**可恢复默认显示。也可在 TOML 的
`[profiles.options]` 下设置 `output_mode = "hex"`，或导入 Tabby 的 `outputMode: hex`。
已保存的配置预览会标明十六进制显示。每个应用数据块
会立即显示块内偏移、每行最多 16 个字节和可打印 ASCII 字符。接收换行规则先于显示生效；
要保留原始应用字节，请在 TOML 设 `input_newlines = "keep"`，或在 Tabby YAML
显式设 `outputNewlines: null`。协商字节不会显示，转义的 IAC 只显示一个 `ff`，
本地回显不参与转换。不启用此模式时仍按原方式显示。

临时连接时，在**快速连接**输入 `telnet://host:port`，选择**连接 · 回车发送**
或按 Shift+Enter。普通的**连接**按钮和 Enter 仍保持逐键发送；临时连接不会
创建已保存的配置或改变默认模式。IPv6 地址带端口时使用方括号，例如 `telnet://[::1]:2323`。

### Roll back with separate app state / 回退时隔离应用状态

Keep your current config, session and Recent history untouched while testing
an older build. First verify that the older build honors all four environment
variables below (check that version's documentation or source). If you cannot
verify support, test it under a separate OS account instead.

For example, on Linux or macOS, from a directory containing a copy named
`config.rollback.toml` and the older executable:

```sh
rollback_dir=$(mktemp -d) &&
cp ./config.rollback.toml "$rollback_dir/config.toml" &&
PURRMINAL_CONFIG="$rollback_dir/config.toml" \
PURRMINAL_SESSION="$rollback_dir/session.toml" \
PURRMINAL_RECENT="$rollback_dir/recent.tsv" \
PURRMINAL_NO_RESTORE=1 \
  ./purrminal-old
```

To test session restore deliberately, copy a saved session to
`"$rollback_dir/session.toml"`, enable session restore in the scratch config,
and set `PURRMINAL_NO_RESTORE=0` in the command. Use only a layout you intend
the older build to open. Keep both scratch state overrides in place.

The same `version = 1` does not guarantee a lossless round trip. When you
click **Save changes**, a build can drop keys it does not recognize. A build
from before interface-language support can remove `appearance.language` while
saving a font change; a newer build reopening that file then uses English.
When returning to the newer build, reopen the untouched original, not the
copy saved by the older build.

In this build, **Save changes** refuses to overwrite a file if it detects a
change on disk. When saving a loaded `version = 1` file, Purrminal keeps
the values of unknown keys at the top level or directly under `[appearance]`,
`[terminal]` or the global `[ssh]` table. If a profile, group or custom color
scheme contains unknown fields, Purrminal preserves that entire list when
saving unrelated changes. Editing any entry in that list blocks the whole
save to avoid losing those fields. Use a compatible build to edit the list.
Comments and formatting are not preserved. Test older builds with a copy.

回退测试应隔离配置、会话和最近使用记录。先确认旧版支持上面的四个环境变量；无法确认时，用独立的操作系统账户测试。
如需测试会话恢复，将存档复制到临时目录中的 `session.toml`，在临时配置中开启会话恢复，并在命令中设置 `PURRMINAL_NO_RESTORE=0`。
保留会话和最近使用记录的临时路径，只恢复确实想让旧版打开的布局。
即使两版都使用 `version = 1`，旧版保存时也可能丢弃不认识的配置项。
例如，不支持界面语言设置的旧版保存字号后，可能移除 `appearance.language`，
新版随后打开这份副本会退回英文。切回新版时，请使用未被旧版保存过的原文件。
在本版中点击**保存更改**时，如果检测到磁盘上的文件已变动，Purrminal 会拒绝覆盖。
如果加载的是 `version = 1` 文件，应用会保留文件顶层以及 `[appearance]`、`[terminal]`
和全局 `[ssh]` 表第一层的未知键及其值。如果连接配置、分组或自定义配色方案含有未知字段，
保存其他改动时会保留对应的整个列表。为避免丢失这些字段，只要改动了该列表中的任意项目，
本次保存就会被拒绝。请使用兼容版本编辑该列表。注释和格式不会保留，请用副本测试旧版。

### Keyboard, panes and profiles / 键盘、分屏与配置

The Settings shortcut (Ctrl+, on Linux/Windows, Cmd+, on macOS by default)
opens and closes Settings. Esc also closes it and restores terminal focus.
Terminal shortcuts do not act on hidden panes while Settings is open.
Run `tools/check-settings-focus.sh [OUT_DIR]` to verify this on Linux/X11.
Set `PURRMINAL_SETTINGS_TEST_HOLDS=1` and `BIN` to the preview binary to also check
held keys on an X11 server with detectable autorepeat.
In compact Settings → Hotkeys, Page Up and Page Down scroll the list. Keep
typing in Find to bring the search back into view; Home and End still move
the caret. 也可以在窄窗口用 Page Up／Page Down 翻阅快捷键，继续输入会回到查找框。

Drag the separator between split panes to resize either side. Double-click
that separator to return just that split to equal sizes. Nested splits and
other tabs keep their own proportions; dragging does not change terminal focus.
Run `tools/check-split-resize.sh [OUT_DIR]` for the native Linux/X11 check.

When tabs overflow, scroll the tab strip with the mouse wheel or trackpad.
To hide the numbered badge in each tab header, set `appearance.hide_tab_index = true`
(the importer reads Tabby’s `terminal.hideTabIndex`). Pinned tabs keep their titles
when the numbers are hidden. Numbered tab shortcuts still use the same positions.
设置 `appearance.hide_tab_index = true` 可隐藏标签页编号；固定标签页仍显示标题，
按位置切换标签页的快捷键不受影响。
Selection and window resizing bring the active tab into view, while New Tab,
Open Profile and Settings stay visible on the right.
Use `tools/check-tab-strip.sh [OUT_DIR]` for native Linux/X11 verification.

Set `appearance.cycle_tabs = false` to stop Next/Previous at the first or last tab.
With `true`, switching wraps and Move tab left/right wraps within the pinned or
unpinned group. Dragging never wraps. If omitted, only switching wraps, even after import.
The importer reads explicit Tabby `appearance.cycleTabs` booleans and treats null as off.
设置 `appearance.cycle_tabs = false` 时，切换和移动标签页都会在边界停止。
设为 `true` 时可循环切换，左右移动也会在固定或未固定的各自分组内循环。
未设置时只有切换会循环，拖动不受影响。导入 Tabby 的 `appearance.cycleTabs`
时保留显式布尔值，`null` 按关闭处理。

The Open profile chooser shows group names beside profile IDs. Type to find
saved profiles by name, group, or ID. To filter by the profile's actual type,
start with `type:local`, `type:ssh`, `type:serial`, or `type:telnet`.
For example, `type:ssh Sandbox Lab` searches SSH profiles for the phrase
`Sandbox Lab` by name, group, or ID. Backspace removes the last character;
**Clear** or Ctrl+Backspace clears the search. The left/right arrows filter
by group independently; **Show all** clears only the group filter. Use Page Up
and Page Down to move by a page of matching rows, or Home and End to select the
first and last match. These keys only change the selection. Selecting a row
(even by double-click) does not connect. Use **Open selected** or a fresh Enter
to open a valid selection. Enter does nothing when there are no matches.
Use F2 to review an offline connection plan; returning from preview restores the
query, selection, and placement.
The chooser defaults to **New tab**. Choose **Split right** (or press Tab to
toggle placement) to open the selected profile beside the pane that opened
the chooser, without replacing it. If that pane closes, the split will not
start elsewhere. The ordinary split shortcuts still use the configured default.
Duplicate IDs remain unavailable even if the filter hides the other row. Escape or the
configured shortcut cancels and returns to the active terminal.
Run `tools/check-profile-picker.sh [OUT_DIR]`,
`tools/check-profile-search.sh [OUT_DIR]`, and
`tools/check-profile-split.sh [OUT_DIR]` to test this on Linux/X11.
Use `PURRMINAL_SEARCH_TEST_PINYIN=1` with Fcitx5 to check native Chinese input.
On stock X11, finish or cancel an unfinished composition before leaving the
chooser; use the opt-in X11 preview for focus changes during composition.

If a profile cannot start, the chooser stays open on the attempted profile.
A failed startup or toolbar launch displays a message and leaves **Open profile**
available. Existing connection errors in running terminal panes are unchanged.
Run `tools/check-launch-feedback.sh [OUT_DIR]` for the Linux/X11 recovery check.

Use **Settings → Color scheme** to choose a Dark or Light palette for
the terminal. The choice applies to open and new panes that do not have a
profile-specific scheme. It does not change the application chrome. Choose
**Save changes** to keep the choice after restart.
**Auto** currently uses the configured Dark palette and does not follow system appearance.

**Preview a local theme pack / 只读预览本地主题包 (Linux).** In **Settings → Color scheme**,
choose **Preview local theme pack…** and select a file. The read-only panel shows
the pack ID, version and each local theme's colors. Each ANSI swatch has a slot
number, a translated role name and the exact `#rrggbb` value, grouped into standard
(0–7) and bright (8–15) slots. Use **Page Up/Down** to scroll or **Home/End** to
jump to either end. Press **Esc** or **Close preview** to return to the palette
list without applying a theme. The panel never changes settings.

在「设置 → 配色方案」的本地主题包预览中，每个 ANSI 色块旁都会显示槽位编号、
颜色角色名和文件中的 `#rrggbb` 色值。标准色（0–7）和亮色（8–15）分组显示。
用 Page Up/Down 翻页、Home/End 跳至首尾，或按 Esc 退出，不会更改配色。
In the command line, from the source tree run:

```sh
cargo run --locked -p purrminal-config --bin purrminal-theme-preview -- ./my-pack.toml
```

Try the [complete example](../crates/purrminal-config/tests/fixtures/theme-pack.toml).
The command shows local IDs, version, exact file SHA-256, foreground, background,
cursor and all 16 ANSI colors. Sharing a name with a bundled theme never makes a
local theme bundled. The hash is not a publisher signature. In this one-file mode no settings are read
or changed; nothing is installed, selected or executed. This isn't a Tabby plugin
loader. Both entry points require Linux 5.6+ with procfs for the file reader.

To check which native name a single contribution could use *without installing it*,
supply its theme ID and a versioned native settings snapshot explicitly:

```sh
cargo run --locked -p purrminal-config --bin purrminal-theme-preview -- --name-impact twilight --config ./settings.toml ./my-pack.toml
```

Only those two regular files are read. Neither path may contain a symlink; the settings
file must include a supported integer `version` and be at most 1 MiB. The command never
looks up default settings. It proposes `pack.id/theme-id`, skipping names already used
by a catalog entry or saved selection, including a selection that currently matches
no theme. It checks at most 128 choices and reports counts, not profile names.
The proposed name is for this snapshot only, not a reservation, install or update.

想预先检查主题包里的配色会用什么名称，可按上例传入主题 ID 和带版本号的本地配置文件。
这个命令只读两个指定文件，不安装或选中主题，也不会覆盖已有配色；原有的单文件预览仍不读取配置。

For the theme pack itself, use one regular UTF-8 TOML file (32 KiB max, no symlinks in its path); no
archives, scripts, network catalogs, external palettes or unknown fields.
The format is `purrminal-theme-pack-v1`. Pack IDs are up to 64 ASCII bytes:
two or more dot-separated slugs; each starts with a lowercase letter, then
lowercase letters/digits or single interior hyphens. Use three unsigned
32-bit decimal version parts without leading zeros (except zero itself).
Include 1–16 `[[themes]]` entries, each with its own distinct slug ID
(up to 48 bytes), name, foreground, background, cursor and exactly 16
`#RRGGBB` colors. Pack and theme names are trimmed, up to 96 UTF-8 bytes,
and must include a letter or number; spaces, hyphens, underscores, dots and
parentheses are also allowed. A single invalid theme rejects the whole pack.

**Double-click word selection / 双击选词.** To split a path at spaces and
slashes, edit the two keys below in the existing `[terminal]` section of
`config.toml` and restart. There is no Settings editor for this option yet.

```toml
[terminal]
use_word_separator = true
word_separator = " /"
```

Double-clicking the **b** in `foo/bar:baz` now selects `bar:baz`. Set
`use_word_separator = false` or omit it to keep the original Alacritty
boundaries, even if an old file already contains `word_separator`.
New Tabby imports opt in only for a string `terminal.wordSeparator` of at
most 256 UTF-8 bytes. Longer values are retained but disabled. An explicit
empty string uses xterm's fallback set (including comma and backtick);
Tabby's explicit standard set omits those two. The selection engine is
still Alacritty: bracket matching and clicks directly on wide separators
can differ from Tabby. A live pane moved to a different window takes its
destination's boundaries. Changing the set clears an existing word
selection, not ordinary text selections. This does not enable auto-copy.
With non-default word boundaries, copying a word selection that includes
concealed cells leaves the clipboard unchanged. This safeguard does not
apply to other selection types or the original Alacritty boundaries.

在现有 `[terminal]` 段中按上例设置两项并重启，双击 `foo/bar:baz` 中的
`b` 就会选中 `bar:baz`。暂不支持在设置界面编辑。关闭或省略
`use_word_separator` 可保留原有行为，旧配置不会自动启用。新导入的
Tabby 字符串最多支持 256 个 UTF-8 字节，超长时保留原值但不启用。
显式空串按 xterm 的分隔符处理，包括逗号和反引号；Tabby 的标准值不含这两项。
切换分隔符会清除已有的双击选词，不会开启自动复制。
使用与 Alacritty 默认值不同的分隔符时，如果双击选词范围含隐藏单元格，
复制操作不会改写剪贴板。这项保护不适用于默认分隔符或其他类型的选择。

On the ordinary terminal screen, a paste containing line breaks asks for
confirmation before sending. Esc cancels; choose **Paste** or use
`Ctrl-Enter` to send the captured text to the same pane. Fullscreen
alternate-screen applications skip the prompt. Under **Settings → Terminal →
Multiline paste**, choose **Ask first** (default) or **Paste directly**. The
choice takes effect immediately; use **Save changes** to keep it after a restart.
It uses the existing `terminal.warn_on_multiline_paste` setting and does not
change bracketed-paste encoding. Run `tools/check-paste-confirmation.sh [OUT_DIR]`
for the Linux/X11 checks, including live changes and persistence.

Open the **Deck** (Ctrl+Shift+P by default, Cmd+Shift+P on macOS) to search
workspace actions by name, including the displayed Chinese titles and common aliases. Choose with the
arrow keys, then click or press Ctrl+Enter (Cmd+Enter on macOS). Escape returns
to the originating pane without resizing it. Choose **Open sessions** (Ctrl+J
inside the deck) to jump to existing tabs or panes by title or position, without
launching another shell. See [VECTOR Workbench](vector-workbench.md) for
design and native acceptance steps.

Use Ctrl+Shift+F (Cmd+F on macOS) to find literal text in the active pane
and its scrollback. Search ignores case, highlights the current result, and
wraps at both ends. Enter finds the next result, Shift+Enter the previous,
and Esc closes the bar without typing into the terminal. If new output
changes the buffer, press Enter to refresh. On stock X11, finish or cancel
a pending IME composition before clicking away. Use
`tools/check-terminal-find.sh` for the native Linux/X11 check.

For a profile with `behavior_on_session_end = "keep"`, an ended pane
keeps its output and scrollback read-only. Select or copy text as usual,
and close the pane manually when done. A serial or Telnet profile set to
`reconnect` also keeps the ended pane. It does not retry in the background
or treat a keystroke as permission to connect. To start a separate session,
choose the saved profile again in **Open profile**. The old output remains
until you close its pane. SSH's connection manager is unchanged.

串口或 Telnet 配置设为 `reconnect` 时，会话结束后保留输出，不会自动重连。
需要新会话时，在「打开配置」中重新选择该配置；原窗格仍可复制或关闭。
Run `tools/check-keep-ended-pane.sh [OUT_DIR]` for the Linux/X11 local-shell keep check.

Under **Settings → Profiles & connections**, **Add local profile** creates a
named local terminal with the platform shell or an executable you enter.
Existing uniquely identified local profiles can be renamed without changing
IDs or launch options. **Apply profile** updates the current session without
launching anything; **Save changes** persists it. **Cancel** or Esc discards the
draft. In a short window, scroll the draft with the wheel or Page Up / Page
Down. Tab brings the active field into view without changing its text.
On stock X11, finish or cancel pending IME input before switching controls.
Run `tools/check-local-profile-editor.sh [OUT_DIR]` for the native check.

To inspect a source file before conversion, open **Settings → Profiles &
connections → Preview Tabby YAML**. Choose a file or drop it onto the preview
panel. It never saves, applies settings or opens any of the listed connections.
If a local shell has an invalid `command`, `args`, `cwd` or `env` setting,
the preview gives its profile number and the expected format, without showing
the setting's contents. Check the profile's options as well as its group and
global defaults: the error may be inherited.
If an SSH route or authentication setting cannot be converted, the preview identifies its 1-based
position in the original profile list (not a YAML line number). For an
invalid port-forwarding rule it also gives the rule number. The diagnostic
does not show hosts, commands or credentials. In particular, Tabby's
`proxyCommand` is not a Purrminal shell command: review the route and recreate
the profile manually rather than removing the proxy just to make import pass.
Choose the corrected file again to see a fresh preview.
Named split layouts appear separately under **Skipped split layouts**. The
preview identifies the layout and why it was skipped without showing embedded
commands, paths or connection details. The ordinary profile converter neither
imports nor launches named layouts. If one was the Tabby default, the converted default is a newly
generated local shell, not another saved command. Existing per-profile shortcuts
are not rebound.

### Named split layouts and mixed recipes (Linux)

You can save and reopen a **local-only** Purrminal split layout independently of
automatic session restore. Rename a tab with two or more local panes, open the
command palette, and choose **Save named split layout**. To reopen it, search
for the name in the palette and select the result marked **Open saved split
layout**. Use Ctrl+F2 on those rows, or click the row. Escape cancels an
open that is still in progress.
If a confirmation dismisses an IME composition, make a fresh selection
before confirming again. Release the shortcut keys before reusing them in
the terminal.

The template records split order, proportions, the focused pane and each
shell's current working directory. It does not save scrollback, commands,
environment values or credentials. The source profiles must still match their
saved launch options; a changed or missing profile or working directory is an
error, not a reason to open a substitute. Use a local profile with an absolute
executable path or the default shell. The Linux desktop needs kernel support
for close-on-exec descriptor ranges (Linux 5.11 or later).

The limit is 32 named layouts per configuration, with up to 16 panes and eight
split levels each. To back up the templates, keep the
`<config-file>.named-layouts` directory with its configuration file.
Templates are opened deliberately,
not by startup session recovery or Reopen Closed Tab. Saving another layout
under the same name does not replace the first.
If the palette reports that saved layouts could not be read, back up and check
the named-layout directory. Restoring under another config filename also
requires renaming the directory to match that filename. Leave the files inside
the directory unchanged.

**Mixed local/SSH tabs can be saved for review, not reopened.** For a renamed
split tab with plain local shells (no custom arguments or environment) and
direct, uniquely identified saved SSH profiles, choose **Save mixed split
recipe** instead. SSH profiles with custom key files, jump hosts, proxies or
forwarding are not eligible. Neither are serial or Telnet panes.

To inspect the recipe, search for its name in the palette. Click the row marked
**Review mixed split recipe (no launch)** or press Ctrl+F2 on that row. The
outline shows the split proportions and marks the saved focus with a star. It
doesn't open panes, run local programs or connect to SSH.

### Import a Tabby local split as a Purrminal layout (Linux)

Use the original 1-based profile row shown in the YAML preview, not its order
among the skipped rows. Run the first command to review the result. Only if you
want to save exactly that plan, pass its displayed SHA-256 to the second command:

```sh
purrminal --import-tabby-layout ./config.yaml 2 'Build Matrix' --default-shell
purrminal --import-tabby-layout ./config.yaml 2 'Build Matrix' --default-shell --save '<Plan SHA-256>'
```

Both commands are offline and open no terminals. `--default-shell` maps every
pane to Purrminal's built-in local shell. The importer preserves supported
split directions, proportions, and literal absolute working directories.
It does not copy Tabby commands, environment, connection settings, pane titles
or session state. Imported layouts focus the first pane. A row or column with
three or more panes can be grouped into consecutive binary splits while
preserving their order, axis and proportions. The same limits apply: at most
16 panes and eight split levels, with each native divider between 5% and 95%.
If those bounds cannot represent the original layout, or any pane has saved
state, an unsupported type or a missing directory, the whole import is refused.

The plan checks the YAML bytes, row, name, destination config path and shell.
It also checks whether the name is free across local layouts and mixed recipes,
and whether the catalog has room. Preview reserves neither the name nor a slot;
saving checks them again.
If something changes, run the preview command again. The YAML and any existing
destination config must be regular, non-symlink files. Use the same
`PURRMINAL_CONFIG` in both runs and when you open
Purrminal. Saving adds only a named layout and never overwrites another one.
Open it later by name in the command palette.

Linux 下可按 YAML 预览中的原始行号导入本地分屏。先预览，用输出的 SHA-256
确认后再保存。预览会检查名称和剩余容量，但不会预留名称或名额。
所有窗格使用 Purrminal 的内置本地外壳，不会执行或复制 Tabby
中的命令。同一行或列的多个窗格可按原顺序、方向和比例拆成二叉分屏；最多
16 个窗格、8 层分屏，每条分隔线的比例为 5% 至 95%。无法在这些限制内保留
比例，或任何窗格为远程会话、含恢复状态或缺少目录时，整个布局不会保存。

Run `tools/check-named-layout-storage.sh` to test layout persistence without
building the desktop app. This does not test opening panes through the UI.
Successive runs reuse this check's build cache under `target/named-layout-storage`;
set `CARGO_TARGET_DIR` to use a different cache.

The `purrminal-config-import` command preserves original Tabby's SSH host,
username and port from the profile, then its exact group, then global SSH
defaults, in that order. It warns about other inherited SSH settings; review
the conversion before connecting. Passwords and vault secrets are not imported. To inspect the converted TOML
without writing to a config file, pass `-` as the output:

```sh
cargo run --locked -p purrminal-config --bin purrminal-config-import -- ./config.yaml -
```

Quote paths that contain spaces, for example `purrminal-config-import ./config.yaml "my settings.toml"`.
The importer rejects extra path arguments before reading or writing, even with `--force`.

To see where profile rows came from without printing their IDs or configuration
values, inspect a **fresh YAML** on stdin. This mode reads no default file and
never writes a configuration:

```sh
purrminal-config-import --inspect-profile-origins < ./config.yaml
```

Source and output row numbers are one-based. A skipped row has no output slot,
and a generated fallback has no source row. The ID column reports the original
YAML *form* (for example, text vs. number), not the ID itself. IDs in old
`terminal.profiles`, `ssh.connections` and `serial.connections` are reminted
even when the source ID was text. For flat SSH and serial connection lists,
the provider comes from the table, not an option named `type`. Receipts apply
only to this import; they cannot identify the same profile across files or devices. Limit: 1 MiB and
4,096 source rows.

可从标准输入只读查看各配置行的原始表、序号和 ID 的 YAML 类型；不显示 ID 内容，
不读写默认配置。输出行号仅对本次导入有效，不能据此认定不同设备上的配置相同。

If source profile IDs are repeated, import stops and identifies the two rows;
correct the source first. It never assigns a missing ID to one already used
by a saved profile, default connection, SSH jump, or per-profile shortcut.

For serial profiles, the conversion applies Tabby's global serial defaults,
the defaults for the exact group, and the profile's own options, in that order.
The converted `input_newlines` is device → terminal; `output_newlines` is
terminal → device. Existing Purrminal TOML files keep the same interpretation
and are not rewritten. If you already imported a serial profile with an older
version, compare a fresh read-only conversion with your saved settings before
replacing anything. Check the CLI warnings and confirm the device, baud rate
and line endings before opening the connection.

串口配置按 Tabby 全局默认值、直属组默认值、配置自身设置的顺序转换。
生成的 `input_newlines` 是设备到终端，`output_newlines` 是终端到设备。
已有 Purrminal TOML 不会重写。旧版已导入的串口配置可以先离线重新转换并对照，
核对命令行警告、设备、波特率和换行规则，再打开连接。

Serial and Telnet support three more rules in either direction. In native
TOML, `strip` removes CR and LF; `implicit-cr` inserts CR before every LF;
`implicit-lf` inserts LF after every CR. The latter two do not normalize
existing CRLF pairs. For example, `implicit-cr` turns CRLF into CRCRLF.
The older native value `implicit` still passes bytes through unchanged.

串口与 Telnet 的收发方向可分别选择：`strip` 去掉所有 CR 和 LF；
`implicit-cr` 在每个 LF 前补 CR；`implicit-lf` 在每个 CR 后补 LF。
后两种不会合并已有的 CRLF；旧值 `implicit` 仍保持原样。

With serial Slow Send enabled, you can still open Settings or use another
terminal while the device is receiving data. Purrminal sends queued input
in order; a full queue refuses new input rather than silently dropping or
retrying it. Closing the connection cancels pending input, not bytes already
handed to the device driver.

串口慢速发送时仍可打开设置或操作其他终端。队列满时会明确拒绝新的输入；
关闭连接可取消待发送内容，但无法收回已交给驱动的字节。

For Telnet profiles, conversion also applies the exact group's defaults over
the global defaults. Check the effective host and port before connecting.
In Telnet `readline` mode, Left/Right move by whole graphemes, Home/End jump
to the start/end, Backspace erases before the caret, and Delete erases after
it. Typing or pasting inserts at the caret. Press Enter to send the whole line. Draft text is not sent as you
type or when you close the connection. Drafts are limited to 4,096 UTF-8
bytes, and multiline paste is refused. Up/Down (or Ctrl-P/Ctrl-N) recalls
submitted lines. Down past the newest returns to your unfinished draft;
recalling a line never sends it. Each connection remembers at most 30
lines or 32 KiB in memory, never on disk. Start a line with a space to
exclude it. Hidden input is never recalled, and a remote echo change
clears recall. The same local editing and privacy rules apply to `readline-hex`.
The focused terminal shows the draft
separately from the output. Clearing it does not alter terminal text or
scrollback. If the peer enables remote echo, previously hidden text will
not reappear in the draft. Telnet is not encrypted.

For a freshly converted file, `input_newlines` is peer to terminal;
`output_newlines` is terminal to peer. Existing native TOML files without
`input_newlines` still keep received bytes unchanged. To recover the receive
rule from an earlier import, re-convert the original YAML for comparison
without overwriting your settings. Re-check older profiles originally
configured for hex input: older imports stored them as plain `readline`, so
the saved TOML alone cannot identify them. Select **Hex on Enter** manually
or compare a fresh import of the source YAML. See [Tabby’s input and newline order](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-terminal/src/middleware/streamProcessing.ts#L104-L139).

Telnet 配置会继承全局和直属组默认值。Readline 模式在按回车之前不会发送草稿；
可在光标处输入或粘贴单行文本。左右键按完整字符簇移动，Home / End 跳至行首或行尾，退格删前一个字符簇，Delete 删后一个。草稿独立显示，不占终端行数，不写入滚动历史。
上下方向键（或 Ctrl-P / Ctrl-N）可调出已发送的行；越过最新一项就回到原草稿，
仍须按 Enter 才发送。每个连接仅在内存中保留最多 30 行、32 KiB，不写入磁盘。
行首加空格可跳过记录。隐藏输入不能调出，对端切换回显时清空历史。
不支持多行粘贴；十六进制输入也遵循上述草稿和历史隐私规则。旧版本把导入的十六进制模式保存为普通整行输入，需手动选择**十六进制发送**，或重新导入原 YAML 以供对照。
Telnet 未加密。新转换的 `input_newlines` 是对端到终端，`output_newlines` 是终端到对端；
原生配置没填接收换行规则时，仍保留原始接收字节。

## Tests / 测试

The quick-start test in the README checks the app, startup CLI and config
importer. For the full suite, run `cargo test --locked --workspace`.
Some integration tests use local services or devices (such as OpenSSH and
pseudo-terminals), so a restricted runner may not exercise that full suite.

## Native Linux verification / 原生 Linux 验收

Run these commands from the repository root.

Native Linux screenshots under a private Xvfb display / 无显示器截图:
`tools/screenshot.sh [OUT_DIR]` captures the terminal split and Settings.
Build first and install Xvfb, xauth, xdotool, x11-utils, and ImageMagick.
Use `BIN=/path/to/purrminal` to choose a different build.

`tools/check-settings.sh [OUT_DIR]` verifies saving and reloading settings in a
real Linux window, including protection for malformed and newer configuration
files. It needs Tesseract and Python 3.11+ in addition to the screenshot tools.
All settings files used by the check are temporary.

`tools/check-linux-pinyin.sh [OUT_DIR]` verifies real Fcitx5 Pinyin input over
X11/XIM using two disposable local terminal panes. Install Fcitx5, its Pinyin
addon (e.g. `fcitx5-pinyin` on Debian), CJK fonts, a UTF-8 locale, and the
screenshot dependencies above. The check types Pinyin with X11 keyboard events,
checks the exact UTF-8 received by two distinct PTY children across 16 phases, and
saves the byte trace and before/after screenshots on the private display. Both
mouse and keyboard switches are tested *with* a pending Pinyin candidate.
Exit 0 requires both switches to discard that candidate; exit 3 plus a
`focus-failure` receipt means the original candidate was measured in the newly
focused pane. Missing prerequisites, unrecognized bytes and incomplete receipts
are errors, not an expected stock result. No ambient-display opt-in is accepted.
Offline oracle fixtures are not input-method evidence. This does not test
Wayland, Windows, macOS, other input methods or hardware keyboards.

With the old unpatched default build ([R23, `df98bf4`](https://github.com/conefedu/purrminal/actions/runs/48531944149)),
finish or cancel composition before switching panes: an unconfirmed candidate
can otherwise reach the new pane. Since R24 the default build includes the GPUI
X11 focus reset. In the [Ubuntu 24.04 X11/Fcitx5 Pinyin check at `e8d27bf`](https://github.com/conefedu/purrminal/actions/runs/48552530874),
the installed default **dev-profile** binary and the preview both discarded the
pending candidate on mouse and keyboard pane switches. Pressing Space then sent
only a space to the new pane. This was not a release-package test.

The optional Linux X11 preview (`tools/build-linux-focus-preview.sh OUT_DIR`)
also patches detectable autorepeat. Where the X11 server supports it, holding
Esc or a Settings shortcut no longer repeats the overlay transition or leaks
those repeats into the shell. This repeat change is not in the default build. The tool requires Git, Bash, Python 3, curl, GNU tar, patch and the normal Rust/Linux
build dependencies. It builds the checked-out commit in a temporary directory
and leaves its checksum-verified binary in `OUT_DIR`.
For a non-root Linux x86-64 preview install, see [private-prefix install,
upgrade, rollback and removal](linux-native-check.md#private-prefix-lifecycle-for-linux-x86-64-previews).
Linux x86-64 用户也可按该指南在独立目录中升级或回退预览版，不改动真实用户设置。
To check both binaries, use separate output directories:
```sh
PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET=0 BIN=/path/to/installed/purrminal \
  tools/check-linux-pinyin.sh DEFAULT_PROOF_DIR
PURRMINAL_PINYIN_REQUIRE_FOCUS_RESET=1 BIN=OUT_DIR/purrminal \
  tools/check-linux-pinyin.sh PREVIEW_PROOF_DIR
```
The modes distinguish the binaries in the receipt; a cross-pane leak fails
either check.
