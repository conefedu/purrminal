# 同一提交的三平台验收 / Native qualification

普通源码、文档及备份提交不需要运行三个平台。要共同验收一个已审查的候选版本，在
`dot/named-split-readiness` 上最后一次小范围推送中更新
[`.github/native-qualification`](../.github/native-qualification) 的轮次标签。
它只是路径标记：标签不会被执行，不是版本号，实际测试对象是**这次推送的 HEAD SHA**。
单独修改一个试运行工作流仍只触发它自己；首次同时接入这三个工作流的推送本身就会触发三项，不要另推一次标记。
GitHub 使用[推送差异来匹配路径](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#git-diff-comparisons)，大批量推送或差异超时不能当作精确触发方式。

| 试运行 | 标准运行器 | 要查的原生证据 |
| --- | --- | --- |
| [Linux](linux-native-pilot.md) | `ubuntu-24.04` x64 / 100 分钟 | 完整工作区、回环 OpenSSH、双补丁预览版的 X11 分屏拖动和独立窗口；默认功能安装版（dev）和双补丁预览版都要用鼠标和键盘分别切换窗格，核对 [X11 拼音候选是否自动取消（R24 示例）](linux-native-pilot.md#r24-installed-default-and-preview-pinyin) |
| [Windows](windows-preview.md) | `windows-2025` x64 / 120 分钟 | 完整工作区、ConPTY、便携 ZIP 的安装、升级、回滚和移除；`Confirm all independent Windows gates passed on this SHA` 之后，还须核对[同一窗口及终端网格缩小、还原和应用正常退出（R22 示例）](windows-preview.md#r22-windows-native-window-geometry) |
| [macOS](macos-preview.md) | `macos-15` ARM64 / 120 分钟 | 原生 PTY、工作区、单架构 .app ZIP 及其安装和回滚 |

只在公开的 `conefedu/purrminal` 上使用这三个现有作业。[GitHub 的标准公共运行器](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#standard-github-hosted-runners-for-public-repositories)不收取运行器费用；不要替换为大型运行器。各作业仍在本机核验，不上传包或发布版本。

**怎样确认通过：** 保存推送的完整 SHA。在 Actions 中按该 SHA 和开发分支找三个不同的 `push` 运行，而不是取每个平台最近一次绿色记录。逐一核对工作流路径、事件 SHA、运行 ID、尝试次数和各验收步骤的实际结果。记录失败、忽略及平台提前返回的用例；跳过的作业不是通过。任一平台缺失或失败，只报告部分验收，不要[重跑旧提交](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs)充数。将三个运行链接和结果写入普通文档，不要为记录结果再次改动标记。本次验收不覆盖 Windows/macOS 桌面输入法、Wayland、正式安装包、签名或发布。

改动触发规则前可在本地运行 `python3 tools/check-native-qualification.py`（需 PyYAML）。首次引入标记时加 `--before <变更前的干净源码目录>`，还会确认三个原有作业保持原样。
