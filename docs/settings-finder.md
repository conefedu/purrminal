# Find a Settings section / 查找设置分区

Open **Settings → Find section**, or press **Ctrl+F** (**Cmd+F** on macOS) in Settings. Type a section name or a control you remember: `font size`, `restore tabs`, `多行粘贴`, or `Tabby YAML`. Both languages work regardless of the display language. Each result opens the section containing the match; it doesn't activate the displayed control.

Use **↑/↓** or **Tab/Shift+Tab** to select a result, then **Enter** to open it, or click the row. **Esc** cancels and returns to the previous section and focus. An empty search lists all eight sections; Enter on “No matching settings sections” does nothing. Arrow keys move the row selection; Left/Right and Home/End move the text caret. The finder uses only built-in setting labels and aliases, not your profiles, file paths, commands, or connection details. Browsing doesn't save a file. The keybinding editor's own Find box keeps its query.

在**设置 → 查找分区**中输入设置名称，例如“字号”“恢复会话”“多行粘贴”或 `Tabby YAML`。在设置内也可按 **Ctrl+F**（macOS 用 **Cmd+F**）。中英文均可搜索；结果仅跳到对应分区，不会切换选项、执行命令或保存配置。可点击结果，或用 **↑/↓**、**Tab/Shift+Tab** 选择，按 **Enter** 打开。按 **Esc** 返回此前的分区。搜索不读取个人配置内容。

The finder doesn't interrupt a local profile draft, shortcut recording, or the font chooser. If you've rebound the finder chord to an overlay shortcut (or it's the start of a custom chord), use the visible **Find section** control. To validate on an isolated X11 test display, run `PURRMINAL_SETTINGS_TEST_FINDER=1 BIN=/path/to/purrminal tools/check-settings-focus.sh`.


For **Preview Tabby YAML**, opening the matching finder result focuses **Choose YAML** without opening the file dialog. Press **Enter** or **Space** again to choose a file. In **Profiles & connections**, the same button is reachable with **Tab** or **Shift+Tab**, even when settings cannot be saved. **Clear** is available while a preview is pending or displayed; clearing returns focus to **Choose YAML**. Previewing does not import profiles, open a connection, or write settings.

搜索“导入”或 `Tabby YAML` 后，打开“预览 Tabby YAML”的结果会将焦点移到“选择 YAML”，不会立即打开文件对话框。再按 **Enter** 或**空格**才选择文件。在“配置与连接”中，也可以用 **Tab / Shift+Tab** 移到此按钮，即使设置不能保存。预览等待中或已有结果时可“清除”，焦点会回到“选择 YAML”。预览不会导入配置、建立连接或写入设置。
