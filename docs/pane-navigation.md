# Directional splits and numbered panes / 分屏方向和窗格编号

Open the command palette (F1), then choose **Split left**, **Split right**,
**Split above**, or **Split down**. This opens the configured default profile
beside the **focused** pane. The new pane receives input; the original
session keeps running. These are fresh sessions, not clones of the current
process, its output, or its current directory.

With multiple panes open, search for **Focus pane 1** through **Focus pane 9**
in the palette. Only existing positions are listed. Numbering follows each
split tree in order: visit its left or upper branch (including its children)
before its right or lower branch. Moving or closing panes changes positions.
Switching from a zoomed pane to another one restores the split view; choosing
the same pane or binding an absent position leaves the view alone.

按 F1 打开命令面板，选择**向左分屏**、**向右分屏**、**向上分屏**或
**向下分屏**，会在当前窗格相应一侧打开默认配置的新会话，焦点转入新窗格。
原会话继续运行，但新窗格不会复制其运行进程、滚动记录或当前目录。

有多个窗格时，可在面板中搜索**聚焦窗格 1** 至 **聚焦窗格 9**。只显示实际
存在的位置。编号先遍历当前分屏的左侧或上方分支及其子窗格，再遍历另一侧；
移动或关闭窗格后会重新编号。聚焦另一个窗格会退出单窗格放大状态；选择当前
窗格或按下绑定到不存在编号的快捷键则不改变视图。

Use **Settings → Hotkeys** to bind Tabby's `split-left`, `split-top` and
`pane-nav-1` … `pane-nav-9` action IDs. These actions have no default
shortcut. In a native TOML config, for example:

```toml
[hotkeys]
split-left = ["Ctrl-Alt-Shift-L"]
split-top = ["Ctrl-Alt-Shift-U"]
pane-nav-1 = ["Ctrl-Alt-Shift-1"]
```

也可以在**设置 → 快捷键**中绑定以上操作，无需手动编辑配置。
The upstream reference covers [directional splits and numbered navigation](https://github.com/Eugeny/tabby/blob/v1.0.238/tabby-core/src/components/splitTab.component.ts#L273-L332).
For a native Linux/X11 check, run `tools/check-interaction.sh` with a freshly built
executable. Its split scenario types distinct titles into three disposable shells
and switches to each one by number. It does not test Windows or macOS.
