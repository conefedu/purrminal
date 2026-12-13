# 发布审阅：原生 Cargo 依赖与声明清单

每个准备发布的平台和架构，都应先回答两个问题：这次构建选择了哪些 Cargo 包？对应提交和依赖包中能找到哪些许可、版权及附加声明原文？现有预览包的已知声明列表不能单独回答这两个问题。

## 在构建主机上生成

需要 Git、Cargo、原生 Rust 工具链、`tar` 和 Python 3.11+。提前为目标平台准备 `Cargo.lock` 对应的完整 Cargo 缓存。工具使用 `--locked --offline`，不会下载缺少的包，不运行第三方构建脚本，也不提交或发布 ZIP。

```sh
# PIN 为审核过的 40 位 Git 提交；CACHE 为直接包含 *.crate 的目录，例如
# ~/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f
python3 tools/cargo-notices.py --commit "$PIN" --crate-cache "$CACHE" \
  --output /tmp/purrminal-notices.zip --fail-on-review --list-review
```

在 Windows 或 macOS 同样选择当前原生工具链，并传入本机的缓存路径及一个**新的、位于仓库外**的 ZIP 路径。工具从指定提交的 `git archive` 读取源文件，不打包工作区里的未提交修改。以 `cargo tree -p purrminal --edges normal,build --target <Rust host>` 选择默认功能下的正常依赖、构建依赖与过程宏，不把整份锁文件、开发依赖或别的平台算进这次清单。它记录 Cargo 的依赖图，不是对最终二进制的静态链接分析。每个 crates.io 压缩包须先与锁文件中的 SHA-256 一致，工具才从中读取声明。当前仅支持 crates.io 及提交内的本地路径依赖；来源不明确、缺少缓存或摘要不符都中止，不交付半成品。

## 怎样审阅

- `inventory.json` 记录提交、锁文件摘要、目标、工具链，每个包的名称、版本、来源、原始许可字段、文件路径及内容摘要；另列仓库已经维护的项目和第三方声明。
- `texts/<SHA-256>.txt` 是未经改写的原始字节。不同包引用相同文本时只存一份。收集常见许可／版权／声明文件、许可目录和 Cargo 显式 `license-file`；不会从 `README` 的文字猜授权，也不把第三方子目录中的文本自动当作整个包的许可。
- `review` 非空表示存在机械检查不能确认的项目，例如只查到许可标识没有找到包级原文。可以从归档内的 `inventory.json` 过滤这些行；可用时 `upstream_review_hint` 提供包作者填报的公开上游仓库和固定提交，供人工核对，**不是已经验证的来源**。如果归档标明打包时工作区有未提交的改动（`git.dirty=true`），则改用 `upstream_review_dirty_base` 保留对照链接，该提交不能作为归档原文的确切来源。加上 `--list-review` 可按包名直接列出尚缺的原文或条款。记录审核到的具体路径、版本、文本及证据，不要用通用模板代替原作者声明。
- 默认生成清单后退出 0；使用 `--fail-on-review` 时，有待核实项则保留完整清单并退出 2。输入错误或不完整导致退出 1，不创建或覆盖结果文件。没有自动标记也**不等同于**全部授权义务或兼容性已经审核。

### 依赖包本身未附原文时

仅在指定的 Purrminal 提交包含[固定来源目录](../tools/cargo-notice-data/sources.json)时，生成器才使用该提交附带的补充原文；**不联网，不从当前工作区补入，不使用另一个版本的声明**。对于每条记录，它将包名、版本、锁定归档 SHA-256、原许可字段、仓库和干净的 Git 提交绑定在一起。上游清单必须与已校验归档内的 `Cargo.toml.orig` 匹配；记录了 `path_in_vcs` 的包还须匹配包路径。收录的文件来自该清单所在目录或其祖先的许可证文件，逐一核对 Git blob ID 和 SHA-256。任何已适用记录不匹配都中止生成，不静默跳过。

有四份 Windows 检出的原始清单与 Git blob 只差一致的 LF→CRLF。仅对目录中标为 `git-lf-crate-crlf` 的记录，工具要求这一映射**逐字节可逆**，同时验证两份清单各自的 SHA-256 及 Git blob ID；混合换行、单独 CR 或其他改动不通过。许可原文从不转换换行。若包声明的 GitHub 仓库地址含 `/tree/<ref>/<path>`，目录必须与归档内的 `path_in_vcs` 完全一致，实际来源仍使用归档内的完整提交而非可变分支。缺少 repository 时，仅允许以同样方式核对指向包目录的显式 homepage；输出标记该来源。

