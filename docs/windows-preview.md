# Windows x64 私有试用验收 / Private Windows x64 preview

此流程只在本机生成预览 ZIP，不上传、不发布。当前脚本要求四项全部通过才会打包：ConPTY 子进程确认收发、MSVC release 构建成功、子进程在放大和缩小后读到正确尺寸并确认新输入，以及暂存的 EXE 在隔离配置下能显示 `--help`、对不存在的 `--profile` 以退出码 2 结束。早期提交的门槛以各自的构建脚本为准。自动调整窗口尺寸和便携 ZIP 回滚的实测记录见下文；两者都不等于人工桌面输入、中文输入法或系统安装器验收。

## 构建

在干净的原生 x64 Windows 工作区使用 PowerShell 7.2 或更高版本、Rust MSVC 工具链、C++ 构建工具和 Windows SDK。固定已审核的源码提交并锁定 Cargo 依赖版本，不要混用构建目录。默认 SDK 为 10.0.26100.0；如果安装了其他版本，明确传入该 SDK 的 x64 `fxc.exe`，不要从 PATH 任选一个。

```powershell
$commit = Read-Host '请输入已审核的 Purrminal 完整提交 SHA（40 位）'
$out = Join-Path $env:TEMP ("purrminal-preview-" + [Guid]::NewGuid())
pwsh -NoProfile -File .\tools\build-windows-preview.ps1 -ExpectedCommit $commit -OutputDir $out
```

构建脚本只写本机，在输出目录保留 `conpty.log`、`build.log`、`conpty-resize.log`、ZIP 与旁边的 `.sha256` 文件。包内 `build-info.txt` 列出项目仓库、该提交的源码链接、工具链和 EXE SHA-256；项目双授权及仓库已记录的第三方声明、许可原文也随包提供。这些声明不是全部传递依赖的授权清单；此试用包不是正式 Release 或安装程序。

解压前比较 `Get-FileHash -Algorithm SHA256 -LiteralPath <ZIP路径>` 与预期 SHA-256；解压后可再核对 EXE 与 `build-info.txt`。一同收到的校验文件只能检出内容差异，不能替代可信来源或签名。

## 云端构建核验 / Hosted build-only pilot

公开仓库 `conefedu/purrminal` 的 `dot/named-split-readiness` 分支推送修改了
[Windows 核验工作流](../.github/workflows/windows-preview-pilot.yml)本身或[共同验收标记](native-qualification.md)时触发。
它使用标准 `windows-2025` x64 运行器，匿名检出本次推送的准确提交，运行上面的
原生构建与 ConPTY 测试，再本地核验 ZIP；不缓存、不上传、不发布。
结果只适用于对应源码 SHA；工作流启动不等于测试通过。

### Full Windows workspace gate

The same single, 120-minute job uses GitHub's [standard Windows x64 runner for public repositories](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#standard-github-hosted-runners-for-public-repositories).
It fetches locked dependencies once, then runs the original ConPTY, staged EXE, local ZIP and
synthetic agent checks offline. A separate `cargo test --workspace --locked --offline --no-fail-fast`
step uses that target directory and the same native MSVC host. A green preview step alone is **not**
a green workspace. Each gate must succeed on the same event SHA; no archive or raw test log is uploaded.

[The receipt checker](../tools/windows-workspace-pilot.py) compares every unit, integration and
doctest target against Cargo metadata. It checks unfiltered libtest totals, named Windows-only cases
and both ConPTY child receipts. Unix-only OpenSSH and socat fixtures that return early must emit their
known marker under the right test. They are reported separately from exercised passes and ignored
tests. An unexpected skip, a missing target/receipt or a failure blocks acceptance. This does not
establish Windows live OpenSSH/SFTP, serial hardware, interactive desktop, IME or clean installation.
The four historical runs below predate this full-workspace gate.

