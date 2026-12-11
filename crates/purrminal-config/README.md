# Importing settings from Tabby

## Reduced motion / 减少动态效果

If you disabled interface animations in Tabby (`accessibility.animations: false`),
import preserves that preference as `appearance.reduced_motion = true`.
An explicit `null` also disables animations in [Tabby’s tab strip](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/components/appRoot.component.pug#L40-L44).
A missing setting or `true` keeps Purrminal’s default, which still respects the
system reduced-motion preference. An unreadable value or a YAML merge hiding
the setting gives a warning and selects reduced motion; set a boolean explicitly
in a copy if necessary. The separate cursor-blink setting is unchanged.

在 Tabby 中关闭界面动画后，导入会开启 Purrminal 的“减少动态效果”。
未设置或设为 `true` 时仍尊重系统的减少动态效果偏好。如果配置值无法读取，
导入器会提示并采用减少动态效果；需要时可在 YAML 副本中明确填写布尔值。

## Local, serial and Telnet tab titles / 本地、串口和 Telnet 标签标题

For saved local, serial and Telnet profiles, `disableDynamicTitle: true` keeps the
profile name on the tab instead of letting the session rename it. An explicit
`false` or `null` allows title updates even when a default fixes the title.
The importer reads the first setting it finds: the profile itself, the matching
group **ID**'s defaults for that provider, then `profileDefaults` for that
provider. Without a setting, titles remain dynamic. Parent groups, group display
names and defaults for another provider do not apply. The generated fallback
shell is unaffected. If the effective flag is malformed or hidden by a YAML
merge, the importer warns and keeps the profile title; set a boolean explicitly
in a copy to choose otherwise. See Tabby's [profile default layers](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/services/profiles.service.ts#L405-L413)
and [tab creation](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/services/profiles.service.ts#L183-L191).
Before version 5, [Tabby rebuilt groups from the group names on profiles](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/services/config.service.ts#L406-L436)
and discarded their defaults. In those files, local, serial and Telnet titles
use only the profile and global flags. The same rule applies to local shell
launch options and exit behavior: matching an old name to a discarded group ID
must not select a different program or close the tab. A versionless fragment
with only modern rows still uses the modern group rule.

For a pre-v5 local shell, the group written into the profile list is a
flat group with the original display name. A stale declared ID or matching
declared label can't supply a different label, parent or icon. Repeated exact
names share a group; whitespace-only names leave the shell ungrouped.
Declared groups are retained for other profiles; this is not a full migration
of the old group catalog or a change to any connection settings.

导入本地、串口或 Telnet 配置时，标签标题优先采用配置自身的设置，其次是直属
分组中该类型的设置，最后是该类型的全局设置。`true` 固定显示配置名称；
显式填写 `false` 或 `null` 则允许会话更新标题。父分组和其他连接类型的设置
不会生效，自动生成的默认 Shell 也不受影响。
版本 5 以前的 Tabby 会按名称重建分组。导入旧配置时，本地、串口和 Telnet
标签标题只采用配置自身或全局设置。本地 Shell 的启动选项和退出行为也不会
继承废弃分组的设置，即使旧分组名恰好与该分组的 ID 相同。
旧版本地 Shell 的分组按原名平铺展示，纯空白表示未分组；不会因为同名的旧
分组 ID 而显示到另一个名称或父分组下。其他配置的分组和连接设置不变。

## Keeping local tabs after the shell exits / 本地 Shell 退出后保留标签页

For saved local profiles, **When a session ends** follows the profile, its
direct group ID, then the global local-profile defaults. `keep` retains the
ended tab and its output; `close` or `auto` closes a normally exited local
shell. Without a setting the default is `auto`. Explicit `null` masks any
inherited value and keeps the tab, matching [Tabby's close condition](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-terminal/src/api/baseTerminalTab.component.ts#L795-L810)
and [local exit handling](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-local/src/components/terminalTab.component.ts#L121-L127).
Unknown values, a hidden YAML setting, or `reconnect` on a local shell
produce a warning and keep the tab open rather than discard output. This
does not relaunch anything or affect remote profiles or the generated shell.

本地配置现在会继承直属分组或全局的“会话结束时”设置。选“保留”后，
Shell 退出不会清掉标签页和输出；显式 `null` 同样保留。无法识别的值
会提示并保留标签页，不会自动重启程序。

## Serial and Telnet session end / 串口和 Telnet 会话结束

The importer now retains serial and Telnet `behaviorOnSessionEnd` from the
profile, its direct group's defaults for that provider (schema v5 or later),
or its global provider defaults, in that order. Pre-v5 groups are discarded;
a modern versionless fragment still uses direct group IDs. `keep` keeps the
ended pane and scrollback; an explicit null masks any inherited value and
also keeps the pane. A missing value uses `auto`. If the effective setting
is unreadable, the importer warns without printing it and keeps the pane.
`close`, `auto`, and `reconnect` are retained in the native configuration.
Import does not open a connection or implement Tabby's [reconnection
or manual-disconnect behavior](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-terminal/src/api/connectableTerminalTab.component.ts#L65-L103).

导入串口和 Telnet 时，会依次查找配置自身、直属分组和该类型的全局“会话结束时”
设置。版本 5 以前不使用旧分组的默认值。显式 `null` 会覆盖继承值并保留输出；
无法识别的设置会提示并保留输出。记录 `reconnect` 不代表实现了自动重连。

## SSH profiles

`purrminal-config-import` refuses to convert a profile with an active
`options.proxyCommand`, even with `--force`. [Tabby v1.0.238](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/ssh.ts#L387-L397)
passes the program its arguments directly. Purrminal's native `proxy_command`
instead expands placeholders and passes the result to the platform shell.
Copying the same text can change what runs when you connect. The importer does
not run the command, print it, or substitute a direct connection.

Keep the original YAML. To import other profiles, use a copy containing only
unaffected profiles and their dependencies. For the affected connection, set
up the intended route manually in native TOML and check it before connecting.
If you used an older importer, review any imported `proxy_command` before
reconnecting. Existing native TOML is not changed.

**从 Tabby 导入 SSH 配置：** Tabby 直接传入程序参数，Purrminal 的
`proxy_command` 则先展开占位符，再经系统 Shell 执行。导入器不会原样复制
生效的 `proxyCommand`，也不会悄悄改为直连；`--force` 不会跳过这项检查。
保留原始 YAML，可用仅含不受影响配置及其依赖的副本导入其他连接。有代理命令的
连接需在原生 TOML 中手动配置并核对路由。如果用过旧版导入器，请在再次连接前
检查已导入的 `proxy_command`。原生 TOML 不会被重写。

### Authentication and key references

SSH usernames use the profile's `options.user`, then the direct group's
SSH defaults, then the global SSH defaults. If none specifies a username,
[Tabby's provider default](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/profiles.ts#L15-L22)
is `root`. Otherwise the importer requires a
nonempty literal string: Tabby can ask for a username or resolve a leading
`$` from its launch environment, whereas Purrminal signs in with the
literal configured name. An explicit null or empty username, a leading `$`,
or a non-text value stops import; it never substitutes `root` or reads an
environment variable. If you want a fixed account instead, set that reviewed
username in a separate copy of the YAML and import the copy. A dollar sign
elsewhere in a username is literal. See [Tabby's login handling](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/ssh.ts#L463-L482).

**SSH 用户名：** 导入时依次采用配置自身、直属分组、全局的 `options.user`；
三处都未设置才使用 Tabby 默认的 `root`。如果生效值是 null、空字符串、非文本
或以 `$` 开头，导入会中止，不会改用其他账户，也不会读取环境变量。如需改为
固定账户，请核实用户名并填写在 YAML 副本中，再导入副本。

The importer resolves `auth` and `privateKeys` per field: profile overrides
its direct group's SSH defaults, then the global SSH defaults. A key list
replaces the whole inherited list; `[]` clears it. Password, public-key,
agent and keyboard-interactive mode are retained; a null `auth` selects
automatic mode. Empty ordinary lists leave key discovery to the native SSH
client; this does not reproduce Tabby plugins or their key discovery order.
Inline passwords are omitted, including those in inherited defaults.

Key files are **never opened** during import. The converter keeps ordinary
absolute Unix or drive-absolute Windows paths, removing only Tabby's optional
literal `file://` prefix without decoding escapes. Keep the target OS and
the location of its files in mind. Tabby's desktop provider does not expand
`~`, while native SSH does, so home-relative paths, other relative paths,
UNC paths, provider references and `%h` / `%r` substitutions are refused.
Use a reviewed absolute file path in a separate copy; do not paste key data.

In automatic or agent mode, Tabby tries the selected agent identities before
the rest. Native SSH cannot preserve this priority, so a nonempty key list
in either mode is refused, not silently broadened. Review these profiles
manually. To use file-only authentication deliberately, choose `publicKey`
with explicit key paths in a copy; do not clear a list just to force import.
This policy only governs Tabby migration, not loading existing native TOML.
See [Tabby's auth planner](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/ssh.ts#L164-L264)
and [filesystem provider](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-electron/src/services/fileProvider.service.ts#L32-L39).

**认证与密钥路径：** 按配置项分别采用当前配置、直属分组、全局 SSH
默认值；密钥列表整体替换，并不合并。只迁移认证方式及明确的本地绝对
路径，不读取密钥文件或导出密码。自动或代理认证若指定了密钥，因无法保持
Tabby 选用代理身份的先后顺序，导入会中止。请保留原文件，单独核对认证
方式；不要为了绕过提示而清空密钥列表。

### Terminal type requested by SSH shells / SSH 终端类型

If a set of saved SSH profiles uses a terminal type such as `vt100`, import
keeps the setting from each profile's `options.term`, then its direct group
**ID**, then `profileDefaults.ssh`. A nearer null, blank or non-text value
resets it to `xterm-256color`, rather than using the lower layer. Nonempty
text is trimmed, preserving its case. This selects the terminal name sent
when requesting an SSH PTY; it does not install remote terminfo entries or
change native authentication, keyboard mappings or the local emulator.
See Tabby's [profile defaults](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/services/profiles.service.ts#L405-L414)
and [shell PTY request](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-ssh/src/session/shellChannel.ts#L19-L39).

同组 SSH 配置不再丢失共用的终端类型。配置本身优先于直属分组和全局默认值；
显式空值、空白或非文本值恢复为 `xterm-256color`，不会继承下一级。
