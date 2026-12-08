# Terminal fonts / 终端字体

In **Settings → Appearance → Choose font**, click a family or use the arrow keys to preview it. The top row preserves the exact configured family, even if it is not installed here. Names that suggest a monospace family come next; other public families reported by the operating system are still available. The sample uses your terminal palette and a preview size limited to 9–32 px; a missing glyph may use a fallback font.

**Enter** or **Use font** applies the selection to this workspace. **Esc** or **Cancel** closes the chooser without changing it. **Home/End** go to the first/last family, **Page Up/Down** move by seven rows, and **Tab/Shift+Tab** cycle between the list, Use font, and Cancel. Use **Save changes** in Settings to keep the chosen family after restarting. Reopen Settings to refresh the font inventory after installing a font.

在**设置 → 外观 → 选择字体**中点击字体，或用上下方向键预览。第一项保留配置中的原始名称，即使系统找不到该字体也不会替换它。疑似等宽的字体优先，其他系统字体仍可翻页浏览。预览使用当前终端配色，预览字号限于 9–32 px；缺字时系统可能使用回退字体。

按 **Enter** 或点击**使用字体**，才会应用到当前工作区；**Esc / 取消**不会更改字体。**Home/End** 跳到首尾，**Page Up/Down** 翻七行，**Tab/Shift+Tab** 切换列表、应用、取消。要在重启后保留选择，请在设置中点击**保存更改**。

## Native acceptance

With a real Linux X11 test display and an eligible native build, run `PURRMINAL_SETTINGS_TEST_FONTS=1 BIN=/path/to/purrminal tools/check-settings-focus.sh` to check keyboard preview, cancellation, explicit saving and no PTY input leakage. The headless Rust tests cover ranking, draft and persistence semantics; they are not visual acceptance.