生成结果中的 `files` 仍只表示包内文件。`archive_review` 保留包内原文缺失的事实；`supplement` 单独记录上游提交、清单路径及补充文件的原路径、Git blob ID 和 SHA-256。只消除“未找到包级许可原文”这一项，其他复核项保持原样。如某个上游只有部分完整条款，则记录 `unverified_full_texts` 并保留 `upstream-full-texts-incomplete` 复核，不把找到原文等同于该包可以放行。上游仓库的声明不等于对仓库内每个文件的许可判定。

目录中的 `archive_headers` 从经过校验的 `.crate` 读取指定 Rust 源文件的文件头。按原路径核对每段 SHA-256，原始字节（包括换行）按摘要去重存入 `texts/`，**不清除任何复核标记**。

- `pathfinder_geometry 0.5.1`：9 个连续 `//` 注释头；不是已核验的上游 Git 补充文件。
- `zune-inflate 0.2.54`：3 个文件开头的块注释，共 2 份不同原文。仅允许这一核定的完整记录同时列出文件头和上游补充证据；仍缺 MIT 和 Apache-2.0 完整条款。旧版配套 ZIP 校验器不接受两类证据并列，请使用新版；新版仍可核对旧清单。

**独立复核一条上游记录：** 从对应的公开上游取得列明的提交，在其检出目录中运行以下只读命令（`REV`、`MANIFEST`、`NOTICE` 取自对应记录）。检查清单和原文的 SHA-256、原文的 Git blob ID，并将清单与已核对摘要的 `.crate` 中 `Cargo.toml.orig` 的原始字节比对。

```sh
git cat-file blob "$REV:$MANIFEST" | sha256sum
git rev-parse "$REV:$NOTICE"
git cat-file blob "$REV:$NOTICE" | sha256sum
```

上述 `cargo-notices.py` 命令只覆盖**原生默认 Cargo 依赖图**。现在普通构建固定使用仓库内的 GPUI 0.2.2 和 X11 焦点修复（清单标记 `vendored-path`），不含预览专用的自动重复补丁。Linux X11 实际预览包请使用下面的配套清单；系统／SDK 动态库、构建中生成或另行下载的材料、内嵌非 Cargo 组件、字体与主题仍须单独审核。不以这里的 ZIP 替代平台预览包原有的许可原文，也不以它代替签名、应用构建、桌面验收或正式发行批准。

## 为实际 Linux X11 预览包生成、核对配套清单

不要把默认构建的 ZIP 当作预览包的依赖清单。后者从固定的 GPUI 0.2.2 归档应用两项 X11 补丁，以路径依赖构建。对于现有四文件预览包，用生成该包的原生 x86_64 Linux 工具链，以及从构建／交接记录**独立取得**的完整提交和 `SHA256SUMS` 自身的 SHA-256：

```sh
python3 tools/linux-preview-cargo-notices.py \
  --package "$PACKAGE" --commit "$PIN" --manifest-sha256 "$SUMS_SHA" \
  --crate-cache "$CACHE" --output "$NEW_COMPANION_ZIP" --list-review --fail-on-review
```

生成器不运行包内 ELF：它核对三个实际成员的摘要、ELF 类型、构建记录和八份随包声明。在该提交的临时源码中检查已支持的构建脚本、归档及补丁摘要，按构建时的顺序重放补丁，然后用包中记录的工具链计算 `--locked --offline` 依赖图。源码及生效锁文件的摘要必须分别与构建记录一致。旧配方由 registry 锁项改为路径依赖；当前配方仅在临时清单中切换路径，锁文件不变，两项补丁仍从原始归档重新应用。生成当前配套清单时，传给 `--crate-cache` 的目录须含经过校验的 `gpui-0.2.2.crate`，普通构建的 `cargo fetch --locked` 不再下载这个归档。未来若修改构建配方或任一补丁，本命令会拒绝，须先复核新配方，不能沿用旧清单。输出必须位于包目录之外；四文件安装格式和已有安装无需改动。

清单记录实际 ELF、构建记录、原声明 tar 和外层 `SHA256SUMS` 的 SHA-256。GPUI 是有基础归档校验和、按顺序列出补丁的 **`patched-crates.io`** 包，并非普通 registry 包；声明取自重放后的源码。ZIP 内的 `preview/` 留有原始构建记录、清单和两份补丁，用于逐字节复核。不把验证包摘要当作来源签名，也不据此声称已证明每个包都静态链接进 ELF。

收件人可在 Linux 上**不启动程序、不安装 Cargo 或 Rust**，用两份独立可信的摘要核对已有包与配套 ZIP：

```sh
python3 tools/linux-preview-cargo-notices.py \
  --package "$PACKAGE" --commit "$PIN" --manifest-sha256 "$SUMS_SHA" \
  --verify "$COMPANION_ZIP" --companion-sha256 "$ZIP_SHA" --list-review --fail-on-review
```

