# Tabby 功能对齐与 Purrminal 发布验收

**当前：开发版，未达到正式发布门槛。** 本页管理面向用户的功能验收；[早期移植对照](PARITY.md)仍可用于查找架构来源，但其空白状态不代表功能缺失或已经通过。

## 第二十四轮：普通 Linux 安装版不再把拼音候选词送入新窗格

[Ubuntu 24.04 x64 原生验收](https://github.com/conefedu/purrminal/actions/runs/48552530874)在[提交 `e8d27bf`](https://github.com/conefedu/purrminal/commit/e8d27bfc6e4efea0032aa2a1817d8c39eb911ec6)首次通过。用 Fcitx 5 输入拼音、保留“你好”候选，再用鼠标或键盘切换窗格并按空格，目标窗格的终端子进程都只收到一个空格。正常提交“你好”和“中国”、按 Esc 取消和普通按键输入也通过。默认功能的开发配置安装版与独立的双补丁预览版分别记录了 16 组双窗格字节快照。

这关闭了上一轮在 X11/Fcitx 5 拼音上复现的串窗格问题。完整 Ubuntu 工作区 827 项通过、0 失败、24 忽略。结果不覆盖 Wayland、其他输入法、Windows、macOS 或优化后的正式安装包；V1.0.0 仍未达到发布门槛。详见[安装版和预览版的独立结果](linux-native-pilot.md#r24-installed-default-and-preview-pinyin)。

## 第二十三轮：默认 Linux 构建的跨窗格中文输入阻塞

[Ubuntu 24.04 x64 首次验收](https://github.com/conefedu/purrminal/actions/runs/48531944149)在[候选提交 `df98bf4`](https://github.com/conefedu/purrminal/commit/df98bf401485a0e495d9b02aaff1de14cd590df5)失败。用 Fcitx 5 拼音输入“你好”但不确认，用鼠标或键盘切到另一窗格，再按空格，默认构建会把“你好”写入新窗格的终端子进程。带固定 GPUI 补丁的预览构建在相同两种切换下都只输入空格。默认构建的完整工作区测试通过 827 项、0 失败、24 忽略，但不能替代这项真实输入验收。

这是该提交上复现的 Linux X11 默认构建发布阻塞；不能据此判断 Wayland、其他输入法或其他平台。参见[两个构建的 PTY 字节与测试范围](linux-native-pilot.md#r23-real-pinyin-across-split-panes)。

## 第二十二轮：Windows 原生窗口尺寸与关闭

[Windows x64 原生验收](https://github.com/conefedu/purrminal/actions/runs/48460036767)在[候选提交 `d9f0c51`](https://github.com/conefedu/purrminal/commit/d9f0c5184cfd5f983d268f26650eb4d27196f39f)验证了同一应用窗口的缩放和正常关闭。窗口客户区从 900×620 缩至 708×508 并还原；窗口内同一个终端子进程实际读到 115×30 → 90×24 → 115×30 （列×行）。探针发送 `WM_CLOSE` 后应用以 0 退出。完整工作区实际通过 748 项、0 失败、23 忽略；33 个仅限 Unix 的提前返回不计入通过数。

这是一次 Windows 单平台验收，未测量画面、真实键盘、焦点切换或中文输入法。参见[回执和范围](windows-preview.md#r22-windows-native-window-geometry)；上一轮同一提交的三平台结果仍单独记录。

## 第二十一轮：同一提交的三平台原生验收

三个独立的 `push` 作业均在首次尝试通过；验证的是[同一候选提交 `7bf54fb`](https://github.com/conefedu/purrminal/commit/7bf54fbb4f3ee52e0971e7f99b4c5cdd7601a410)，不是把不同版本的绿色记录拼在一起。

| 原生作业 | 该提交实际验证的范围 |
|---|---|
| [Ubuntu 24.04 x64 / X11](https://github.com/conefedu/purrminal/actions/runs/48448477908) | 完整工作区 811 项通过、0 失败、23 忽略。两组真实 OpenSSH 回环另行通过 10/10 和 15/15，不重复计数。补丁版预览程序通过 X11 分屏拖动、键盘缩放与输入路由，以及复制标签和打开独立窗口的检查。 |
| [Windows x64](https://github.com/conefedu/purrminal/actions/runs/48448477915) | 核对全部 46 个 Cargo 目标，746 项实际通过、0 失败、23 忽略；另有 33 项 Unix 专用用例提前返回，不计入通过数。ConPTY 输入输出与尺寸变化、已暂存 EXE 的命令行、便携 ZIP 的安装、替换、回滚与移除均通过。 |
| [macOS Apple Silicon](https://github.com/conefedu/purrminal/actions/runs/48448477990) | 锁定依赖的 release 工作区测试命令通过；其中应用目标 439 项通过、0 失败、17 忽略（不是工作区总数）。三个真实 PTY 检查全部通过，ARM64 预览包的临时安装、替换、回滚和移除通过。 |

Windows 和 macOS 各自在同一台一次性运行器上构建两个固定版本；回滚恢复了旧版可执行文件的原始字节，移除后配置、会话、命名布局及相邻文件不变。三个作业均未上传产物。结果不代表真实 Windows/macOS 桌面与输入法、Wayland、系统安装器、正式签名、公证或 V1.0.0 发布已验收。

## 对照范围

先固定 [Tabby v1.0.238](https://github.com/Eugeny/tabby/releases/tag/v1.0.238) 为桌面稳定版基准，按该版本的可见行为验收。现有移植清单参考的是上游较新的 [4f0654d](https://github.com/Eugeny/tabby/commit/4f0654da4b95)，两者不混用；更新基准时另记新增项。对齐的是用户可以完成的操作，不要求照搬 Tabby 的 Electron/Angular 实现。

Tabby 的随附插件、插件管理和主题属于对照范围；原版第三方插件可否直接运行是另一项兼容性承诺，不能用“提供了类似接口”代替。独立的 [Tabby Web](https://github.com/Eugeny/tabby-web)（含自托管与同步）单列，不把桌面功能通过冒充 Web 通过，也不把 Web 从最终范围悄悄删掉。第三方插件目录不设不可能验证的“全量均兼容”指标；后续应明确官方随附功能，以及原版插件的兼容范围和验收样本。

每项分别记录：功能入口、上游行为、对应平台、可复现步骤、测试证据与提交。状态区分 **已验收 / 已实现待验收 / 未实现 / 未核实**；没有原生平台证据不得标“已验收”。

## 首轮盘点和门槛

| 工作流 | 目前可以证实 | 正式发布前仍须完成 |
|---|---|---|
| 本地终端 | 源码有标签、分屏、查找、键盘映射、粘贴与会话恢复；仓库有多项 Linux/X11 回归脚本。 | 分平台校验字符宽度、IME 与焦点、按键、剪贴板、拖放、滚动、外壳发现、标签恢复、全局快捷键、主题；单列桌面系统集成，不用 Linux 结果替代 Windows 或 macOS。 |
| SSH、SFTP、Telnet、串口 | 原生协议 crate 与连接中心已接入；源码有 SFTP 界面、跳板、端口转发和安全存储路径。 | 逐项核对主机密钥、认证和代理的实际体验、跳板/转发、SFTP 取消与恢复、串口设置/重连、登录脚本、X11 转发、Zmodem 等。没有端到端证据的项不算完成。 |
| 设置与迁移 | 有简体中文/英文设置界面和离线 Tabby YAML 预览/转换。 | 按上游配置样本验证无损迁移范围，明确未导入字段与密钥隔离；验证升级、降级及损坏配置保护、备份与恢复。 |
| 桌面集成、插件与主题 | README 明确不运行原版插件；已有托管项目和主题许可声明。 | 验收上游随附能力、主题导入、托盘、便携版本、插件管理等；先确定可维护的插件边界及其权限、更新与故障隔离，再给出原版兼容承诺。 |
| Web、自托管与同步 | 没有可引用的 Purrminal Web 发布验收。 | 单独验收部署、认证、同步冲突/回滚、凭据隔离和迁移；不能复用桌面测试作为 Web 发布证据。 |
| 发布工程 | 仓库已有 Linux、Windows 和 macOS 本地预览构建入口；不能据此宣称已在对应系统运行，更不是正式包。 | 对每个声明支持的平台验证可复现构建、干净安装、启动、升级、回滚和卸载，核对安装包来源、许可、校验和、必要的签名与发布说明。 |

## 迁移验收记录

- **离线配置迁移边界。** 整份加密的 Tabby 导出拒绝转换、不会覆盖目标；只含独立凭据库的常规配置则忽略凭据库。旧式固定设备串口和可确定的固定端点 SSH 连接可迁移；对 SSH 会保留显示信息、按字面记录的密钥文件路径，并将唯一命名的跳板映射到连接。不明确、循环或不支持的跳板／密钥配置仍会拒绝整次写入。此项不涉及解密或读取真实凭据。 现代 SSH 配置中显式填写的 SOCKS、HTTP 代理及转发端口在写出前校验，不会把越界值截断到另一个端口。转发监听端口 `0` 保留为动态分配。现代 SSH 配置会按来源层级合并可表示的代理、跳板和转发规则；无法完整表示的继承路由会被拒绝，不回退为直连。此项仅作离线导入验收。

- **串口配置继承（离线导入）。** 全局串口默认值、直接所属组默认值、连接自身设置按此顺序叠加。命令行回归覆盖继承 RTS/CTS、组内 7 数据位、覆盖波特率、显式关闭 RTS/CTS、原 YAML 不写回；同时验收 Tabby 键盘→设备和设备→屏幕的换行设置转换到正确的本地方向。已有 Purrminal TOML 的字段含义不变。离线预览会把方向和格式警告标到对应配置，不展示原始设备路径或诊断值。Linux/X11 使用虚拟串口实测：终端按键产生的 CR 字节与手写 TOML 一致，设备发来的 CR 按 LF 显示；此结果不代表实体设备验收。[Tabby 配置解析](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/services/profiles.service.ts#L382-L414)
- **串口设备选择（Linux/X11 合成设备）。** 在连接编辑器显式扫描，选择只填写设备路径；保存和连接仍需单独操作。扫描无结果、失败时可手填，未列出的原路径（包括持久别名）不会自动替换。读取测试使用隔离的设备清单，不代表 Windows、macOS 或实体串口验收。
- **串口仍待对齐。** Strip 及两种 implicit 模式已在导入后经 Linux socat 虚拟串口双向字节验证，不是实体设备或 GUI 验收。其他换行模式跨块处理、未指定端口时的行为、打开时询问波特率、从设备列表直接启动、重连、1.5 停止位及 Mark/Space 校验须单独验收。不能从离线 TOML 转换推断真实串口设备或各平台行为。[Tabby 流处理](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-terminal/src/middleware/streamProcessing.ts#L51-L139)
- **串口慢速发送（Linux/X11 虚拟串口已验收）。** 串口在后台按顺序发送。测试在 1,536 字节尚未送完时打开设置，并在另一终端输入；发送和设备查询回复的顺序保持不变。关闭时取消还在排队的内容，已交给驱动的字节不能撤回。实体设备断连、硬件流控停滞下的驱动关闭、Windows 和 macOS 仍需分别验收。
- **Telnet 配置继承（离线导入）。** 导入按全局默认、直属组、连接自身设置叠加主机和端口，保留显式设置；不再把设备到屏幕的换行规则套到发送方向。Purrminal 原生 TOML 的 `output_newlines` 仍表示终端到设备，不自动重写已有文件。Linux/X11 回环已验证仅凭继承的地址和端口可连接，发送规则和接收规则分别转换；原生配置未指定接收规则时保留原始接收字节。[Tabby Telnet 配置](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-telnet/src/profiles.ts)
- **Telnet 基础整行输入与接收换行。** Readline 在本地缓冲单行文本，支持退格，按回车才发送；终端协议回复不进入草稿。接收方向单独支持保留、CR、LF、CRLF。Linux/X11 回环已验证按回车之前没有草稿字节、退格后的内容准确发送、独立的终端协议回复、关闭不发送草稿以及接收换行。本地草稿独立显示，不覆盖远端内容；Linux/X11 回环验证了逐键擦除、远端回显切换、配置不变及实际发送字节。导入后的 Strip、Implicit CR、Implicit LF 经原生 IPv4 Telnet 回环验证，键盘到设备及设备到屏幕方向分别验证，不含 GUI。每个会话最多在内存中保留 30 条／32 KiB 已发送历史，可用上下键或 Ctrl-P/N 调回并返回未发送的草稿；回显协商变更会清空历史，隐藏、失败或空格开头的输入不记入。新增原生 IPv4 回环测试，不是窗口交互验收。左右键、Home/End、Delete 和退格按字素边界编辑；可在行中插入或粘贴，回环测试确认按回车前不发送草稿。39 项 Telnet 测试通过；这是协议与输入路径验证，不是图形界面验收。[Tabby 流处理](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-terminal/src/middleware/streamProcessing.ts#L43-L139)
- **Telnet 十六进制整行输入（收发字节实测）。** [c5810cd](https://github.com/conefedu/purrminal/commit/c5810cdbdd469b9d54161c4ceb601720e27d5300) 的 Linux 回环测试验证：`readline-hex` 在回车时解码整行，再应用发送方向换行规则；回车本身不追加换行。非十六进制字符或不完整字节使整行不发送。全部 256 个字节值（含 Telnet IAC 转义）、隐藏输入不回显／不记入历史、关闭不发送草稿及连续提交的换行边界均已验证。此项只对齐输入，不包含接收端十六进制显示或窗口交互验收。
- **Telnet 接收端十六进制视图（协议与保存配置预览）。** [dabed68](https://github.com/conefedu/purrminal/commit/dabed682f3de5e481a255fe8ec23398247dc1ee9) 的 Linux 回环测试覆盖全部 256 种数据字节：先去除协议命令并应用接收换行规则，再逐块生成十六进制与可打印字符列；本地回显不经过该转换。保存配置的预览模型和实际输入模式独立性已验证，未验证原生窗口呈现。
- **Telnet 输入模式入口（Linux/X11 回环）。** 连接中心可为保存的配置选择逐键发送、本地回显或回车发送；临时连接可用单独按钮或 Shift+Enter 启用回车发送。普通连接不改默认值，修改端点也不改模式与收发换行规则。真实界面验证了重启后仍使用保存的模式、按回车前无草稿字节、逐键模式仍立即发送，以及快速连接不会改写保存的配置。
- **显式启动与原有布局隔离（Linux/X11）。** `--profile` 和 `--exec` 跳过会话恢复，也不会替换或删除原布局。已用临时双窗口存档验收定时保存、快捷键关闭末尾标签、原生窗口关闭，以及两进程同时运行时普通实例仍能维护自己的布局。这不代表多个普通启动进程已共享布局或实现实例间交接。
- **分屏比例恢复（Linux/X11）。** 实际拖到接近四个边缘，关闭后重启，分隔线位置、PTY 行列数和输入焦点一致。会话文件中的非有限比例恢复为等分，不因此丢弃窗格。此项为自动会话恢复；手动保存和重开命名布局见下方的「Purrminal 本地命名分屏」。
- **文件管理器「在此打开终端」（未实现）。** Tabby 支持在 Windows 资源管理器的文件夹与背景菜单中选择目录，并将请求交给已有实例。发布前需验证路径按原样传给本地外壳（含空格、中文、`&` 与盘符根目录），并确认额外启动和关闭不影响原有布局。预览压缩包不等于安装或卸载验收。[Tabby 桌面集成入口](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-electron/src/services/shellIntegration.service.ts#L19-L34)
- **Tabby 命名分屏模板（Linux 部分导入）。** 设置中的 YAML 预览和普通配置转换仍不导入命名布局；它们会说明跳过原因和原默认项，不重绑源快捷键。单独的命令按原始行预览，并在核对计划后保存无会话状态的本地布局。单行或列有多个子窗格时，在 16 个窗格、8 层分屏和每个分隔比例 5% 至 95% 的范围内，按原顺序、方向和比例转换为二叉分屏；不可表示的整项拒绝。仅保留支持的方向、比例和实际可用的工作目录，所有窗格显式映射到 Purrminal 内置外壳，不导入 Tabby 命令、配置快照、标题或连接。保存不启动任何终端；可稍后在命令面板重开。远程模板、配置快照忠实性、窗格自定义标题及非 Linux 平台仍待对齐。[Tabby 分屏配置](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/profiles.ts#L17-L56) · [Tabby 窗格标题](https://github.com/Eugeny/tabby/blob/54869e108aaa336fdd01bc4de5b160fd8feccf7b/tabby-core/src/services/tabRecovery.service.ts#L33-L65)

- **Purrminal 本地命名分屏（Linux）。** 命令面板可以保存已命名的本地分屏，或显式重开已有布局，保留窗格顺序、比例、当前目录和焦点。只记录对本地启动设置的校验值，不保存命令参数、环境变量或滚动记录。源配置缺失、启动选项改变或目录不可用时拒绝重开，不换用其他命令或默认外壳。自动会话恢复不隐式打开这种模板。布局目录无法读取时明确提示，不按空列表处理，也不覆盖原文件。

## 允许进入正式发布的条件

- 声称支持的每个系统和架构均有对应构建、安装与原生验收记录；Windows 单列 ConPTY 双向输入输出和 resize，macOS 单列原生窗口与 IME，Linux X11 和 Wayland 分开。
- 对照范围内的阻断功能无未解决差距；凭据、配置与会话无已知丢失或泄露情形；升级/回退采用可恢复的副本，不覆盖真实用户资料做测试。
- 每个发布产物都能追溯到已审查的提交，有 SHA-256、许可与第三方声明。预览标签、正式版本号、更新渠道和回退步骤明确区分。
- 发布候选的测试记录和已知限制可复核，功能通过、性能测量、平台支持三件事分别表述。以上条件不满足之前，不打正式标签、不发正式安装包。

### 按目标核对传递依赖声明

[离线依赖清单](cargo-notices.md)把指定提交、原生目标的默认应用依赖与可核对的许可声明原文关联起来。Linux x86_64 默认图有 655 个包。先前 34 个包未自动找到包级原文；现有 29 个已补充可独立核对的固定上游原文；仍有 5 个未找到可绑定的包级原文、另 5 个已补充但完整备选条款仍待核对，共 10 个待查。工具不代替人工审核，不是签名、正式发行或其他平台的验收。

### Windows x64：子进程实际读到的 ConPTY 尺寸

新版 `tools/build-windows-preview.ps1` 将三项结果分开：原生子进程收发回执、MSVC release 构建、ConPTY 尺寸。最后一项使用无配置文件的系统 Windows PowerShell 子进程，在 80×16、扩大到 103×27、缩小到 43×9 三次，以 [Console.WindowWidth](https://learn.microsoft.com/dotnet/api/system.console.windowwidth) 和 [WindowHeight](https://learn.microsoft.com/dotnet/api/system.console.windowheight) 读取自己的控制台，而不是回读应用的缓存。输入只含本次查询的标记、不含预期尺寸，回显不能算通过。缺少实际测试成功行、专门的回执或正确的单项通过数时，不生成 ZIP；详见本机 `conpty-resize.log`。Linux 上使用 `stty` 验证相同父端流程，**不是 Windows resize 通过的证据**。[原生 Windows x64 核验](https://github.com/conefedu/purrminal/actions/runs/48211733712)已在 [1fdb655](https://github.com/conefedu/purrminal/commit/1fdb655b40ddfb20b124afb54ef56aea26b85028) 通过：默认 shell 输出、子进程输入回执、MSVC release 构建、三个尺寸与缩放后输入均有回执，ZIP 仅在运行器本地核验，没有上传。这一提交早于后续暂存 EXE 的 CLI 检查；真实桌面拖动、中文输入法也仍须单独验收。

### Windows x64 预览的独立包检查（不是实机验收）

准备好已审核的提交、独立取得的 ZIP SHA-256 和预览 ZIP 后，按[离线包核验](windows-preview.md#下载后的离线包核验)
运行 `tools/verify-windows-preview.py`。这一步独立于构建机：检查包摘要和成员、提交来源、
EXE 摘要与 PE32+ / AMD64 标识、该提交的说明书和已知许可文本，不执行包内文件。
核验器还按**固定提交的构建脚本**核对回执：早期构建只能声称子进程收发，
之后的构建须另外记录子进程读到的三个尺寸。缺失、重复、冲突或超出该版本的回执会被拒绝。
可在离线核验命令后加 `--require-receipt geometry`，或用 `--require-receipt staged-cli` 同时要求后台终端和 release EXE 启动记录。

含新启动门槛的构建在生成 ZIP 前还会将实际 release EXE 复制到独立目录，核对 SHA-256，
以临时配置及仅含系统目录的 PATH 运行：`--help` 必须显示本程序用法，指定不存在的配置
必须返回 2 并报告该名称。ZIP 中的 EXE 随后按同一摘要再次核对。这个测试不打开窗口。
**收件人看到的是构建器记录的一致性，不是运行证明或签名**；真实窗口、IME、升级及卸载仍需各自验收。

[Windows x64 实测](https://github.com/conefedu/purrminal/actions/runs/48218716833)已在 [faee5ca](https://github.com/conefedu/purrminal/commit/faee5cada6962fddd8b6d090ee2226c6682398a5) 通过：同一 release EXE 的暂存副本在隔离配置和纯系统 PATH 下返回帮助，指定不存在的配置时退出码为 2。离线 ZIP 校验要求 `staged-cli` 回执并复核 EXE 摘要；原生 ConPTY 收发、两次尺寸变化及随后输入也通过。没有上传文件或执行真实桌面/IME 验收。

维护者可用 `python3 tools/check-windows-preview-package.py` 检查离线核验器，
用 `python3 tools/check-windows-preview-cli-smoke.py` 检查启动门槛（需 PowerShell 7.2+ 和 rustc）。
Linux 上的 PowerShell 合成进程及本机 ELF 测试不能算作 Windows EXE 通过。

[首次完整 Windows 工作区回归](https://github.com/conefedu/purrminal/actions/runs/48382550020)在 `75c74a9` 上通过了 ConPTY、暂存 EXE、ZIP 和合成 SSH-agent 管道检查，但工作区未通过。扣除 33 个仅限 Unix 的提前返回后，实测 722 项通过、5 项失败、21 项忽略。失败涉及回环连接拒绝、Telnet 关闭和保存的分屏布局；见 [Windows 验收记录](windows-preview.md#first-unfiltered-windows-run--首次完整-windows-工作区回归)。没有上传产物，不是可发布版本。

[第十九轮 Windows x64 原生回归](https://github.com/conefedu/purrminal/actions/runs/48417408282)在 `473cdf7` 首次通过完整工作区：46 个 Cargo 目标全部核对，730 项实际通过、0 失败、21 项忽略，另有 33 项仅限 Unix 的测试提前返回。上一轮的 5 个失败用例均在原测试套件通过。ConPTY、暂存 EXE 命令行、合成 SSH-agent 管道和本地 ZIP 校验也通过；[验收记录](windows-preview.md#r19-windows-workspace-qualification)列有包摘要。未上传产物，尚未验证真实桌面输入法、安装升级回滚或正式签名。

[第二十轮 Windows x64 原生验收](https://github.com/conefedu/purrminal/actions/runs/48437034960)在 `df3c92e` 实测 739 项通过、0 失败、22 项忽略，另有 33 项仅限 Unix 的测试未实际运行。同一台运行器从固定提交构建两个便携 ZIP，在临时目录完成安装旧版、替换新版、回滚和移除；每次都运行已安装的 EXE，回滚恢复了原版字节，配置、会话、命名布局和相邻文件保持不变。[Windows 验收记录](windows-preview.md#r20-windows-portable-zip-lifecycle)列有包和 EXE 摘要。没有上传产物；这不是系统安装器、自动更新、正式签名或桌面输入法验收。

### macOS Apple Silicon：原生构建、PTY 和本地预览包已通过

[首次原生运行](https://github.com/conefedu/purrminal/actions/runs/48233914431)在 [33282e4](https://github.com/conefedu/purrminal/commit/33282e443e756066588735dbdbcdd41ce6ce87f0) 构建了只链接系统库的 ARM64 release 可执行文件，三个子进程 PTY 测试通过。工作区命令随后在应用测试目标遇到快捷键回归（398 通过、1 失败、10 忽略），未进入本地签名、解包 CLI 或 ZIP 阶段。[macOS 预览说明](macos-preview.md#首次原生结果)列出具体用例。Intel、原生窗口、IME 和正式签名／公证仍未验收。

[第十二轮 ARM64 原生运行](https://github.com/conefedu/purrminal/actions/runs/48243658882)在 [c5810cd](https://github.com/conefedu/purrminal/commit/c5810cdbdd469b9d54161c4ceb601720e27d5300) 上通过 release 构建、三个 PTY 测试和两项快捷键回归。应用单元测试 407 通过、0 失败、11 忽略。新的阻塞在配置单元测试：60 通过、1 失败（`imports_tabby_yaml` 的复制快捷键默认值断言）。未进入预览包签名阶段，也未生成或上传 ZIP；详见[本轮原生结果](macos-preview.md#第十二轮原生结果)。

[第十三轮 ARM64 实测](https://github.com/conefedu/purrminal/actions/runs/48279557407)已在 [c425e05](https://github.com/conefedu/purrminal/commit/c425e05f22ed9011d06a414b21f7b682bd9e8e35) 通过原生 release 构建、三个 PTY 用例、两项快捷键和两项配置导入回归。继续运行所有工作区目标后，两个连接拒绝测试失败；其中一个明确停在回环测试环境的前置断言，未进入产品错误分类。打包停止，未生成或上传 ZIP。详见[本轮原生结果](macos-preview.md#第十三轮原生结果)。

[第十四轮 ARM64 验收](https://github.com/conefedu/purrminal/actions/runs/48288436341)在 [dabed68](https://github.com/conefedu/purrminal/commit/dabed682f3de5e481a255fe8ec23398247dc1ee9) 通过了两个原生连接拒绝回归和锁定依赖的 release 工作区测试命令。运行器生成预览 ZIP；系统解包后的应用通过 ad hoc 签名校验、隔离环境中的帮助输出和不存在配置退出码检查。摘要与范围见[预览核验记录](macos-preview.md#第十四轮apple-silicon-预览包通过)。未上传文件；Intel、GUI/IME、干净安装、升级、正式签名和公证须另行验收。

[第十六轮 Apple Silicon 验收](https://github.com/conefedu/purrminal/actions/runs/48311543747)在 [b4d92c4](https://github.com/conefedu/purrminal/commit/b4d92c4278fce275872a2afdd8af0cfc7f2c64db) 通过原生 release 构建和三个 PTY 用例，但应用单元测试为 420 通过、1 失败、14 忽略。SFTP 测试在创建非 UTF-8 文件名的测试文件时失败，尚未进入上传选择逻辑。候选 ZIP 未生成，旧版重建和临时目录的安装、升级、回滚、移除均未执行，没有上传产物。详见[实际失败位置与验收边界](macos-preview.md#第十六轮原生结果)。

[第十七轮 Apple Silicon 验收](https://github.com/conefedu/purrminal/actions/runs/48321059935)在候选版 [cf74efc](https://github.com/conefedu/purrminal/commit/cf74efc5900bbc608b4c71ea6a289a064eefae06) 上通过了修正后的 SFTP 上传选择回归和完整 release 工作区测试。运行器在临时用户目录中完成了基线安装、候选版替换、恢复原基线和移除；签名、已安装的 CLI、回滚文件及保留的用户数据均按步骤核验。未上传产物；这不是正式安装器、自动更新器、Finder/IME 或公证验收。详见[两个 ZIP 的摘要与验收边界](macos-preview.md#第十七轮apple-silicon-临时安装与回滚)。

### Ubuntu 24.04：OpenSSH 与 X11 分屏实测

[原生验收](https://github.com/conefedu/purrminal/actions/runs/48219622551)在 [29a33bd](https://github.com/conefedu/purrminal/commit/29a33bd45a344157438212232e91d1f7a60761ec) 上通过：两套真实 OpenSSH 回归分别为 10/10、9/9，覆盖受限 Debian 环境不能完成的 12 项及四项 SFTP 文件保留检查。经核验的 Linux 预览程序在独立 Xvfb 桌面通过键盘和鼠标分屏缩放、子 PTY 尺寸及窗格输入路由检查。没有上传安装包。这不等于完整 Ubuntu 工作区通过；同一版在受限 Debian 上的完整回归仍是 705 通过、12 失败、13 忽略。详见[验收范围与实测记录](linux-native-pilot.md#verified-on-ubuntu-2404-x64)。Wayland、IME 及完整发布验收仍待验证。

[第十五轮 Ubuntu 原生验收](https://github.com/conefedu/purrminal/actions/runs/48301482042)在 [3ae7fe3](https://github.com/conefedu/purrminal/commit/3ae7fe3d51f0562bfe757b20d136cc2f4f4ffca8) 完成了默认功能的完整工作区回归：**765 项通过、0 项失败、18 项忽略**。两套 OpenSSH 回环另行核验 10/10 与 14/14，覆盖范围与完整回归重叠，不相加。补丁版预览程序通过 X11 分屏缩放和输入路由；独立 Xvfb 窗口中的七项检查确认，复制标签页使用原 shell 的实时目录但不带入其专属环境标记，快捷键和命令面板新开的窗口各有独立默认 shell，关闭它们不会终止原会话或改写显式启动前的布局存档。未上传安装包，不代表 Wayland、IME 或正式发布验收。同一提交在[受限 Debian](linux-native-check.md#integrated-r15-candidate) 的完整回归仍有 12 项失败。

### Linux x86-64 普通优化版：构建记录与静态预检

1. 按[构建端示例](linux-elf-recipient.md#producer-capture-an-ordinary-optimized-build)核对已审查的完整提交。`tools/check-linux-release-build.py` 的 `--source-only` 只检查源码；以默认功能完成 `release` 构建和安装后，再用 `--evidence` 核对构建记录和安装副本。
2. 在拟支持的最低版本 Debian 或 Ubuntu 镜像上，按[接收端示例](linux-elf-recipient.md)运行 `tools/check-linux-elf-recipient.py`，选择 `--profile normal-release`。从独立可信的构建记录取得 `commit` 和 `install_sha256`，分别传给 `--commit` 和 `--sha256`。这里要的是 **ELF 文件本身的摘要**，不是下方预览包的 `SHA256SUMS` 文件摘要。

接收端核对文件摘要、所需系统库和版本节点，不能从 ELF 验证源码提交或编译参数。静态预检不验证签名；仍须对同一产物另验安装、启动、窗口与输入、升级、回滚和移除。

### Linux X11 预览的来源与完整性检查（不是正式发布验收）

在原生 Linux 上，把已审查的完整提交 SHA 传给 `PURRMINAL_EXPECTED_COMMIT`，用
`tools/build-linux-focus-preview.sh /path/to/empty-output` 构建该提交，不包含未提交改动。
提交不符时立即停止。脚本先运行应用测试，再生成使用两项 GPUI 补丁的开发版。

接收者无需安装或启动预览程序。在 Linux x86-64 上，以普通用户从可信源码目录运行以下命令。
从独立的构建记录取得完整提交和 **`SHA256SUMS` 文件本身的 SHA-256**，不要从待查目录取期望值：

```sh
python3 -IB tools/linux-preview-prefix.py verify --package "$preview_dir" \
  --commit "$reviewed_commit" --manifest-sha256 "$trusted_manifest_sha256"
```

通过表示四文件预览包的字节匹配该回执，构建记录中的提交、来源、目标与开发预览类型一致，ELF 头标识为 x86-64。
该命令不创建安装目录、不运行程序，也不审查声明归档的内容。单独运行 `sha256sum --check SHA256SUMS` 只证明目录内自洽；
`--version` 只显示 Cargo 包版本号，不能识别这次构建。以上检查不验证签名，也不证明普通优化包、程序启动或窗口交互已经过验收。

实际补丁版可另生成并核对[与预览包绑定的离线依赖清单](cargo-notices.md#为实际-linux-x11-预览包生成核对配套清单)：在 1b15480 的 Linux 包上，两次生成的 ZIP 相同，655 个包、427 份原文仍有 10 个包待审。该清单不是默认构建清单的替身，也不证明全部传递依赖许可已审完，
也不证明启动、X11 输入法、Wayland、安装升级或回滚已通过。

仅检查打包逻辑时，可运行 `tools/check-linux-preview-package.sh /path/to/gpui-0.2.2.crate`。
它验证固定源码、失败时不生成产物、声明原文、覆盖保护和摘要失配；使用替代 Cargo 和假二进制，
无需桌面依赖，不可把结果记为应用构建、测试或原生平台验收。

上游参考：[Tabby 项目功能与模块](https://github.com/Eugeny/tabby)、[固定版本功能资料](https://github.com/Eugeny/tabby/blob/v1.0.238/README.md)。本项目当前可运行核查入口：[使用指南](usage.md)、[Windows 预览](windows-preview.md)、[工程验证记录](engineering-review.md)。