The [first pilot](https://github.com/conefedu/purrminal/actions/runs/48192957481) checked
[`1b15480`](https://github.com/conefedu/purrminal/commit/1b154802609f51e831c8057ff110665d44c8932a),
not every subsequent development commit. This and the follow-up below predate
the ConPTY resize gate added in [bedd24f](https://github.com/conefedu/purrminal/commit/bedd24f48e22bdd2c879c54462b2743e9775c3b4).
No binary artifact is distributed.

首次运行在真实 Windows x64 上成功检出指定 SHA，随后在编译 SSH 库时报错：
`crates/purrminal-ssh/src/auth.rs` 的两处调用方直接使用了仅在 Unix 上提供的
`russh` 0.63.3 SSH-agent API（四条 E0599）。这是源码兼容性问题，不是
运行器排队或 SDK 缺失。此轮未执行 ConPTY 测试，未生成发布二进制或 ZIP。

At this exact commit the runner reached the native Rust compiler, which
reported four E0599 errors at `auth.rs` lines 161, 165, 204 and 205:
`connect_uds` / `connect_env` are Unix-only. The ConPTY test binary did
not compile. No Windows test receipt or preview package was produced.

### Windows follow-up / 第二次云端构建

The [second native run](https://github.com/conefedu/purrminal/actions/runs/48202926762) checked [`0ff7ae8`](https://github.com/conefedu/purrminal/commit/0ff7ae8b05a4266ef0fc1559bcd5ee18542071cf). The MSVC desktop test executable compiled and the separate synthetic Windows SSH-agent test passed once against an empty local named pipe, without real keys. The ConPTY test itself failed: it did not see the expected default shell output marker within ten seconds. That assertion runs **before** the input acknowledgement, the release build and ZIP creation. Those later stages did not pass or produce an artifact. The log does not establish why the marker was missing.

Windows 原生空代理命名管道测试已通过，但默认 shell 的输出标记超时。此记录不代表 ConPTY 输入输出已通过，也不包含尺寸、真实桌面或中文输入法验收。

### First native ConPTY and package pass / 第三次云端构建

The [third native run](https://github.com/conefedu/purrminal/actions/runs/48211733712)
checked exactly [1fdb655](https://github.com/conefedu/purrminal/commit/1fdb655b40ddfb20b124afb54ef56aea26b85028)
on the standard x64 Windows runner. Its headless test host forwards
parser-generated terminal replies, as the view does. The default-shell
output marker and a fresh child-acknowledged input round trip both passed.
The locked MSVC release executable then built. A second native child reported
80×16, 103×27 and 43×9 after real resizes and answered fresh input after each.
The separate empty local SSH-agent pipe test also passed.

The package was assembled and verified on that runner. ZIP SHA-256:
`13a94346ae803d854ace9301c7030de741d221679ed8a17982513f7dd76e703e`.
**Nothing was uploaded or released.** This is not a reusable download or a
claim of desktop/IME, clean installation, or full Windows acceptance. The
additional [staged EXE CLI check](https://github.com/conefedu/purrminal/commit/b1166603ec9ede95a516ca6195d1fb82e038bdd3)
postdates this third run; the fourth run below exercised it on Windows.

本次在指定提交上首次验证了原生 Windows x64 发布模式构建、ConPTY 双向收发和
子进程实际测得的尺寸变化。ZIP 仅在运行器本地核验；没有发布，也不代替下文的实机输入法测试。

### Staged release EXE on Windows / 第四次云端构建

[The fourth native run](https://github.com/conefedu/purrminal/actions/runs/48218716833)
checked [faee5ca](https://github.com/conefedu/purrminal/commit/faee5cada6962fddd8b6d090ee2226c6682398a5).
The locked MSVC release EXE was copied out of the build tree and its bytes
checked. With only the system directories on PATH and isolated user state,
the staged copy printed Purrminal help and rejected the nonexistent profile
with exit 2. The offline ZIP verifier independently required the
`staged-cli` receipt and matched the EXE digest to the packaged bytes.
The native ConPTY child I/O, grow/shrink plus post-resize input, and
synthetic empty SSH-agent pipe checks also passed on this commit.

ZIP SHA-256: `fa823903868325ccbb2b233d649b0d031191569e7512f02216468a2b3bab5d4f`.
No artifact was uploaded. 这次验证的是上述提交的原生 Windows 后台终端和暂存 EXE 启动；
没有打开应用窗口，不能替代图形界面、中文输入法、干净系统安装或正式签名验收。

### First unfiltered Windows run / 首次完整 Windows 工作区回归

[Windows x64 run 48382550020](https://github.com/conefedu/purrminal/actions/runs/48382550020) tested [75c74a9](https://github.com/conefedu/purrminal/commit/75c74a9228996d074bb331cb2edd6e9d90bcd170). The release build, child-observed ConPTY I/O and geometry, staged EXE CLI, local ZIP verification and separate synthetic SSH-agent pipe passed. No artifacts were uploaded.

The complete workspace **failed** (Cargo exit 101). Of 755 reported passes, 33 were known Unix-only fixture early returns: **722 exercised passes, 5 failures, 21 ignored**. The receipt checker reported no missing target or unexpected skip. The five failures were:

| Area | Where the Windows test stopped |
|---|---|
| SSH / connection flow (two tests) | Both `refused_port_is_a_network_error` and `connection_refused_and_async_api` reached the [shared raw connection-refusal assertion](https://github.com/conefedu/purrminal/blob/75c74a9228996d074bb331cb2edd6e9d90bcd170/crates/purrminal-ssh/tests/common/mod.rs#L77). |
| Telnet shutdown (two tests) | [Explicit close](https://github.com/conefedu/purrminal/blob/75c74a9228996d074bb331cb2edd6e9d90bcd170/crates/purrminal-telnet/src/lib.rs#L594) failed the final connection-closed check. [Dropping the last public handle](https://github.com/conefedu/purrminal/blob/75c74a9228996d074bb331cb2edd6e9d90bcd170/crates/purrminal-telnet/tests/server.rs#L229) failed while waiting for the idle reader to return EOF. |
| Saved split layouts (one test) | The [changed/deleted profile case](https://github.com/conefedu/purrminal/blob/75c74a9228996d074bb331cb2edd6e9d90bcd170/src/workspace_named_layout.rs#L576) stopped while preparing its local profile witness, before it could check profile substitution. |

These locations identify failing checks, not a diagnosis. The passing package tests do not establish a passing workspace, desktop/IME behavior, an installation lifecycle, or release readiness.

### R19 Windows workspace qualification

[Native Windows x64 run 48417408282](https://github.com/conefedu/purrminal/actions/runs/48417408282) passed on [473cdf7](https://github.com/conefedu/purrminal/commit/473cdf71986567ae7f437453c8498e8420c4d4ed), on its first and only attempt. The unfiltered locked workspace accounted for all 46 Cargo targets: **730 exercised passes, zero failures and 21 ignored**. The 33 Unix-only fixture early returns were excluded. Both loopback connection-refusal cases, both Telnet shutdown cases and the named-layout profile edit/removal case passed in their original suites.

The separate MSVC release build, ConPTY input/output and child-observed resize, staged EXE CLI, synthetic SSH-agent pipe and local ZIP verification also passed. The runner reported ZIP SHA-256 `62a31404732b3d04b45c8b73e15fb73c303b1bfc66ac6bb07f17771a0b9697fb`; no artifacts were uploaded. This run did not cover desktop input or IME, signing, or installing, upgrading and rolling back a distribution.

### R20 Windows portable ZIP lifecycle

[Native Windows x64 run 48437034960](https://github.com/conefedu/purrminal/actions/runs/48437034960) passed on [df3c92e](https://github.com/conefedu/purrminal/commit/df3c92ee18ab7f3a5306f80e677d7c5c75a3e8f8) on the first and only attempt. The unfiltered locked workspace accounted for all 46 Cargo targets: **739 exercised passes, zero failures, 22 ignored**. Another 33 Unix-only fixture cases returned early and are excluded. The separate ConPTY I/O and child-observed resize, staged release CLI, synthetic SSH-agent pipe and ZIP checks passed.

The same runner rebuilt [faee5ca](https://github.com/conefedu/purrminal/commit/faee5cada6962fddd8b6d090ee2226c6682398a5) and the candidate. It verified both ZIPs, installed the older one under a disposable directory, replaced it with the candidate, restored the saved older files, then removed the installation. At all three installed stages it verified the installed file set and bytes, ran the installed EXE's `--help` and checked the duplicate-profile diagnostic against private configuration. The restored EXE matched the original byte for byte. Configuration, saved session, named layouts and a neighboring file were unchanged after removal.

| Rebuilt source | Local ZIP SHA-256 | Installed EXE SHA-256 |
|---|---|---|
| Older `faee5ca` | `ce0bb07517c0dda9166c03cca4b29f06a8d9ca1bd07c4b9e5aa2fbd5351c1631` | `0908cf449131e1249632648614df1defc0d325c248cb7bef57557640c8c43442` |
| Candidate `df3c92e` | `79e66dda2a5a19697c824a4d76939f974d7783869b5c2ff9bd981bbcbb1c977a` | `07489e5ee54c6f878936517bdc2a140602eb7a6947e7fcc6f994f1a16f9274a9` |

No artifact was uploaded. This is a **portable ZIP** lifecycle check, not a Windows system installer, an automatic updater, a signed release, or a test of a visible window or IME.

### R22 Windows native window geometry

[Windows x64 run 48460036767, attempt 1](https://github.com/conefedu/purrminal/actions/runs/48460036767) launched the verified staged executable for [`d9f0c51`](https://github.com/conefedu/purrminal/commit/d9f0c5184cfd5f983d268f26650eb4d27196f39f) in a disposable profile. The probe identified a shown top-level window belonging to its own application process, resized that same window, and restored it. Client width × height went from **900×620 to 708×508 and back to 900×620**. The same directly launched terminal child independently read its console size as **115 columns × 30 rows, then 90×24, then 115×30**. Application exit after `WM_CLOSE` was 0.

The locked workspace accounted for all 46 Cargo targets: 748 exercised passes, 0 failures, 23 ignored; 33 Unix-only early returns were excluded. ConPTY I/O, staged EXE command-line checks, the test-only agent pipe, and the two-version portable ZIP lifecycle also passed. No artifact was uploaded. Programmatic window sizing does not establish visible rendering, interactive focus, keyboard input, IME, signing, or system-installer behavior.

## 下载后的离线包核验

如果有包含已审核提交的源码仓库、Git 和 Python 3.8+，可以在 Windows 或其他系统上运行以下命令。
从可信渠道分别取得完整源码提交与 ZIP 摘要，不要把现场计算的摘要或随 ZIP 收到的摘要当作独立凭据。以下命令要求当前构建脚本提供的 `staged-cli` 级别回执：

```powershell
$commit = Read-Host '已审核的完整提交 SHA'
$digest = Read-Host '独立取得的 ZIP SHA-256'
python tools/verify-windows-preview.py 'C:\Downloads\purrminal-preview.zip' --commit $commit --sha256 $digest --require-receipt staged-cli
```

此检查不解压、不运行 EXE：核对 ZIP 摘要、精确成员清单、构建记录中的提交及目标、EXE
摘要和 x64 映像头，并把说明书与已知许可证文本同该提交逐一比对（允许 Git 的 LF/CRLF 转换）。
核验早期包时，请用该包自己的提交、独立取得的摘要和当时的回执级别（`io`、`geometry` 或 `staged-cli`）。保留包内当时的 `windows-preview.md`，不要换成新版。通过只表示包与固定源码的构建记录相符，不是签名验证、可复现构建证明或原生 ConPTY/IME 验收。

For an older ZIP, use its own pinned commit and independently trusted digest. Request only the receipt level supported by that commit, and leave the bundled guide unchanged. Replacing it with the latest guide invalidates the archive digest and the guide's match to the pinned source.

用本版本的核验工具检查已经解压或回滚的便携副本时，可在上一条核验命令末尾追加
`--installed-exe 'C:\Portable Apps\Purrminal\purrminal.exe'`。工具先按指定提交、摘要和回执级别核验整个 ZIP，
再只读比较本地 EXE 的字节。相符才会显示 `Installed EXE matches`；缺失或不符会返回非零。
这不核验安装目录中的其他文件，也不安装、替换或运行程序。

要排查升级或回滚后残留的旧文件，请改用 `--portable-dir 'C:\Portable Apps\Purrminal'`，不要同时传 `--installed-exe`。
请指定只含解压结果、核验期间无人改动的独立目录，路径不含 `..`、链接或重解析点。工具先核验 ZIP，
再只读比对目录结构、大小写和各文件的原始字节（包括说明书、许可文本和构建记录）。缺项、多余文件或空目录、
换行被改写等都会失败。看到 `Portable directory matches` 只表示本次文件比对通过，不代表实际运行或升级流程通过。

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
