# macOS 本地预览包 / Local macOS preview

构建命令只制作供本机验收的单架构 `.app` ZIP，不上传、不安装，也不使用发行证书。云端另在一次性测试主目录内检验安装和回滚，不触碰系统或日常应用目录。Apple Silicon 和 Intel 须分别用对应的原生机器运行。Linux 的合成包测试不代表在任何一台 Mac 上执行过。

## 在原生 Mac 构建

准备独立的测试账号、Git、Python 3.11+、对应架构的 Rust 工具链及含 macOS SDK 和 Metal 工具的 Xcode。先确认 `xcrun --sdk macosx --find metal` 和 `xcrun --sdk macosx --find metallib` 均可用。不要使用真实连接、密码库或日常配置。构建可能需要下载 Cargo.lock 锁定的依赖；如已缓存，可设置 `CARGO_NET_OFFLINE=true`。输出目录的父目录须存在，输出目录本身不能存在，也不能位于源码树内。

在已审核提交的干净源码仓库里运行：

```sh
printf '已审核的完整提交 SHA: '; read -r commit
out="$(mktemp -d)/preview"
python3 tools/macos-preview.py build --commit "$commit" --output "$out"
```

构建从指定提交导出源码，使用独立的 Cargo 目标目录。先验证 release 二进制与本机架构相符，且仅链接系统动态库。随后用真实 PTY 子进程分别验证输入回执、放大缩小后的尺寸和终端光标位置回复，再运行锁定依赖的 release 工作区测试。任一步失败都不会生成 ZIP。预览包只包含以下内容：

- `Purrminal Preview.app`：可执行文件、与项目版本相符的 Info.plist、项目双许可证和仓库已记录的第三方声明等。
- `build-info.json`：已审核提交、目标架构、工具链、SDK、Cargo.lock 和最终可执行文件的 SHA-256。

只做本机 ad hoc 签名，不访问 Apple 账号。脚本先重读 ZIP，再用系统工具在临时目录解包，验证包内应用签名，并在只有系统工具路径和独立配置的环境中确认该副本能输出帮助，且选择不存在的配置时以状态 2 退出。这些步骤成功才会写出 ZIP 及配套的 `.sha256`；测试与构建日志保存在输出目录，不随包发布。重复运行要给新目录。通过这些检查仍不能证明 GUI、输入法、升级流程或干净系统均可用。

## Apple Silicon 云端验收 / Hosted ARM64 pilot