两种模式下，`--fail-on-review` 返回 2 表示文件核对完成但有待审项；输入／摘要错误返回 1。收件人模式核对全部 ZIP 成员、补丁、声明原文和包绑定，不重建依赖图，也不从包目录自行推定两个摘要可信。

**实测记录：** 由 [1b15480](https://github.com/conefedu/purrminal/commit/1b154802609f51e831c8057ff110665d44c8932a) 构建的真实 Debian x86_64 预览中，应用测试 400 项通过，6 项忽略。两轮独立生成得到逐字节相同的 ZIP。实际依赖图共 **655 个包**（642 个普通 crates.io 包、1 个补丁版 GPUI、11 个工作区包、1 个随源码包），共 **427 份**不同声明原文，29 个包附带固定上游补充证据。收件人模式核对全部 432 个 ZIP 成员；严格模式保留 **10 个待审包**。本次产物未发布，摘要仅标识本次编译，不承诺在不同主机上再构建出相同 ELF。

| 本次本地实测文件 | SHA-256 |
| --- | --- |
| `purrminal` ELF | `7082eda49ad79acd7de42b70ef5a90743be98528734525faad95a1c3e35a3fe8` |
| 包内 `SHA256SUMS` | `05c4a14dc242d6b10b73b3f2f27998960e0fe47707a7a3030718476e4245519e` |
| 离线配套清单 ZIP | `448ab9798546e56ef3805c2bb81b01835bbab1d81048cdea89d74f6ef2e33c72` |

回归入口：`python3 tools/check-linux-preview-cargo-notices.py`。不分发任何测试 ZIP，不替代平台签名、动态库审阅、GUI 验收或发行批准。

## 已复现的 Linux 基线

对 [432c72d](https://github.com/conefedu/purrminal/commit/432c72da6920ac9024956a66a3e69c1e9d4503ec) 的 `x86_64-unknown-linux-gnu` 原生默认目标，清单包含 **655 个包**（643 个逐一核对摘要的 crates.io 包、11 个工作区包、1 个提交内的 vendored 包），保留 **414 份不同的原文**。其中 **34 个包**未自动识别到包级许可原文，须继续审核。这不是说这些包缺少许可。普通模式及 `--fail-on-review` 在相同工具链上独立运行，两份 ZIP 逐字节相同，后者按预期退出 2。

在相同 Linux 依赖图（以 `44d40f3` 的源码和锁文件为基线）复测补充目录，两次独立生成的 ZIP 逐字节一致：**23 个**包增加了固定上游来源，全部 655 个条目共引用 **420 份**不同原文。其余 **11 个**依赖的包级原文仍需核对：`convert_case`、`gpu-alloc`、`gpu-alloc-ash`、`gpu-alloc-types`、`hexf-parse`、`naga`、`pathfinder_geometry`、`russh-util`、`seahash`、`svg_fmt`、`zune-inflate`。未采用脏提交的线索、不同的原始清单或不完整的来源替代缺失证据。其他平台、嵌入材料以及人工许可审阅仍是独立要求。

### 继续核对这 11 个包

在相同 Linux 目标和锁文件上，六个包新增了固定提交的原文。两次独立运行的 655 个包共引用 **427 份**去重原文，**29 个**包附有固定上游来源。仍有 **10 个**带复核标记，而不是只剩 5 个：

- **已补全自动原文项：** [naga 25.0.1](https://github.com/gfx-rs/wgpu/tree/060a779fc5f56560215ea84bda70278cbbd31e72/naga) 的目录、清单和仓库根目录的完整 MIT / Apache-2.0 原文都已绑定。
- **5 个已补充、但仍需核对：** 三个 gpu-alloc 包保留 `COPYING`、`license/MIT` 和 `license/APACHE`，其中 Apache 文件是带链接的声明而非完整条款。[svg_fmt](https://github.com/nical/rust_debug/tree/93f414cd572b5c2781df93dbdc068ed13443d05a/svg_fmt) 的上游提供 MIT 原文，但未找到完整 Apache-2.0。[zune-inflate](https://github.com/etemesi254/zune-image/tree/69502ce83fdfecdd0beefd677e2abb3781b29d98/zune-inflate) 的仓库提供 Zlib 原文和有适用范围的 MIT/Apache 声明，未核实完整 MIT / Apache-2.0 原文。没有替发布者选择其中一种许可。
- **5 个未能绑定包级原文：** `convert_case`、`hexf-parse`、`seahash` 的已记录提交未找到包级许可文件；`pathfinder_geometry` 未能从声明的仓库验证归档指定的提交；`russh-util` 归档标记了脏工作区。均保留待查，不使用其他版本或通用文本代替。

测试工具本身：`python3 tools/check-cargo-notices.py`。小型临时 Cargo 项目验证依赖边和目标选择；合成 `.crate` 检查内容摘要、许可原文字节、去重、未审项、固定来源线索和不覆盖行为，不需要编译桌面应用。
