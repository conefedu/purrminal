//! UI message catalog. English source strings are the fallback; only app-owned
//! text passes through this module. Terminal output, profile names and IDs do not.
use purrminal_config::Config;

#[cfg(feature = "settings-ui")]
use crate::{config_file::LoadBlocker, import_preview::{ForwardField, LocalIssue, ReadError, SshIssue}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Locale {
    English,
    SimplifiedChinese,
}

impl Locale {
    pub(crate) fn for_config(config: &Config) -> Self {
        match config.appearance.language.as_deref() {
            Some(tag) if tag.eq_ignore_ascii_case("zh-CN") || tag.eq_ignore_ascii_case("zh-Hans") =>
                Self::SimplifiedChinese,
            _ => Self::English,
        }
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::SimplifiedChinese => "zh-CN",
        }
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn missing_saved_group(self, id: &str) -> String {
        match self {
            Self::English => format!("MISSING GROUP: {id:?}"),
            Self::SimplifiedChinese => format!("缺失分组：{id:?}"),
        }
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn settings_load_blocker(self, blocker: LoadBlocker) -> (String, &'static str) {
        let reason = match blocker {
            LoadBlocker::NoPath => self.text("No settings file path is available.").into(),
            LoadBlocker::TooNew(version) => self.text("Settings version {version} requires a newer Purrminal.")
                .replace("{version}", &version.to_string()),
            LoadBlocker::InvalidVersion => self.text("The settings version must be a non-negative integer.").into(),
            LoadBlocker::Malformed => self.text("The settings file is not valid TOML for this version.").into(),
            LoadBlocker::Unreadable => self.text("Could not read the settings file.").into(),
        };
        let recovery = if blocker == LoadBlocker::NoPath {
            self.text("Changes are temporary.")
        } else {
            self.text("Changes are temporary. Fix the file or use a compatible version, then restart.")
        };
        (reason, recovery)
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn yaml_preview_error(self, error: ReadError) -> String {
        use purrminal_config::import::TabbySourceError;
        let message = match error {
            ReadError::Unreadable => "Could not read the selected file.",
            ReadError::NotRegularFile => "Select a regular YAML file.",
            ReadError::TooLarge => "The YAML file exceeds the 1 MiB preview limit.",
            ReadError::NotUtf8 => "The selected file is not UTF-8.",
            ReadError::ExpectedMapping => "Expected a Tabby YAML configuration, not a list or value.",
            ReadError::Local { row, issue } => return self.local_preview_error(row, issue),
            ReadError::Ssh { row, issue } => return self.ssh_preview_error(row, issue),
            ReadError::InvalidYaml => "Could not parse the selected file as Tabby YAML.",
            ReadError::TabbySource(source) => match source {
                TabbySourceError::Encrypted => "This configuration is encrypted. Select a separate unencrypted copy with only the settings you want to import.",
                TabbySourceError::InvalidEncryptionFlag => "The top-level encrypted flag must be true, false, or null.",
                TabbySourceError::RootMerge => "Expand top-level YAML merge keys in a separate copy, then select it.",
                TabbySourceError::ColorScheme { field, reason } =>
                    return self.color_scheme_preview_error(field, None, reason),
                TabbySourceError::ColorSchemeRow { field, row, reason } =>
                    return self.color_scheme_preview_error(field, Some(row), reason),
            },
            ReadError::DuplicateId { first, second } => {
                return match self {
                    Self::English => format!("Duplicate profile ID in source rows {first} and {second}."),
                    Self::SimplifiedChinese => format!("源文件中第 {first} 项和第 {second} 项配置的 ID 重复。"),
                };
            }
        };
        self.text(message).into()
    }

    #[cfg(feature = "settings-ui")]
    fn color_scheme_preview_error(self, field: &str, row: Option<usize>, reason: &str) -> String {
        // Only interpolate fixed field labels and a one-based list position.
        // Never echo source names, values, or an unfamiliar parser diagnostic.
        let location = match (field, row) {
            ("terminal.customColorSchemes", Some(row)) => match self {
                Self::English => format!("terminal.customColorSchemes entry {row}"),
                Self::SimplifiedChinese => format!("terminal.customColorSchemes 第 {row} 项"),
            },
            ("profiles.terminalColorScheme", Some(row)) => match self {
                Self::English => format!("Source profile {row}, terminalColorScheme"),
                Self::SimplifiedChinese => format!("源配置列表第 {row} 项的 terminalColorScheme"),
            },
            ("terminal.colorScheme", None) => "terminal.colorScheme".into(),
            ("terminal.lightColorScheme", None) => "terminal.lightColorScheme".into(),
            ("terminal.customColorSchemes", None) => "terminal.customColorSchemes".into(),
            _ => match self {
                Self::English => "Color scheme".into(),
                Self::SimplifiedChinese => "配色方案".into(),
            },
        };
        let (en, zh) = match reason {
            "expected a list of palettes" => ("Use a list of color schemes.", "请填写配色方案列表。"),
            "expected a palette object" => ("Use a mapping of color scheme fields.", "请将配色方案写为键值结构。"),
            "expected a nonempty name" => ("Set name to nonempty text.", "请将 name 设为非空文本。"),
            "expected foreground, background, cursor and exactly 16 ANSI RGB colors" => (
                "Specify foreground, background, cursor and a colors list of exactly 16 ANSI colors, all as RGB values.",
                "请用 RGB 值填写 foreground、background、cursor，以及恰好含 16 个 ANSI 颜色的 colors 列表。"),
            "unknown name-only reference; supply the complete palette" =>
                ("This name does not match a known palette. Supply the full palette.", "找不到与此名称匹配的调色板。请填写完整配色方案。"),
            "ambiguous name-only reference; supply the complete palette" =>
                ("More than one palette has this name. Supply the full palette.", "多个调色板使用了此名称。请填写完整配色方案。"),
            _ => ("Review this color scheme in a copy of the file.", "请在文件副本中核对此配色方案。"),
        };
        match self {
            Self::English => format!("{location}: {en}"),
            Self::SimplifiedChinese => format!("{location}：{zh}"),
        }
    }

    #[cfg(feature = "settings-ui")]
    fn local_preview_error(self, row: usize, issue: LocalIssue) -> String {
        let (en, zh) = match issue {
            LocalIssue::Command => ("Set command to an executable name or path as text, or null for the default shell.",
                "请将 command 写为可执行程序的名称或路径（文本），或设为 null 以使用默认 shell。"),
            LocalIssue::Arguments => ("Set args to a list of strings, one item per argument.",
                "请将 args 写为文本列表，每个参数单列一项。"),
            LocalIssue::WorkingDirectory => ("Set cwd to the working directory as text, or null to leave it unset.",
                "请将 cwd 写为工作目录的文本路径，或设为 null 以留空。"),
            LocalIssue::Environment => ("Set env to a mapping with text names and values.",
                "请将 env 写为键值对，变量名称和值都必须是文本。"),
            LocalIssue::Other => ("Review the local shell launch options.", "请核对本地 shell 的启动选项。"),
        };
        match self {
            Self::English => format!("Source profile {row} (local): {en} Check the profile and its group or global defaults."),
            Self::SimplifiedChinese => format!("源配置列表第 {row} 项（本地）：{zh}请检查此配置及其分组、全局默认值。"),
        }
    }

    #[cfg(feature = "settings-ui")]
    fn ssh_preview_error(self, row: usize, issue: SshIssue) -> String {
        let location = match (self, issue) {
            (Self::English, SshIssue::Rule { number, .. }) => format!("Source profile {row} (SSH), forwarding rule {number}: "),
            (Self::SimplifiedChinese, SshIssue::Rule { number, .. }) => format!("源配置列表第 {row} 项（SSH），第 {number} 条转发规则："),
            (Self::English, _) => format!("Source profile {row} (SSH): "),
            (Self::SimplifiedChinese, _) => format!("源配置列表第 {row} 项（SSH）："),
        };
        let hint = match issue {
            SshIssue::ProxyCommand => "Tabby's proxyCommand cannot be copied into a shell command. Recreate this profile manually with a route you have reviewed.",
            SshIssue::ProxyHost => "Use literal text without control characters for the proxy host in the profile or its defaults.",
            SshIssue::ProxyPort => "Use an integer in the range 1–65535 for the proxy port in the profile or its defaults.",
            SshIssue::JumpHost => "Check the jump host and its defaults. Use SSH profile IDs and a chain without loops or competing routes.",
            SshIssue::Transport => "Check this profile and its SSH defaults. Use plain option mappings without YAML merge keys, and only one active route.",
            SshIssue::Forwards => "Set forwardedPorts to a list of forwarding rules.",
            SshIssue::Rule { field, .. } => match field {
                ForwardField::Kind => "Use a plain rule with type Local, Remote or Dynamic.",
                ForwardField::Host => "Set the bind host to a literal address without control characters.",
                ForwardField::Port => "Set the listening port to an integer from 0 to 65535.",
                ForwardField::TargetAddress => "Set a literal destination address; Local and Remote rules need a nonempty destination.",
                ForwardField::TargetPort => "Set the destination port to an integer from 1 to 65535. A Dynamic rule may omit it or use 0.",
            },
            SshIssue::Auth => "This authentication method cannot be converted. Review auth in the profile and its defaults, then configure the intended method manually.",
            SshIssue::PrivateKeys => "The privateKeys setting cannot be converted. Review the local key-file paths and authentication method; do not paste key contents.",
            SshIssue::Username => "Set user to a literal SSH username in the profile or its defaults. Login prompts and environment variables cannot be imported as usernames.",
            SshIssue::OtherRoute => "Check the SSH route in this profile and its defaults, then select the corrected file.",
        };
        location + self.text(hint)
    }

    pub(crate) fn text<'a>(self, english: &'a str) -> &'a str {
        if self == Self::English {
            return english;
        }
        match english {
            "Tabby's proxyCommand cannot be copied into a shell command. Recreate this profile manually with a route you have reviewed." =>
                "Tabby 的代理命令（proxyCommand）不能直接当作 shell 命令。请核对连接路径，手动重建这项配置。",
            "Use literal text without control characters for the proxy host in the profile or its defaults." =>
                "请在配置或默认值中将代理主机写为不含控制字符的文本。",
            "Use an integer in the range 1–65535 for the proxy port in the profile or its defaults." =>
                "请在配置或默认值中将代理端口设为 1–65535 之间的整数。",
            "Check the jump host and its defaults. Use SSH profile IDs and a chain without loops or competing routes." =>
                "请检查跳板主机及其默认值。跳板链应使用 SSH 配置 ID，不得成环或混用其他连接路径。",
            "Check this profile and its SSH defaults. Use plain option mappings without YAML merge keys, and only one active route." =>
                "请检查这项配置及其 SSH 默认值。选项应使用普通键值结构，不使用 YAML 合并键，只保留一条有效连接路径。",
            "Set forwardedPorts to a list of forwarding rules." => "请将 forwardedPorts 设为转发规则列表。",
            "Use a plain rule with type Local, Remote or Dynamic." => "请使用普通键值结构，并将 type 设为 Local、Remote 或 Dynamic。",
            "Set the bind host to a literal address without control characters." => "请直接填写监听地址，不要包含控制字符。",
            "Set the listening port to an integer from 0 to 65535." => "请将监听端口设为 0 到 65535 之间的整数。",
            "Set a literal destination address; Local and Remote rules need a nonempty destination." =>
                "请直接填写目标地址；Local 和 Remote 规则的目标地址不能为空。",
            "Set the destination port to an integer from 1 to 65535. A Dynamic rule may omit it or use 0." =>
                "请将目标端口设为 1 到 65535 之间的整数。Dynamic 规则可省略目标端口或设为 0。",
            "This authentication method cannot be converted. Review auth in the profile and its defaults, then configure the intended method manually." =>
                "无法转换此认证方式。请核对这项配置及其默认值中的 auth，并手动设置所需的认证方式。",
            "The privateKeys setting cannot be converted. Review the local key-file paths and authentication method; do not paste key contents." =>
                "无法转换 privateKeys 设置。请核对本地密钥文件路径和认证方式，不要粘贴密钥内容。",
            "Set user to a literal SSH username in the profile or its defaults. Login prompts and environment variables cannot be imported as usernames." =>
                "请在配置或默认值中直接填写 SSH 用户名（user）。导入不支持在连接时询问用户名或从环境变量取值。",
            "Check the SSH route in this profile and its defaults, then select the corrected file." =>
                "请检查这项 SSH 配置及其默认连接路径，再选择修正后的文件。",
            "Language" => "语言",
            "Conflicts" => "冲突项",
            "Custom" => "自定义",
            "Debug" => "调试",
            "Done" => "完成",
            "Draft" => "草稿",
            "Hex draft" => "十六进制草稿",
            "Find" => "查找",
            "Dropdown terminal hotkey" => "下拉终端快捷键",
            "Slides a terminal down from the top of the screen, from any app" => "在任意应用中从屏幕顶部滑下一个终端",
            "Global hotkeys work on X11. On Wayland, use the palette command instead." => "全局快捷键仅在 X11 下可用；Wayland 请改用命令面板。",
            "No matching actions." => "没有匹配的操作。",
            "Not set" => "未设置",
            "Press the keys in order…" => "请依次按下按键…",
            "Record captures one shortcut; Sequence captures several presses in a row (Ctrl-K Ctrl-C). Esc cancels." => "“录制”记录单个快捷键；“序列”记录连续多次按键（如 Ctrl-K Ctrl-C）。Esc 取消。",
            "Sequence" => "序列",
            "Restore session" => "恢复会话",
            "Reopen the last tabs, splits, folders and window positions" => "重新打开上次的标签页、分屏、目录与窗口位置",
            "Only local shells come back, with their folders; no secrets are saved." => "只恢复本地 shell 及其目录，不保存任何密钥。",
            "Smooth scrolling" => "平滑滚动",
            "Glide and coast through history; off when motion is reduced" => "滚动历史时平滑滑行并带惯性；减少动态效果时关闭",
            "Use a function key, or add Ctrl, Alt or Super" => "请使用功能键，或加上 Ctrl、Alt 或 Super",
            "Windows & session" => "窗口与会话",
            "Dropdown hotkey unavailable" => "下拉终端快捷键不可用",
            "Another program may hold it, or this display cannot grab keys." => "可能已被其他程序占用，或当前显示环境无法抓取按键。",
            "name, id or keys, e.g. ctrl+shift+t" => "名称、标识或按键，如 ctrl+shift+t",
            "Home" => "主页",
            "New terminal" => "新终端",
            "Preview profiles" => "预览配置",
            "Unnamed profile" => "未命名配置",
            "Choose a profile, then open it" => "选择配置后可打开",
            "Default profile in a new tab" => "在新标签页打开默认配置",
            "SSH, serial, telnet and local" => "SSH、串口、Telnet 与本地",
            "Command deck" => "命令面板",
            "Jump, rename, swap and split" => "跳转、重命名、交换与分屏",
            "Same profile beside this pane" => "在当前分屏旁打开同一配置",
            "Appearance, profiles, hotkeys" => "外观、配置与快捷键",
            "Component gallery" => "组件画廊",
            "Tokens, components, motion" => "设计令牌、组件与动效",
            "Session console" => "会话控制台",
            "A precise terminal for long sessions." => "为长时间会话打造的精密终端。",
            "Return to the session" => "返回会话",
            "Open Home from anywhere" => "随时打开主页",
            "Profiles" => "配置",
            "System" => "系统",
            "Interface" => "界面",
            "Terminal scheme" => "终端配色",
            "Open tabs" => "已开标签页",
            "Platform" => "平台",
            "Interface theme" => "界面主题",
            "Terminal colors stay per profile" => "终端配色仍按配置独立设置",
            "Next interface theme" => "切换界面主题",
            "Interface language" => "界面语言",
            "Applies immediately. Save changes to keep this language after restart." => "立即生效。保存更改后，下次启动仍使用此语言。",
            "Find section" => "查找分区",
            "Find settings section" => "查找设置分区",
            "No matching settings sections" => "没有匹配的设置分区",
            "e.g. font, restore, paste" => "例如：字体、恢复、粘贴",
            "↑/↓ select a section · Enter opens · Esc returns" => "↑/↓ 选择分区 · Enter 打开 · Esc 返回",
            "Settings" => "设置",
            "Appearance" => "外观",
            "Terminal" => "终端",
            "Color scheme" => "配色方案",
            "Profiles & connections" => "配置与连接",
            "Hotkeys" => "快捷键",
            "Tab moved here" => "标签页已移到此窗口",
            "Session restored" => "已恢复上次会话",
            "Session partially restored" => "已恢复部分会话",
            "Session not restored" => "未恢复上次会话",
            "Session file was left unchanged" => "原会话文件已保留",
            "Could not read it. This run will not replace it." =>
                "无法读取此文件，本次不会覆盖。",
            "Only tab in this window" => "这是此窗口唯一的标签页",
            "Toggle dropdown terminal" => "切换下拉终端",
            "Could not open a new window" => "无法打开新窗口",
            "Move tab to new window" => "将标签页移到新窗口",
            "Windows" => "窗口",
            "SSH tabs stay in their window" => "SSH 标签页只能留在原窗口",
            "Pinned" => "已固定",
            "bell" => "响铃",
            "new output" => "有新输出",
            "No conflicts" => "无冲突",
            "in conflict" => "项冲突",
            "Keybindings" => "键位绑定",
            "actions" => "个操作",
            "Record a shortcut, then press the keys. Esc cancels. Conflicts are checked before saving." => "点击录制后按下快捷键，Esc 取消。保存前会检查冲突。",
            "Press a shortcut…" => "请按下快捷键…",
            "Unbound" => "未绑定",
            "Record" => "录制",
            "Reset" => "恢复默认",
            "conflict" => "冲突",
            "saved" => "已更新",
            "Already used by" => "已被占用：",
            "Blocked by the shorter" => "被更短的组合拦截：",
            "Would block the longer" => "会拦截更长的组合：",
            "Conflict" => "冲突",
            "Reassign here" => "改绑到此处",
            "Keep both" => "两者都保留",
            "Try another" => "换一个",
            "Show conflicts" => "只看冲突",
            "tabs" => "个标签页",
            "Problems" => "配置问题",
            "Error" => "错误",
            "Warning" => "警告",
            "Font size" => "字号",
            "Terminal font size in points" => "终端字号（磅）",
            "Font" => "字体",
            "Choose font" => "选择字体",
            "Use font" => "使用字体",
            "Current font" => "当前字体",
            "Configured default" => "配置默认值",
            "Terminal font family" => "终端字体系列",
            "Monospace suggestions first. Use ↑/↓ to preview, Enter to apply, Esc to cancel." =>
                "优先显示等宽字体建议。使用 ↑/↓ 预览，回车应用，Esc 取消。",
            "Set in config.toml (free text)" => "在 config.toml 中填写字体名称",
            "Window opacity" => "窗口不透明度",
            "Background opacity, 0.3 – 1.0" => "背景不透明度：0.3 至 1.0",
            "Cursor" => "光标",
            "Cursor shape" => "光标形状",
            "Block" => "方块",
            "Beam" => "竖线",
            "Underline" => "下划线",
            "Blinking cursor" => "光标闪烁",
            "Run" => "执行",
            "select" => "选择",
            "source" => "来源",
            "close" => "关闭",
            "Find matches" => "查找匹配",
            "Cursor motion" => "光标动效",
            "Fade the blink, or glide between cells" => "闪烁淡入淡出，或在字符间滑动",
            "Smooth" => "柔和",
            "Glide" => "滑动",
            "Reduce motion" => "减少动态效果",
            "Motion is reduced by your environment or desktop" => "环境变量或桌面偏好已减少动态效果",
            "Keep cursors steady and remove decorative animations" => "让光标保持常亮并停用装饰动画",
            "Type a command, profile, theme…  (> @ # ~ to scope)" => "输入命令、配置或主题…（> @ # ~ 限定范围）",
            "Search commands, profiles, themes…" => "搜索命令、配置、主题…",
            "All" => "全部",
            "Actions" => "操作",
            "Themes" => "主题",
            "Recent" => "最近",
            "Tab switches the source · Esc clears" => "Tab 切换来源 · Esc 清空",
            "↑↓ select · Enter run · Tab source · Esc close" => "↑↓ 选择 · Enter 执行 · Tab 来源 · Esc 关闭",
            "Current color scheme" => "当前配色",
            "Open Settings and Save changes to keep it" => "在设置中保存更改即可保留",
            "Open link" => "打开链接",
            "Copy link" => "复制链接",
            "Copy" => "复制",
            "Paste" => "粘贴",
            "Select all" => "全选",
            "Find…" => "查找…",
            "Split down" => "向下分屏",
            "Split left" => "向左分屏",
            "Split above" => "向上分屏",
            "Focus pane" => "聚焦窗格",
            "Increase pane width" | "Increase horizontal split size" => "加宽当前窗格",
            "Decrease pane width" | "Decrease horizontal split size" => "缩窄当前窗格",
            "Increase pane height" | "Increase vertical split size" => "增高当前窗格",
            "Decrease pane height" | "Decrease vertical split size" => "降低当前窗格高度",
            "Pane resize step" => "窗格调整步长",
            "Fraction of the split changed by each keyboard resize" => "每次使用快捷键调整的分屏尺寸比例",
            "Split to the left" => "向左分屏",
            "Split to the top" => "向上分屏",
            "Focus pane {number}" => "聚焦窗格 {number}",
            "Stop broadcasting" => "停止广播",
            "Broadcast to all panes" => "广播到所有窗格",
            "Zoom pane" => "放大窗格",
            "Clear scrollback" => "清除回滚",
            "Close pane" => "关闭窗格",
            "Copied" => "已复制",
            "Opening link" => "正在打开链接",
            "Could not open link" => "无法打开链接",
            "Tab pinned" => "已固定标签",
            "Tab unpinned" => "已取消固定",
            "Pinned tabs ignore middle-click · unpin first" => "固定标签不响应中键关闭 · 请先取消固定",
            "Broadcast on" => "广播已开启",
            "Typing goes to every pane in this tab" => "输入将同步到此标签的所有窗格",
            "Broadcast off" => "广播已关闭",
            "BROADCAST" => "广播",
            "ZOOM" => "放大",
            "No closed tabs to reopen" => "没有可恢复的标签",
            "Reopened" => "已恢复",
            "Scrollback cleared" => "回滚已清除",
            "Tabs" => "标签",
            "Connections" => "连接",
            "Edit" => "编辑",
            "View" => "视图",
            "Panes" => "窗格",
            "Open profile…" => "打开配置…",
            "Open VECTOR deck" => "打开 VECTOR 面板",
            "Move tab left" => "标签左移",
            "Move tab right" => "标签右移",
            "Copy selection" => "复制选中内容",
            "Find in scrollback" => "在回滚中查找",
            "Zoom in" => "放大字号",
            "Zoom out" => "缩小字号",
            "Reset zoom" => "重置字号",
            "Scroll up one line" => "向上滚动一行",
            "Scroll down one line" => "向下滚动一行",
            "Scroll up one page" => "向上翻页",
            "Scroll down one page" => "向下翻页",
            "Scroll to top" => "滚动到顶部",
            "Scroll to bottom" => "滚动到底部",
            "Focus pane left" => "聚焦左侧窗格",
            "Focus pane right" => "聚焦右侧窗格",
            "Focus pane above" => "聚焦上方窗格",
            "Focus pane below" => "聚焦下方窗格",
            "Toggle fullscreen" => "切换全屏",
            "Open settings" => "打开设置",
            "Command palette" => "命令面板",
            "Broadcast input to all panes" => "广播输入到所有窗格",
            "Pin / unpin tab" => "固定 / 取消固定标签",
            "Reopen closed tab" => "恢复关闭的标签",
            "On" => "开启",
            "Off" => "关闭",
            "Tabs location" => "标签栏位置",
            "Where the tab bar is shown" => "标签栏显示在哪一侧",
            "Top" => "顶部",
            "Bottom" => "底部",
            "Left" => "左侧",
            "Right" => "右侧",
            "Multiline paste" => "多行粘贴",
            "Pasting multiple lines may run commands in the focused pane." => "粘贴多行文本可能会在当前分屏运行命令。",
            "Ask first" => "先确认",
            "Paste directly" => "直接粘贴",
            "Takes effect now. Choose Save changes to keep it after restart." => "立即生效。保存更改后，重启仍然有效。",
            "Bell" => "响铃",
            "Terminal bell" => "终端响铃提示",
            "Visual" => "视觉提示",
            "Audible" => "声音提示",
            "Copy on select" => "选中即复制",
            "Scrollback" => "滚动历史",
            "Lines kept per new terminal" => "新终端保留的历史行数",
            "Mode" => "模式",
            "Which scheme the list below edits" => "选择下方列表要修改的配色",
            "Dark" => "深色",
            "Light" => "浅色",
            "Auto" => "自动",
            "Uses the Dark scheme. System appearance is not tracked." => "使用“深色”配色，不跟随系统外观。",
            "Save changes" => "保存更改",
            "Save unavailable" => "无法保存",
            "Applies immediately for this session. Saving is unavailable." => "立即生效，但仅适用于本次运行。当前无法保存。",
            "No settings file path is available." => "没有可用的设置文件路径。",
            "Settings version {version} requires a newer Purrminal." => "设置文件版本 {version} 需要较新版本的 Purrminal。",
            "The settings version must be a non-negative integer." => "设置文件的版本号必须为非负整数。",
            "The settings file is not valid TOML for this version." => "设置文件不是此版本可读取的有效 TOML。",
            "Could not read the settings file." => "无法读取设置文件。",
            "Changes are temporary." => "更改仅在本次运行中生效。",
            "Changes are temporary. Fix the file or use a compatible version, then restart." =>
                "更改仅在本次运行中生效。请先修复设置文件或改用兼容版本，然后重启。",
            "Apply or cancel the draft first." => "请先应用或取消草稿。",
            "Applied for this session. Save changes to keep them." => "更改已生效。要在重启后保留，请保存。",
            "Last save succeeded." => "上次保存成功。",
            "Last save failed." => "上次保存失败。",
            "Saved to" => "已保存至",
            "The settings file changed on disk. Your changes are temporary. Restart Purrminal to load the latest file." =>
                "设置文件已被外部修改。更改仅在本次运行中生效。请重启 Purrminal 以加载最新设置。",
            "Another Purrminal process is saving settings. Try again." =>
                "另一个 Purrminal 进程正在保存设置，请稍后重试。",
            "This edit would discard unsupported fields. Use a compatible version to save it." =>
                "这次更改会丢失当前版本不支持的字段，请改用兼容版本保存。",
            "Check that the settings folder is writable, then try again." =>
                "请检查设置文件所在的文件夹是否可写，然后重试。",
            "Waiting for file..." => "正在等待选择文件…",
            "Choose a local theme pack" => "选择本地主题包",
            "Preview local theme pack…" => "预览本地主题包…",
            "Close preview" => "关闭预览",
            "Reading theme pack…" => "正在读取主题包…",
            "Local theme pack preview is available on Linux only." => "仅 Linux 支持本地主题包预览。",
            "Preview only. Nothing is installed or applied. Esc closes the preview." => "仅供预览，不安装或应用主题。按 Esc 关闭预览。",
            "Same name as a bundled theme; these colors are from the local file." => "与内置主题同名；这里展示的是本地文件中的配色。",
            "Could not open the file picker." => "无法打开文件选择器。",
            "Choose one local theme pack at a time." => "一次只能选择一个本地主题包。",
            "Cannot preview this theme pack. Choose a valid regular TOML file (32 KiB max, no symlinks)." =>
                "无法预览主题包。请选择有效的普通 TOML 文件（最大 32 KiB，路径不可包含符号链接）。",
            "Version" => "版本",
            "Standard ANSI (0–7)" => "ANSI 标准色（0–7）",
            "Bright ANSI (8–15)" => "ANSI 亮色（8–15）",
            "Black" => "黑色",
            "Red" => "红色",
            "Green" => "绿色",
            "Yellow" => "黄色",
            "Blue" => "蓝色",
            "Magenta" => "品红",
            "Cyan" => "青色",
            "White" => "白色",
            "Foreground" => "前景",
            "Background" => "背景",
            "Reading YAML…" => "正在读取 YAML…",
            "Choose YAML" => "选择 YAML",
            "Choose a Tabby YAML configuration" => "选择 Tabby YAML 配置",
            "Could not open the file picker. Drop one YAML file here instead." => "无法打开文件选择器。请将一个 YAML 文件拖到这里。",
            "Select one YAML file at a time." => "一次只能预览一个 YAML 文件。",
            "Could not read the selected file." => "无法读取所选文件。",
            "Select a regular YAML file." => "请选择普通 YAML 文件。",
            "The YAML file exceeds the 1 MiB preview limit." => "该 YAML 文件超过 1 MiB 的预览上限。",
            "The selected file is not UTF-8." => "所选文件不是 UTF-8 编码。",
            "Expected a Tabby YAML configuration, not a list or value." => "Tabby YAML 的顶层应为键值结构，不能是列表或单个值。",
            "Could not parse the selected file as Tabby YAML." => "无法将所选文件解析为 Tabby YAML。",
            "This configuration is encrypted. Select a separate unencrypted copy with only the settings you want to import." => "这份配置已加密。请选择单独的未加密副本，只保留你要导入的设置。",
            "The top-level encrypted flag must be true, false, or null." => "顶层 encrypted 字段必须为 true、false 或 null。",
            "Expand top-level YAML merge keys in a separate copy, then select it." => "请在单独的副本中展开顶层 YAML 合并键，再选择该副本。",
            "Clear" => "清除",
            "Preview Tabby YAML" => "预览 Tabby YAML",
            "Choose or drop a YAML file. Preview only: no settings change and no connection opens." => "选择或拖入 YAML 文件。仅预览，不修改设置，也不发起连接。",
            "No supported profiles found in this file." => "此文件中没有支持的连接配置。",
            "Conversion adds a local shell as the default. It is not counted as a source profile." => "转换时会添加一个本地 shell 作为默认配置。它不计入源配置数量。",
            "Conversion keeps the selected default and adds a local shell. The added shell is not counted as a source profile." => "转换时会保留选中的默认配置，并添加一个本地 shell。新增的 shell 不计入源配置数量。",
            "Needs review" => "需要核对",
            "The import command lists warnings. Use - as the output to preview without saving." => "导入命令会列出警告详情。输出位置填 - 可只预览、不写盘。",
            "Check the baud rate before connecting. The default is 115200 with no prompt." =>
                "连接时不会询问波特率，请提前核对默认值 115200。",
            "Serial input and output modes are not imported." => "不导入串口输入和输出模式。",
            "Keyboard → device: newline rule skipped; line endings kept." => "键盘 → 设备：未转换换行规则，将保留原换行。",
            "Device → terminal: newline rule skipped; line endings kept." => "设备 → 终端：未转换换行规则，将保留原换行。",
            "This version cannot open the saved serial framing." => "当前版本不支持此串口帧格式，无法打开连接。",
            "Review the serial settings before connecting." => "连接前请核对串口设置。",
            "This preview does not import or open layouts." => "此预览不会导入或打开分屏布局。",
            "Untitled layout" => "未命名布局",
            "The saved layout is missing." => "缺少保存的分屏结构。",
            "The saved layout structure is invalid." => "保存的分屏结构无效。",
            "This layout includes an unsupported pane type." => "布局中有不支持的分屏类型。",
            "The original pane proportions cannot be preserved." => "无法保留原有的分屏比例。",
            "Local panes only. Skipped by profile conversion." => "仅含本地分屏；普通配置转换会跳过此布局。",
            "This layout exceeds the inspection limit." => "布局超出检查上限。",
            "This layout needs more than eight split levels in Purrminal." => "此布局在 Purrminal 中需要超过八级分屏。",
            "This layout includes saved session state." => "布局中包含已保存的会话状态。",
            "Tabby default. Import would use a fresh local shell profile instead." => "这是 Tabby 的默认布局；导入时会改用新的本地 shell 配置。",
            "Name" => "名称",
            "Example: Work shell" => "例如：工作终端",
            "Executable" => "可执行文件",
            "Leave blank to use the normal shell" => "留空则使用默认 shell",
            "New local profile" => "新建本地配置",
            "Rename local profile" => "重命名本地配置",
            "A local terminal only. Nothing runs until you open the profile." => "仅用于本地终端。打开此配置前不会启动程序。",
            "Only its name changes. The profile ID and launch options stay the same." => "只改名称，配置 ID 和启动选项不变。",
            "Enter an executable name or path, without arguments." => "填写可执行文件的名称或路径，不包含参数。",
            "Ctrl+Enter applies the draft. Escape cancels." => "Ctrl+Enter 应用草稿，Esc 取消。",
            "Apply profile" => "应用配置",
            "Finish entering text before applying." => "请先确认或取消正在输入的文字，再应用配置。",
            "Enter a name with 1 to 80 characters." => "请输入 1 到 80 个字符的名称，不能包含换行或控制字符。",
            "This local profile is missing or has a duplicate ID." => "找不到此本地配置，或配置 ID 重复。",
            "Enter a single executable name or path." => "请输入可执行文件名或路径（最多 1,024 字节）。留空使用默认 shell。",
            "Cancel" => "取消",
            "Add local profile" => "添加本地配置",
            "Rename" => "重命名",
            "Duplicate ID" => "ID 重复",
            "Default" => "默认",
            "Default profile" => "默认配置",
            "Current fallback" => "当前回退",
            "Set default" => "设为默认",
            "custom" => "自定义",
            "No problems found in the configuration." => "未发现配置问题。",
            "Close profiles" => "关闭配置列表",
            "Open profile" => "打开配置",
            "Paste not sent: terminal input is busy." => "终端输入繁忙，粘贴内容未发送。",
            "Paste too large. Paste a smaller chunk." => "粘贴内容过长，请分段重试。",
            "Paste not added: use a single line without control characters." => "未粘贴：请使用不含控制字符的单行文本。",
            "Paste not added: shorten the current line or paste less text." => "未粘贴：请缩短当前行或减少粘贴的文本。",
            "Paste not added: finish or clear the current line first." => "未粘贴：请先完成或清空当前行。",
            "Paste not sent: terminal input is unavailable." => "终端输入不可用，粘贴内容未发送。",
            "Terminal reply not sent: input is busy." => "终端输入繁忙，终端应答未发送。",
            "Terminal reply not sent: input is too large." => "终端应答过长，未发送。",
            "Terminal reply not sent: input is unavailable." => "终端输入不可用，终端应答未发送。",
            "Input not sent: terminal input is busy." => "终端输入繁忙，输入未发送。",
            "Input not sent: input is too large." => "输入内容过长，未发送。",
            "Input not sent: terminal input is unavailable." => "终端输入不可用，输入未发送。",
            "Terminal input stopped. Some queued input may not have arrived." => "终端输入已停止，部分排队的输入可能未送达。",
            "Input stopped; queued input may be lost." => "输入已停止，排队输入可能未送达。",
            "Find in terminal" => "在终端中查找",
            "Previous" => "上一处",
            "Next" => "下一处",
            "Close" => "关闭",
            "Enter next · Shift+Enter previous · Esc close" => "Enter 下一处 · Shift+Enter 上一处 · Esc 关闭",
            "Type to search" => "输入文字开始查找",
            "No matches" => "无匹配项",
            "Output changed · Enter to refresh" => "终端输出已变化 · 按 Enter 刷新",
            "Limit: 256 bytes" => "最多 256 字节",
            "Search unavailable · Try another query" => "暂时无法查找 · 请换一个关键词",
            "Match found" => "已找到匹配项",
            "Paste multiple lines?" => "粘贴多行文本？",
            "The clipboard contains line breaks. Pasting may run commands in the active pane." => "剪贴板包含换行。粘贴后可能在当前分屏执行命令。",
            "Cancel (Esc)" => "取消（Esc）",
            "Paste (Ctrl+Enter)" => "粘贴（Ctrl+Enter）",
            "Open in" => "打开位置",
            "New tab" => "新标签页",
            "Split right" => "向右分屏",
            "Search" => "搜索",
            "Name, group, or ID" => "名称、分组或 ID",
            "Filter by type: type:local, type:ssh, type:serial or type:telnet. Add a name, group or ID to narrow results." =>
                "按类型筛选：type:local、type:ssh、type:serial 或 type:telnet。后面可加名称、分组或 ID 进一步筛选。",
            "Group" => "分组",
            "Show all" => "显示全部",
            "All profiles" => "全部配置",
            "All groups" => "所有分组",
            "Ungrouped" => "未分组",
            "Open a profile" => "打开连接配置",
            "Preview plan" => "预览连接方案",
            "Options" => "选项",
            "Profiles changed. Close and reopen the list." => "配置已变更，请关闭并重新打开列表。",
            "Split target closed. Choose New tab." => "目标分屏已关闭，请选新标签页。",
            "Split closed" => "分屏已关闭",
            "Could not start the selected profile." => "无法启动所选配置。",
            "Open failed" => "打开失败",
            "No matching profiles" => "没有匹配的配置",
            "Selecting a profile does not connect." => "选中配置不会建立连接。",
            "No auto-connect" => "不会自动连接",
            "Open selected" => "打开所选配置",
            "Session ended · Read-only" => "会话已结束 · 只读",
            "Session ended · Read-only. Use Open profile to start a new session." =>
                "会话已结束，只读。可用「打开配置」开始新会话。",
            "Could not start the profile. Use Open profile to choose another." => "无法启动此配置，可从「打开配置」选择其他项。",
            "Dismiss" => "关闭提示",
            "Default profile ID is duplicated. New tabs and splits use the built-in local shell." => "默认配置的 ID 重复。新标签页和分屏将使用内置本地 shell。",
            "NO OPEN TABS" => "没有打开的标签页",
            "TAB" => "标签",
            "PANE" => "分屏",
            "MAXIMIZED" => "已最大化",
            "BELL" => "响铃",
            "Deck" => "工作台",
            "Click a pane to jump" => "点击分屏即可跳转",
            "The source pane is no longer available." => "原分屏已关闭。",
            "Apply swap" => "确认交换",
            "Blank uses the terminal title." => "留空则使用终端标题。",
            "Save name" => "保存名称",
            "Use one line without hidden direction controls." => "请输入单行名称，不要包含隐藏的文字方向控制符。",
            "Use 64 characters or fewer." => "名称不能超过 64 个字符。",
            "Unavailable" => "不可用",
            "Closed" => "已关闭",
            "Landing pane closed" => "落点分屏已关闭",
            "Landing pane closed · reopen Sessions" => "落点分屏已关闭 · 请重新打开会话列表",
            "Current" => "当前",
            "Read-only" => "只读",
            "Tab" => "标签",
            "Pane" => "分屏",
            "No results" => "没有结果",
            "SWAP PANE POSITIONS" => "交换分屏位置",
            "RENAME TAB" => "重命名标签页",
            "WORKBENCH" => "工作台",
            "ACTIONS" => "操作",
            "OPEN SESSIONS" => "已打开的会话",
            "⌘J Sessions" => "⌘J 会话",
            "Ctrl+J Sessions" => "Ctrl+J 会话",
            "⇧⌘J Actions" => "⇧⌘J 操作",
            "Ctrl+Shift+J Actions" => "Ctrl+Shift+J 操作",
            "0 matches" => "无匹配项",
            "Esc cancel" => "Esc 取消",
            "↑↓ Select  ·  Esc cancel" => "↑↓ 选择 · Esc 取消",
            "↑↓ Select  ·  Esc back" => "↑↓ 选择 · Esc 返回",
            "↑↓ Select  ·  PgUp/PgDn Page  ·  Esc back" => "↑↓ 选择 · PgUp/PgDn 翻页 · Esc 返回",
            "jump" => "跳转",
            "run" => "执行",
            "save" => "保存",
            "apply" => "应用",
            "Connection plan" => "连接方案",
            "Back to profiles" => "返回配置列表",
            "Esc Back" => "Esc 返回",
            "Offline preview · Viewing does not connect" => "离线预览 · 查看不会发起连接",
            "Offline preview · No connection" => "离线预览 · 不发起连接",
            "Large configuration. Use F2 to review this profile." => "配置较多，按 F2 查看所选连接。",
            "Later SSH hops ignore saved proxy settings" => "后续 SSH 跳板不使用各自保存的代理设置",
            "Duplicate ID · choose a unique profile" => "ID 重复 · 请选择 ID 唯一的配置",
            "Profile changed · return to the list" => "配置已变更 · 请返回列表",
            "Target pane closed" => "目标分屏已关闭",
            "Jump route invalid · review profile settings" => "跳板路由无效 · 请检查配置",
            "Target host or port missing or invalid" => "目标主机或端口缺失或无效",
            "Jump host or port missing or invalid" => "跳板主机或端口缺失或无效",
            "Proxy host or port missing or invalid" => "代理主机或端口缺失或无效",
            "Proxy command is empty" => "代理命令为空",
            "Serial device or baud rate missing or invalid" => "串口设备或波特率缺失或无效",
            "Saved serial framing is unsupported" => "不支持已保存的串口帧格式",
            "Esc Back     PgUp / PgDn Scroll" => "Esc 返回 · PgUp / PgDn 滚动",
            "Configured local program" => "已配置的本地程序",
            "System login shell" => "系统登录 shell",
            "Default shell" => "默认 shell",
            "Local process" => "本地进程",
            "Local serial port · device not checked" => "本地串口 · 未检查设备",
            "Direct" => "直连",
            "Not encrypted" => "未加密",
            "Show received data as hex" => "以十六进制显示接收数据",
            "Edit locally · Enter sends the line" => "本地编辑 · 按回车发送整行",
            "Hex pairs · Enter sends bytes, no added newline" => "十六进制字节 · 按回车发送，不追加换行",
            "Proxy command (hidden) · runs only on connection" => "代理命令（已隐藏）· 仅连接时运行",
            "Host-key verification required at connection" => "连接时必须验证主机密钥",
            "Host-key verification disabled in saved settings" => "已保存的设置关闭了主机密钥验证",
            "Reachability and host trust were not tested" => "未验证连通性或主机信任",
            "Agent forwarding configured" => "已设置代理转发",
            "Configured device (path hidden)" => "已配置的设备（路径已隐藏）",
            "Jump" => "跳板",
            "Opening later would restore the full split view" => "打开后会恢复完整分屏视图",
            "Target" => "目标",
            "Route" => "路由",
            "Opens in" => "打开位置",
            "Safety" => "安全",
            "Search history" => "查找历史",
            "Search this pane's scrollback" => "在当前分屏的滚动历史中查找",
            "Open a side-by-side pane" => "在右侧打开一个分屏",
            "Split bottom" => "向下分屏",
            "Open a pane below this one" => "在下方打开一个分屏",
            "Focus next pane" => "聚焦下一分屏",
            "Move focus within this tab" => "在当前标签页内切换焦点",
            "Toggle pane zoom" => "切换分屏最大化",
            "Maximize this pane or restore the split" => "最大化当前分屏或恢复布局",
            "Workspace" => "工作区",
            "Open profile picker" => "打开配置选择器",
            "Browse saved profiles without connecting yet" => "浏览已保存的连接配置，不发起连接",
            "Open the configured default profile" => "使用默认配置打开终端",
            "Next tab" => "下一标签页",
            "Switch to the next tab" => "切换到下一标签页",
            "Previous tab" => "上一标签页",
            "Toggle last tab" => "切换到上次使用的标签页",
            "Switch to the previous tab" => "切换到上一标签页",
            "Preferences" => "偏好设置",
            "Open Settings" => "打开设置",
            "Change appearance, shortcuts, or terminal preferences" => "修改外观、快捷键或终端偏好",
            "Rename tab" => "重命名标签页",
            "Save named split layout" => "保存命名分屏布局",
            "Save mixed split recipe" => "保存混合分屏模板",
            "Save pane references only; cannot reopen sessions" => "仅保存窗格引用；无法据此重新打开会话",
            "Review mixed split recipe (no launch)" => "预览混合分屏模板（不启动会话）",
            "Mixed split recipe saved for review only" => "混合分屏模板已保存，仅供预览",
            "Mixed recipe reviewed. No panes opened." => "混合模板已核对，未打开任何窗格。",
            "The workspace and saved SSH host-key settings differ. No panes were opened." => "当前工作区与已保存的 SSH 主机密钥验证设置不一致。未打开任何窗格。",
            "Requires plain local shells and direct saved SSH profiles" => "需要无自定义参数或环境的本地 Shell 及已保存的直连 SSH 配置",
            "A mixed recipe needs plain local shells and direct saved SSH profiles without custom keys, routes, forwards or startup options." => "混合模板仅支持普通本地 Shell 及已保存的直连 SSH 配置，不支持自定义密钥、路由、转发或启动选项。",
            "A mixed recipe profile is missing, duplicated, or changed. Nothing was opened." => "混合模板中的配置缺失、重复或已更改，未打开任何窗格。",
            "Open saved split layout" => "打开已保存的分屏布局",
            "Saved split layouts unavailable" => "无法读取已保存的分屏布局",
            "Check the layout files or restore a backup, then reopen the palette." => "请检查布局文件或恢复备份，然后重新打开命令面板。",
            "Save under this tab’s name" => "使用当前标签页的名称保存",
            "Rename this tab first" => "请先重命名当前标签页",
            "Two or more local panes are required" => "需要至少两个本地窗格",
            "Split layout saved" => "分屏布局已保存",
            "Split layout could not be saved" => "未能保存分屏布局",
            "Split layout could not be opened" => "未能打开分屏布局",
            "A layout with this name already exists" => "同名分屏布局已存在",
            "Another window is saving a split layout. Try again." => "另一个窗口正在保存分屏布局，请重试。",
            "The saved split layout catalog is full. No layout was saved." => "已达到分屏布局存储上限，未保存新布局。",
            "A split layout exceeds the supported file size. No layout was saved." => "有分屏布局超过文件大小限制，未保存新布局。",
            "This layout needs a named tab with two or more local panes" => "请先命名标签页，并保留至少两个本地窗格。",
            "A local profile is missing or changed. No panes were opened." => "本地配置已删除或更改，未打开任何窗格。",
            "A saved local program is unavailable or not executable. No panes were opened." => "保存的本地程序不可用或不可执行，未打开任何窗格。",
            "A saved working directory is unavailable. No panes were opened." => "保存的工作目录不可用，未打开任何窗格。",
            "Choose a local profile with an absolute executable path." => "请选择使用可执行文件绝对路径的本地配置。",
            "The saved layout changed. Reopen the command palette." => "已保存的布局发生变化，请重新打开命令面板。",
            "The split layout store is unavailable." => "无法访问已保存的分屏布局。",
            "A split layout operation is already running." => "另一项分屏布局操作正在进行。",
            "The layout was not opened because the workspace changed." => "工作区已更改，未打开布局。",
            "Opening split layout… Escape cancels" => "正在打开分屏布局… 按 Esc 取消",
            "Give the split layout a valid name and keep it within 16 panes and 8 levels." => "请使用有效的布局名称，并限制在 16 个窗格、8 级分屏以内。",
            "Give this open tab a searchable name" => "给当前标签页设置可搜索的名称",
            "Swap pane positions" => "交换分屏位置",
            "Exchange two panes without restarting them" => "交换两个分屏，无需重启会话",
            "Find an action" => "搜索操作",
            "Find open tabs or panes" => "搜索已打开的标签页或分屏",
            "Untitled terminal" => "未命名终端",
            "Type a tab name" => "输入标签页名称",
            "Layout unavailable · destination closed" => "无法预览布局 · 目标已关闭",
            "No layout to preview" => "没有可预览的布局",
            "PREVIEW" => "预览",
            "Destination is no longer running." => "目标会话已停止。",
            "Panes resize in their new positions. Both sessions keep running." => "分屏会调整尺寸，两个会话继续运行。",
            "Click a pane or use the arrow keys to choose a destination." => "点击分屏或按方向键选择目标。",
            "SOURCE" => "来源",
            "TARGET" => "目标",
            "Tab Placement" => "Tab 选择打开位置",
            "← / → Group" => "← / → 分组",
            "↑ / ↓ Select" => "↑ / ↓ 选择",
            "F2 Preview" => "F2 预览",
            "Enter Open" => "Enter 打开",
            "Esc Cancel" => "Esc 取消",
            "Close profiles to exit" => "关闭配置列表退出",
            "Clear terminal" => "清空终端",
            "Close focused pane" => "关闭当前分屏",
            "Close tab" => "关闭标签页",
            "Copy to clipboard" => "复制到剪贴板",
            "Paste from clipboard" => "从剪贴板粘贴",
            "Copy current path" => "复制当前路径",
            "Delete entire line" => "删除整行",
            "Delete next word" => "删除下一个词",
            "Delete previous word" => "删除上一个词",
            "Duplicate tab" => "复制标签页",
            "Fresh system shell in the same directory" => "在同一目录打开新的系统 shell",
            "Choose a single local tab to duplicate." => "请选择单窗格的本地标签页。",
            "Split tabs cannot be duplicated. No panes were copied." => "暂不支持复制分屏标签页，未复制任何窗格。",
            "The live working directory is unavailable. Use New tab instead." => "无法取得当前工作目录，请使用“新标签页”。",
            "Duplicating a tab in its live directory is available on Linux only." => "目前仅 Linux 支持在当前目录复制标签页。",
            "The system shell could not start in that directory. No tab was added." => "无法在该目录启动系统 shell，未添加标签页。",
            "End of the line" => "移到行尾",
            "Beginning of the line" => "移到行首",
            "Move tab to the left" => "标签页左移",
            "Move tab to the right" => "标签页右移",
            "New window" => "新窗口",
            "Open SFTP panel" => "打开 SFTP 面板",
            "Maximize the active pane" => "最大化当前分屏",
            "Focus the pane below" => "聚焦下方分屏",
            "Focus the pane on the left" => "聚焦左侧分屏",
            "Focus the pane on the right" => "聚焦右侧分屏",
            "Focus the pane above" => "聚焦上方分屏",
            "Focus previous pane" => "聚焦上一分屏",
            "Pin or unpin tab" => "固定或取消固定标签页",
            "Show profile selector" => "显示配置选择器",
            "Show command selector" => "显示命令选择器",
            "Local" => "本地",
            "Serial" => "串口",
            "Settings is not installed in this build" => "此构建未包含设置界面",
            "Default profile is remote. Open the profile picker instead" => "默认配置为远程连接，请使用配置选择器",
            "This tab only has one pane" => "此标签页只有一个分屏",
            "There is no active tab" => "当前没有活动标签页",
            "Restore the split before swapping panes" => "请先恢复分屏布局，再交换位置",
            "The focused pane is no longer running" => "当前分屏的会话已停止",
            "No other pane is running" => "没有其他仍在运行的分屏",
            "There is only one tab" => "当前只有一个标签页",
            "Positions changed · reopen Sessions to refresh number search" => "位置已变化 · 重新打开会话列表可按新编号搜索",
            "pane" => "个分屏",
            "panes" => "个分屏",
            "Zoomed" => "已最大化",
            _ => english,
        }
    }

    pub(crate) fn palette_recent_age(self, age: crate::recent::RelativeAge) -> String {
        use crate::recent::RelativeAge::{Days, Hours, JustNow, Minutes};
        match (self, age) {
            (Self::English, JustNow) => "just now".into(),
            (Self::English, Minutes(n)) => format!("{n} min ago"),
            (Self::English, Hours(n)) => format!("{n} h ago"),
            (Self::English, Days(n)) => format!("{n} d ago"),
            (Self::SimplifiedChinese, JustNow) => "刚刚".into(),
            (Self::SimplifiedChinese, Minutes(n)) => format!("{n} 分钟前"),
            (Self::SimplifiedChinese, Hours(n)) => format!("{n} 小时前"),
            (Self::SimplifiedChinese, Days(n)) => format!("{n} 天前"),
        }
    }

    pub(crate) fn picker_baud(self, rate: u32) -> String {
        if self == Self::SimplifiedChinese { format!("{rate} 波特") }
        else { format!("{rate} baud") }
    }

    pub(crate) fn picker_entry(self, entry: &str) -> String {
        match self {
            Self::English => format!("Entry: {entry}"),
            Self::SimplifiedChinese => format!("入口：{entry}"),
        }
    }

    pub(crate) fn picker_ignored_proxy_count(self, count: usize) -> String {
        match self {
            Self::English => format!("Later SSH hops use the preceding session · {count} saved proxy settings ignored"),
            Self::SimplifiedChinese => format!("后续 SSH 跳板通过上一段会话连接 · 已忽略 {count} 项代理设置"),
        }
    }

    pub(crate) fn picker_jump_count(self, count: usize) -> String {
        if self == Self::SimplifiedChinese { format!("{count} 个跳板") }
        else if count == 1 { "1 jump host".into() }
        else { format!("{count} jump hosts") }
    }

    pub(crate) fn picker_forward_count(self, count: usize) -> String {
        if self == Self::SimplifiedChinese { format!("已为目标设置 {count} 条端口转发") }
        else if count == 1 { "1 target port forward configured".into() }
        else { format!("{count} target port forwards configured") }
    }

    pub(crate) fn picker_split_location(self, tab: usize, pane: usize) -> String {
        if self == Self::SimplifiedChinese { format!("标签页 {tab:02} · 分屏 {pane:02} 的右侧") }
        else { format!("Right of Tab {tab:02} · Pane {pane:02}") }
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn yaml_preview_counts(self, total: usize, skipped: usize, warnings: usize, errors: usize) -> [String; 4] {
        let profiles = self.profile_count(total);
        match self {
            Self::English => [
                profiles,
                format!("{skipped} skipped"),
                format!("{warnings} {}", if warnings == 1 { "warning" } else { "warnings" }),
                format!("{errors} {}", if errors == 1 { "error" } else { "errors" }),
            ],
            Self::SimplifiedChinese => [
                profiles,
                format!("跳过 {skipped} 项"),
                format!("{warnings} 条警告"),
                format!("{errors} 条错误"),
            ],
        }
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn yaml_preview_cap(self, shown: usize, total: usize) -> Option<String> {
        (shown < total).then(|| match self {
            Self::English => format!("Showing {shown} of {}. Counts include rows not shown.", self.profile_count(total)),
            Self::SimplifiedChinese => format!("显示前 {shown} 项，共 {total} 项。统计包含未显示的项目。"),
        })
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn yaml_split_heading(self, total: usize) -> String {
        match self {
            Self::English => format!("Skipped split layouts ({total})"),
            Self::SimplifiedChinese => format!("已跳过的分屏布局（{total}）"),
        }
    }

    #[cfg(feature = "settings-ui")]
    pub(crate) fn yaml_split_cap(self, shown: usize, total: usize) -> Option<String> {
        (shown < total).then(|| match self {
            Self::English => format!("Showing {shown} of {total} skipped layouts."),
            Self::SimplifiedChinese => format!("已跳过 {total} 个布局，此处显示 {shown} 个。"),
        })
    }

    pub(crate) fn restore_counts(self, tabs: usize, panes: usize, skipped: usize) -> String {
        fn plural(count: usize, one: &str, many: &str) -> String {
            format!("{count} {}", if count == 1 { one } else { many })
        }

        match self {
            Self::English => {
                let omitted = || format!("{} not restored", plural(skipped, "pane", "panes"));
                if panes == 0 {
                    return omitted();
                }
                let counts = format!("{} · {}", plural(tabs, "tab", "tabs"), plural(panes, "pane", "panes"));
                if skipped == 0 { counts } else { format!("{counts} · {}", omitted()) }
            }
            Self::SimplifiedChinese => {
                if panes == 0 {
                    return format!("{skipped} 个分屏未恢复");
                }
                let counts = format!("{tabs} 个标签页 · {panes} 个分屏");
                if skipped == 0 { counts } else { format!("{counts} · {skipped} 个分屏未恢复") }
            }
        }
    }

    pub(crate) fn copied_character_count(self, chars: usize) -> String {
        let copied = self.text("Copied");
        match self {
            Self::English => {
                let unit = if chars == 1 { "char" } else { "chars" };
                format!("{copied} · {chars} {unit}")
            }
            Self::SimplifiedChinese => format!("{copied} · {chars} 个字符"),
        }
    }

    pub(crate) fn profile_count(self, count: usize) -> String {
        if self == Self::SimplifiedChinese { format!("{count} 项配置") }
        else if count == 1 { "1 profile".into() }
        else { format!("{count} profiles") }
    }
}

#[cfg(test)]
mod palette_recent_age_tests {
    use super::Locale;
    use crate::recent::RelativeAge;

    #[test]
    fn palette_age_labels_match_legacy_english_and_literal_chinese() {
        use RelativeAge::*;
        for (age, en, zh) in [
            (JustNow, "just now", "刚刚"),
            (Minutes(1), "1 min ago", "1 分钟前"),
            (Minutes(59), "59 min ago", "59 分钟前"),
            (Hours(1), "1 h ago", "1 小时前"),
            (Hours(23), "23 h ago", "23 小时前"),
            (Days(1), "1 d ago", "1 天前"),
            (Days(3), "3 d ago", "3 天前"),
        ] {
            assert_eq!(Locale::English.palette_recent_age(age), en);
            assert_eq!(Locale::SimplifiedChinese.palette_recent_age(age), zh);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "settings-ui")]
    #[test]
    fn startup_blockers_render_with_the_current_ui_language_and_only_safe_data() {
        let cases = [
            (LoadBlocker::NoPath, "No settings file path", "没有可用的设置文件路径"),
            (LoadBlocker::TooNew(i64::MAX), "9223372036854775807 requires", "9223372036854775807 需要"),
            (LoadBlocker::InvalidVersion, "non-negative integer", "非负整数"),
            (LoadBlocker::Malformed, "not valid TOML", "有效 TOML"),
            (LoadBlocker::Unreadable, "Could not read", "无法读取设置文件"),
        ];
        let mut config = Config::default();
        for (blocker, english, chinese) in cases {
            config.appearance.language = Some("en".into());
            let (en, en_recovery) = Locale::for_config(&config).settings_load_blocker(blocker);
            config.appearance.language = Some("zh-CN".into());
            let (zh, zh_recovery) = Locale::for_config(&config).settings_load_blocker(blocker);
            assert!(en.contains(english), "{en}");
            assert!(zh.contains(chinese), "{zh}");
            assert!(en_recovery.starts_with("Changes are temporary."));
            assert!(zh_recovery.starts_with("更改仅在本次运行中生效。"));
            assert_eq!(en_recovery.contains("restart"), blocker != LoadBlocker::NoPath);
            assert_eq!(zh_recovery.contains("重启"), blocker != LoadBlocker::NoPath);
            assert!(!en.contains("{version}") && !zh.contains("{version}"));
        }
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn busy_save_recovery_identifies_purrminal_in_both_languages() {
        use crate::config_file::SaveFailure;
        use purrminal_config::ConfigError;

        let message = SaveFailure::from(ConfigError::SaveBusy).message();
        assert_eq!(Locale::English.text(message), "Another Purrminal process is saving settings. Try again.");
        assert_eq!(ConfigError::SaveBusy.to_string(), message);
        assert_eq!(Locale::SimplifiedChinese.text(message), "另一个 Purrminal 进程正在保存设置，请稍后重试。");
    }

    #[cfg(feature = "settings-ui")]
    #[test]
    fn unsupported_edits_have_a_distinct_save_message_in_both_languages() {
        use crate::config_file::SaveFailure;
        use purrminal_config::ConfigError;

        let message = SaveFailure::from(ConfigError::UnsupportedEdit).message();
        assert_eq!(Locale::English.text(message), ConfigError::UnsupportedEdit.to_string());
        assert_eq!(Locale::SimplifiedChinese.text(message), "这次更改会丢失当前版本不支持的字段，请改用兼容版本保存。");
    }

    #[test]
    fn copied_character_count_preserves_english_and_localizes_the_chinese_unit() {
        for (count, english, chinese) in [
            (0, "Copied · 0 chars", "已复制 · 0 个字符"),
            (1, "Copied · 1 char", "已复制 · 1 个字符"),
            (2, "Copied · 2 chars", "已复制 · 2 个字符"),
        ] {
            assert_eq!(Locale::English.copied_character_count(count), english);
            assert_eq!(Locale::SimplifiedChinese.copied_character_count(count), chinese);
        }
        let count = usize::MAX;
        assert_eq!(Locale::English.copied_character_count(count), format!("Copied · {count} chars"));
        assert_eq!(Locale::SimplifiedChinese.copied_character_count(count), format!("已复制 · {count} 个字符"));
    }

    #[test]
    fn unrecognized_tags_and_uncatalogued_messages_fall_back_without_changing_config() {
        let mut config = Config::default();
        assert_eq!(Locale::for_config(&config), Locale::English);
        config.appearance.language = Some("zh-TW".into());
        assert_eq!(Locale::for_config(&config), Locale::English);
        assert_eq!(config.appearance.language.as_deref(), Some("zh-TW"));
        config.appearance.language = Some("ZH-hans".into());
        let locale = Locale::for_config(&config);
        assert_eq!(locale.text("Settings"), "设置");
        assert_eq!(locale.text("Not yet localized"), "Not yet localized");
        assert_eq!(locale.profile_count(2), "2 项配置");
    }
}

#[cfg(test)]
mod picker_format_tests {
    use super::Locale;

    #[test]
    fn new_picker_text_keeps_counts_and_positions_in_both_languages() {
        let en = Locale::English;
        let zh = Locale::SimplifiedChinese;
        assert_eq!(en.picker_jump_count(1), "1 jump host");
        assert_eq!(zh.picker_jump_count(2), "2 个跳板");
        assert_eq!(en.picker_forward_count(3), "3 target port forwards configured");
        assert_eq!(zh.picker_forward_count(1), "已为目标设置 1 条端口转发");
        assert_eq!(en.picker_split_location(2, 11), "Right of Tab 02 · Pane 11");
        assert_eq!(zh.picker_split_location(2, 11), "标签页 02 · 分屏 11 的右侧");
        assert_eq!(zh.text("All groups"), "所有分组");
        assert_eq!(zh.picker_forward_count(2), "已为目标设置 2 条端口转发");
        assert_eq!(en.picker_baud(9600), "9600 baud");
        assert_eq!(zh.picker_baud(9600), "9600 波特");
        assert_eq!(zh.text("Configured device (path hidden)"), "已配置的设备（路径已隐藏）");
        assert_eq!(zh.text("Jump"), "跳板");
        assert_eq!(en.picker_entry("SOCKS5 · USERHOST:1080"), "Entry: SOCKS5 · USERHOST:1080");
        assert_eq!(zh.picker_entry("SOCKS5 · USERHOST:1080"), "入口：SOCKS5 · USERHOST:1080");
        assert_eq!(zh.picker_ignored_proxy_count(2), "后续 SSH 跳板通过上一段会话连接 · 已忽略 2 项代理设置");
        assert_eq!(zh.text("Offline preview · Viewing does not connect"), "离线预览 · 查看不会发起连接");
        assert_eq!(zh.text("Target pane closed"), "目标分屏已关闭");
    }
}

#[cfg(test)]
mod design_text_tests {
    use super::Locale;

    #[test]
    fn home_and_gallery_text_is_translated() {
        let zh = Locale::SimplifiedChinese;
        for english in ["Home", "New terminal", "Component gallery", "Session console", "Interface theme", "Next interface theme"] {
            assert_ne!(zh.text(english), english, "{english}");
        }
        for english in ["Windows & session", "Restore session", "Smooth scrolling", "Sequence", "Find", "Not set", "Dropdown terminal hotkey", "Conflicts", "Custom"] {
            assert_ne!(zh.text(english), english, "{english}");
        }
        assert_eq!(Locale::English.text("Home"), "Home");
    }
}
