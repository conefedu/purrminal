# Importing SSH profiles from Tabby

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
