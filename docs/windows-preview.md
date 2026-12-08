# Windows x64 私有试用验收 / Private Windows x64 preview

此流程不会自动发布或上传文件。发布构建、ConPTY 本地终端测试和桌面输入法是三个独立的验收项。原生 ConPTY 测试须收到子进程对写入输入的回执，只有它与构建均通过才生成 ZIP。窗口缩放、原生桌面和真实输入法仍需单独验收。

## 构建

在干净的原生 x64 Windows 工作区使用 PowerShell 7、Rust MSVC 工具链、C++ 构建工具和 Windows SDK。固定已审核的源码提交并锁定 Cargo 依赖版本，不要混用构建目录。默认 SDK 为 10.0.26100.0；如果安装了其他版本，明确传入该 SDK 的 x64 `fxc.exe`，不要从 PATH 任选一个。

```powershell
$commit = Read-Host '请输入已审核的 Purrminal 完整提交 SHA（40 位）'
$out = Join-Path $env:TEMP ("purrminal-preview-" + [Guid]::NewGuid())
pwsh -NoProfile -File .\tools\build-windows-preview.ps1 -ExpectedCommit $commit -OutputDir $out
```

构建脚本只写本机，在输出目录保留 `conpty.log`、`build.log`、ZIP 与旁边的 `.sha256` 文件。包内 `build-info.txt` 列出项目仓库、该提交的源码链接、工具链和 EXE SHA-256；项目双授权及仓库已记录的第三方声明、许可原文也随包提供。这些声明不是全部传递依赖的授权清单；此试用包不是正式 Release 或安装程序。

解压前比较 `Get-FileHash -Algorithm SHA256 -LiteralPath <ZIP路径>` 与预期 SHA-256；解压后可再核对 EXE 与 `build-info.txt`。一同收到的校验文件只能检出内容差异，不能替代可信来源或签名。

## 下载后的离线包核验

如果有包含已审核提交的源码仓库、Git 和 Python 3.8+，可以在 Windows 或其他系统上运行以下命令。
从可信渠道分别取得完整源码提交与 ZIP 摘要，不要把现场计算的摘要或随 ZIP 收到的摘要当作独立凭据。

```powershell
$commit = Read-Host '已审核的完整提交 SHA'
$digest = Read-Host '独立取得的 ZIP SHA-256'
python tools/verify-windows-preview.py 'C:\Downloads\purrminal-preview.zip' --commit $commit --sha256 $digest
```

此检查不解压、不运行 EXE：核对 ZIP 摘要、精确成员清单、构建记录中的提交及目标、EXE
摘要和 x64 映像头，并把说明书与已知许可证文本同该提交逐一比对（允许 Git 的 LF/CRLF 转换）。
通过只表示包内容符合上述核验，不是签名验证、可复现构建证明或原生 ConPTY/IME 验收。

## 实机输入验收（只用本地分屏）

1. 解压后，在**专用的临时 PowerShell 终端**中运行下列命令，从空的测试配置启动。测试期间不启用密码库，不使用 SSH、串口、Telnet 或真实账号。

   ```powershell
   $scratch = Join-Path $env:TEMP ("purrminal-ime-" + [Guid]::NewGuid())
   New-Item -ItemType Directory -Path $scratch | Out-Null
   $env:PURRMINAL_CONFIG = Join-Path $scratch 'config.toml'
   $env:PURRMINAL_SESSION = Join-Path $scratch 'session.toml'
   $env:PURRMINAL_NO_RESTORE = '1'
   $env:PURRMINAL_RECENT = Join-Path $scratch 'recent.tsv'
   Remove-Item Env:PURRMINAL_VAULT_PASSPHRASE -ErrorAction SilentlyContinue
   $env:PURRMINAL_VAULT = Join-Path $scratch 'vault'
   Remove-Item Env:PURRMINAL_UI_PROBE -ErrorAction SilentlyContinue
   .\purrminal.exe
   ```

   会话和最近配置各有独立的存储路径；连接中心的最近记录与临时配置同目录。即使关闭会话恢复，也必须保留临时会话路径。请勿直接双击 EXE，否则不会继承这组测试环境变量。

2. 确认本地默认 shell 能启动。按 `Ctrl+Shift+S` 打开右侧分屏。在两个窗格都启动 `powershell.exe -NoProfile`，并分别执行以下相同命令。等各自显示 `IME` 提示；它只回显收到的字符码点，不执行输入内容。

   ```powershell
   (Read-Host 'IME').ToCharArray() | ForEach-Object { '{0:X4}' -f [int]$_ }
   ```

3. 点左边，用实际中文输入法键入拼音，确认「中文」但先不要提交终端行。再起一次组合并按 Esc 取消，确认没有多出拼音或汉字。再起一个组合，组合未确认时点右边。右边用实际输入法确认「右边」，不要粘贴代替组词。回左边时，未确认的残留组合不应进入任一窗格。
4. 切回确认输入已结束，分别用 Enter 提交两行；左边应该恰好两行码点 `4E2D`、`6587`，右边恰好 `53F3`、`8FB9`。任何额外码点、遗漏或发错窗格都算失败。再确认普通英文、箭头键、Enter 和粘贴可用，快捷键只触发一次。
5. 记录 Windows 版本、输入法、提交 SHA、各窗格结果和是否观察到候选/预编辑。不必收集真实终端记录。退出 Purrminal，删除本次创建的测试目录，关闭临时 PowerShell。

绘制字体、IME 候选窗位置和输入写入是不同能力；如果字符缺字或候选窗位置错误，请单独记录。自动键入 Unicode 或粘贴中文不能替代实际输入法验收。
