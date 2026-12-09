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