公开仓库 `conefedu/purrminal` 的 `dot/named-split-readiness` 分支推送修改了[该工作流](../.github/workflows/macos-native-pilot.yml)本身或[共同验收标记](native-qualification.md)时触发。使用[公共仓库免费的标准 GitHub 运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#standard-github-hosted-runners-for-public-repositories) `macos-15`，不启用较大型号。运行器以匿名 Git 精确取回事件提交，使用镜像上的 Xcode 16.4，不请求令牌权限、不上传产物、不持久化缓存、不更改仓库设置。锁定依赖取回后离线构建，测试状态和预览包均只保存在一次性机器上。

日志分别记录原生 release 构建、三个指定 PTY 测试、工作区测试命令、解包后的签名与 CLI 验证、最终 ZIP 摘要。只把实际出现的成功记录算作对应提交的证据；这不证明每个可选 OpenSSH / 串口用例都实际运行。即使全部通过，也不是 Intel 机器、Finder 启动、图形界面、输入法、正式签名或公证的验收。

### 首次原生结果

[Apple Silicon 实测](https://github.com/conefedu/purrminal/actions/runs/48233914431)使用 [33282e4](https://github.com/conefedu/purrminal/commit/33282e443e756066588735dbdbcdd41ce6ce87f0)。原生 ARM64 release 可执行文件通过架构及系统动态库检查。三个指定的真实 PTY 测试均通过：子进程确认收到输入、依次看到放大和缩小后的尺寸，并收到终端光标位置回复。

随后，完整工作区命令在应用测试目标失败：398 项通过、1 项失败、10 项忽略。失败的是 `workspace::keymap_tests::unimplemented_shortcuts_leave_input_and_supported_shortcuts_alone`；这组数字不是整个工作区的通过数。打包门槛阻止了后续 ad hoc 签名、解包 CLI 检查和 ZIP 交付，没有上传文件。这不是 Intel、图形窗口或 IME 的验收。

### 第十二轮原生结果

[第二次 Apple Silicon 实测](https://github.com/conefedu/purrminal/actions/runs/48243658882)使用 [c5810cd](https://github.com/conefedu/purrminal/commit/c5810cdbdd469b9d54161c4ceb601720e27d5300)。ARM64 release 可执行文件再次通过架构与系统动态库检查，三个真实 PTY 用例全部通过。应用单元测试 **407 通过、0 失败、11 忽略**；日志逐项确认上轮失败的快捷键用例以及新增的 Shift+PageUp/Down 平台默认值与用户覆盖用例均通过。这不是图形窗口按键实测。

工作区命令随后在配置单元测试目标停止：**60 通过、1 失败**。日志将失败定位到 `tests::imports_tabby_yaml`（`crates/purrminal-config/src/tests.rs:312`）。核对该提交的源码可见，测试假定样本里的 `Ctrl-Shift-C` 与当前系统的复制默认键一致，无需保留为覆盖项；这对 Linux 和 Windows 成立，macOS 默认是 `Cmd-C`。尚未在原生 Mac 上验证这项测试的修正。工作区退出码为 101，未进入 ad hoc 签名、解包 CLI 或 ZIP 核验，没有上传产物。

### 第十三轮原生结果

[第三次 Apple Silicon 实测](https://github.com/conefedu/purrminal/actions/runs/48279557407)使用 [c425e05](https://github.com/conefedu/purrminal/commit/c425e05f22ed9011d06a414b21f7b682bd9e8e35)。ARM64 release 可执行文件通过系统动态库检查，三个真实 PTY 用例通过。原生工作区日志确认两项应用快捷键回归通过；配置目标中的 `tests::imports_tabby_yaml` 和 `import::hotkey_tests::copy_import_omits_only_the_target_platform_default` 也都通过。上轮的配置测试阻塞已解除。

本次命令在某个测试目标失败后仍运行其余目标。剩余两项失败分别是远程连接目标的 `refused_port_is_a_network_error`（该目标 12 通过、1 失败），以及 OpenSSH 目标的 `connection_refused_and_async_api`（9 通过、1 失败）。它们都调用同一个本地回环测试辅助函数。OpenSSH 用例的日志明确指向 `crates/purrminal-ssh/tests/common/mod.rs:64`：测试先要求系统报告连接被拒绝，再检查客户端的错误处理，失败发生在这项前置检查。日志没有给出实际系统错误，也没有给出另一用例的断言位置，不能据此断定两者完全同因或产品连接有错。工作区命令未通过，未生成或上传 ZIP，不算签名、安装或 GUI 验收。

### 第十四轮：Apple Silicon 预览包通过

[原生运行](https://github.com/conefedu/purrminal/actions/runs/48288436341)在 [dabed68](https://github.com/conefedu/purrminal/commit/dabed682f3de5e481a255fe8ec23398247dc1ee9) 上完成。ARM64 release 可执行文件通过架构与系统动态库检查；三个 PTY 子进程用例均通过。锁定依赖的 release 工作区测试命令也通过了。日志记录的部分测试目标如下（不是工作区总数）：

| 测试目标 | 通过 / 失败 / 忽略 | 单独核对的回归 |
| --- | --- | --- |
| 应用单元测试 | 410 / 0 / 12 | 两项键位与用户覆盖规则 |
| 配置单元测试 | 63 / 0 / 0 | Tabby YAML 导入与平台复制默认键 |
| SSH 的 `openssh` 目标 | 10 / 0 / 0 | `connection_refused_and_async_api` |
| 远程连接的 `live_sshd` 目标 | 13 / 0 / 0 | `refused_port_is_a_network_error` |

两个连接拒绝用例均在原生 Mac 上运行并通过；它们不依赖可选的 sshd 工具。这解除上一轮的打包阻塞，但不证明其余每项可选外部工具用例都实际运行。

构建机生成本地预览 ZIP，以系统工具解包，验证应用的 ad hoc 签名，再在隔离配置中运行包内可执行文件：帮助输出正确，不存在的配置返回 2。工作流最后按提交与架构独立复核 ZIP；本次 SHA-256 为 `09ca6967cbada2c82fa0e7f0421bd3cbf06b70349e33565bc306c2e3cd6a3ace`。没有上传任何文件，摘要不是下载地址。此结果不覆盖 Intel、Finder 启动、GUI/IME、干净系统升降级，也没有使用 Developer ID、申请公证或发布 V1.0.0。

### 两个提交的本地安装、升级与回滚验收

CI 在同一台标准 Apple Silicon 运行器上顺序构建事件提交和已通过第十四轮验收的基线 `dabed682f3de5e481a255fe8ec23398247dc1ee9`。两者均须通过各自的原生构建、PTY、完整工作区、临时签名和 ZIP 核验。每次构建的目标目录用完即清理，Cargo 依赖只在该次运行内共享。没有从历史运行下载产物；重建的 ZIP 不要求与上次运行的 ZIP 逐字节相同。这里比较的是不同提交和不同签名后可执行文件的摘要，不是按版本号进行自动升级。

`tools/macos-preview-lifecycle.py` 先核对两个 ZIP 的指定提交、ARM64 架构及可信摘要。它只会新建临时主目录，没有接受安装目标路径的选项。在其中的 `Applications/Purrminal Preview.app` 依次安装基线、整体替换为候选版、恢复先前保存的已安装基线，最后只删除该临时安装。每次激活都逐文件比对包内内容、验证签名、运行已安装路径中的 `--help`，再确认同一份临时用户配置中的重名配置能被识别并以状态 2 拒绝。整个过程中还检查会话文件、命名布局及无关文件原样保留；这不等于验证了 GUI 中重开会话或回放布局。维护者可用 `python3 -B tools/check-macos-preview-lifecycle.py -v` 运行跨平台合成回归，不运行真实的 Mac 程序。

原生日志应有四条顺序记录：`installed baseline`、`upgraded to candidate`、`rolled back to baseline`、`removed private installation`。只有实际通过的步骤可计入对应提交的验收；一次性机器上的结果不代表 Finder 拖放、Gatekeeper 隔离、公证、Intel、系统范围安装、用户数据迁移或自动更新器已经验证。这不是向用户提供的安装/卸载工具，不要以刚下载的 ZIP 自报的摘要作为可信输入。

### 第十六轮原生结果

[Apple Silicon 验收记录](https://github.com/conefedu/purrminal/actions/runs/48311543747)对应候选提交 [b4d92c4](https://github.com/conefedu/purrminal/commit/b4d92c4278fce275872a2afdd8af0cfc7f2c64db)。ARM64 release 程序构建成功，只链接系统库；三个原生 PTY 用例通过。完整工作区命令退出 101：应用单元测试 **420 通过、1 失败、14 忽略**。已有两项快捷键、两项导入和两项连接拒绝回归仍然通过，不能据此将工作区判为通过。

失败的是 SFTP 上传选择测试。日志将 panic 定位到[第 140 行](https://github.com/conefedu/purrminal/blob/b4d92c4278fce275872a2afdd8af0cfc7f2c64db/src/remote/sftp_panel/upload_selection.rs#L133-L146)：测试在临时目录创建文件名以原始字节 `0xff` 结尾的文件时失败，尚未调用产品代码检查上传列表。这不是一次传输失败；日志未报告该文件操作的具体错误码。

打包按设计停止：没有候选预览 ZIP，没有重建旧版，没有执行安装、升级、回滚或移除，上传产物为零。合成生命周期检查通过，不替代这些原生步骤。

### 第十七轮：Apple Silicon 临时安装与回滚

[原生运行记录](https://github.com/conefedu/purrminal/actions/runs/48321059935)在同一台 `macos-15` ARM64 运行器上分别构建了[候选版 cf74efc](https://github.com/conefedu/purrminal/commit/cf74efc5900bbc608b4c71ea6a289a064eefae06) 和[基线 dabed68](https://github.com/conefedu/purrminal/commit/dabed682f3de5e481a255fe8ec23398247dc1ee9)。两版都通过了三个真实 PTY 用例、锁定依赖的 release 工作区测试和解包后的临时签名与 CLI 核验。候选版的应用单元测试 **424 通过、0 失败、14 忽略**；上轮失败的 SFTP 上传选择用例 `upload_selection_rejects_lossy_file_and_directory_collisions_before_queueing` 在此目标中通过。它验证的是对不可表示文件名的判断，不要求 macOS 文件系统能创建该文件，也不是一次真实上传。

| 这次运行构建的预览 ZIP | SHA-256 |
| --- | --- |
| 候选版 cf74efc | `aa735be3d48cfbc7eee52c571c6ba193684723b48033d5c9784bcd0e17816d3d` |
| 重建的基线 dabed68 | `eb34a27ddc65fe4e797f6c9a157c5e830c468c89bb5cbfafae8101cb06b306d6` |

在临时用户的 `Applications` 目录中，依次安装基线、替换为候选版、恢复先前保存的基线、移除应用。三次激活都验证了已安装应用的 ad hoc 签名、帮助输出及对临时配置里重名配置的拒绝；回滚后的可执行文件摘要与首次安装完全相同。配置、会话、命名布局及旁边的无关文件保留原样。没有上传产物，这两个摘要不是下载链接。

此结果只属于上述两个提交，不涵盖其后合入的配色迁移及预览诊断修正。它也不代表 Finder 启动、GUI/IME、Intel、Gatekeeper、正式签名、公证、自动更新器或面向用户的发布已通过。

## 离线核验已有 ZIP

在包含已审核提交的仓库运行；核验器在 macOS、Linux 或 Windows 上均只读取，不解包、不执行。请分别确认审核过的源码 SHA、预期的架构和**独立可信来源提供的** ZIP SHA-256，而不是把刚下载 ZIP 的现场摘要当作可信值。

```sh
python3 tools/macos-preview.py verify /path/to/preview.zip \
  --commit "$commit" --arch arm64 --sha256 "$trusted_sha256"
```

Intel 包使用 `--arch x86_64`。此检查比对 ZIP 摘要、成员、权限、Info.plist、单架构 Mach-O 类型、锁文件与可执行文件摘要和许可证原文。只核对签名资源文件的存在，不认证签名身份，也不能证明二进制一定编译自所声明的源码。桌面平台准入须另外完成原生窗口、键盘/IME、PTY resize、Finder 启动及干净安装、升级、回滚等验收。

维护者可运行 `python3 tools/check-macos-preview-package.py` 离线回归打包流程。该测试使用替代的 Xcode/Cargo 输出以及不可运行的 Mach-O 头，不能计为 macOS 构建或原生验收。

本地 ad hoc 签名不是 Developer ID，也不代表已经公证。不要为运行这类预览关闭系统保护。准备面向用户分发时，应按 [Apple 的 macOS 分发说明](https://developer.apple.com/macos/distribution/)另行处理正式签名和公证。
