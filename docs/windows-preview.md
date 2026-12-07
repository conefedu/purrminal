# Windows x64 私有试用验收 / Private Windows x64 preview

此流程不会自动发布或上传文件。发布构建、ConPTY 本地终端测试和桌面输入法是三个独立的验收项。ZIP 只在前两项通过后生成，不代表桌面输入法已经通过。

## 构建

在干净的原生 x64 Windows 工作区使用 PowerShell 7、Rust MSVC 工具链、C++ 构建工具和 Windows SDK。固定私有源码提交并锁定 Cargo 依赖版本，不要混用构建目录。默认 SDK 为 10.0.26100.0；如果安装了其他版本，明确传入该 SDK 的 x64 `fxc.exe`，不要从 PATH 任选一个。

```powershell
$commit = (git rev-parse HEAD).Trim()
pwsh -NoProfile -File .\tools\build-windows-preview.ps1 -ExpectedCommit $commit -OutputDir "$env:TEMP\tabby-preview-$($commit.Substring(0,12))"
```

正式验收时应使用已审核的完整提交 SHA 来代替示例中的自动取值。构建目录保留两份日志。ZIP 和 SHA-256 文件位于输出目录，包内记录 Rust、SDK、源码与 EXE 校验值。试用前先核对 ZIP 的 SHA-256。此私有试用包不是公开 Release 或安装程序。

## 实机输入验收（只用本地分屏）

1. 解压后，在**专用的临时 PowerShell 终端**中运行下列命令，从空的测试配置启动。测试期间不启用密码库，不使用 SSH、串口、Telnet 或真实账号。

   ```powershell
   $scratch = Join-Path $env:TEMP ("tabby-ime-" + [Guid]::NewGuid())
   New-Item -ItemType Directory -Path $scratch | Out-Null
   $env:PURRMINAL_CONFIG = Join-Path $scratch 'config.toml'
   $env:PURRMINAL_SESSION = Join-Path $scratch 'session.toml'
   $env:PURRMINAL_NO_RESTORE = '1'
   $env:PURRMINAL_RECENT = Join-Path $scratch 'recent.tsv'
   Remove-Item Env:PURRMINAL_VAULT_PASSPHRASE -ErrorAction SilentlyContinue
   Remove-Item Env:PURRMINAL_VAULT -ErrorAction SilentlyContinue
   .\purrminal.exe
   ```

   即使关闭会话恢复，也保留上述临时会话文件路径，不让试用接触平时的会话记录或最近连接。

2. 确认本地默认 shell 能启动。按 `Ctrl+Shift+S` 打开右侧分屏。在两个窗格都启动 `powershell.exe -NoProfile`，并分别执行以下相同命令。等各自显示 `IME` 提示；它只回显收到的字符码点，不执行输入内容。

   ```powershell
   (Read-Host 'IME').ToCharArray() | ForEach-Object { '{0:X4}' -f [int]$_ }
   ```

3. 点左边，用实际中文输入法键入拼音，确认「中文」但先不要提交终端行。再起一次组合并按 Esc 取消，确认没有多出拼音或汉字。再起一个组合，组合未确认时点右边。右边用实际输入法确认「右边」，不要粘贴代替组词。回左边时，未确认的残留组合不应进入任一窗格。
4. 切回确认输入已结束，分别用 Enter 提交两行；左边应该恰好两行码点 `4E2D`、`6587`，右边恰好 `53F3`、`8FB9`。任何额外码点、遗漏或发错窗格都算失败。再确认普通英文、箭头键、Enter 和粘贴可用，快捷键只触发一次。
5. 记录 Windows 版本、输入法、提交 SHA、各窗格结果和是否观察到候选/预编辑。不必收集真实终端记录。退出 Purrminal，删除本次创建的测试目录，关闭临时 PowerShell。

绘制字体、IME 候选窗位置和输入写入是不同能力；如果字符缺字或候选窗位置错误，请单独记录。自动键入 Unicode 或粘贴中文不能替代实际输入法验收。
