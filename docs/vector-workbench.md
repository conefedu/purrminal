# VECTOR Workbench

VECTOR is the original workspace direction for Purrminal. Treat the terminal as the
main working surface. The shell gains a clear active tab, predictable focus, and quick
access to useful actions without permanent cards or sidebars consuming the output.

## Look and behavior

- Deep blue-grey chrome, a raised action deck, and instrument teal for focus. Use
  position, numbering, and words as well as color. Reserve warnings for real hazards.
- Keep the user’s terminal font, ANSI palette, and background separate from chrome.
  The footer reports actual tab/pane state; do not invent health or latency metrics.
- The deck is available from the toolbar or the configurable Tabby command selector
  shortcut (Ctrl+Shift+P on Linux/Windows, Cmd+Shift+P on macOS). It overlays the
  existing panes without resizing the PTY. Filter the fixed action list, use arrows
  to select, then use Ctrl+Enter (Cmd+Enter on macOS) or click to execute. Plain Enter
  does not dispatch an action. Escape returns to the source pane.
- Action rows show the first configured shortcut that actually triggers the
  action from the terminal. If another action wins the same keys, or a longer
  chord keeps them pending, the deck uses the next working binding or leaves
  the hint blank. **Rename tab** shows its direct inline-rename shortcut;
  selecting the row still opens the deck’s own rename form. **Swap pane
  positions** is deck-only and has no direct shortcut.
- Search understands English action names and common Chinese aliases. Preedit stays
  separate from the committed query. Opening the profile picker does not connect;
  actions that spawn the default profile are disabled in the deck for remote defaults.

## Next design milestones

1. **Workspace navigation.** In the deck, choose **Open sessions** (Ctrl+J inside
   the deck; Cmd+J on macOS). Search titles or labels such as `tab 02 pane 01`.
   On Linux, Page Up and Page Down move the selection by one page without changing
   the search or jumping to a session. They stop at the first or last result.
   Results identify an already-open tab or pane, not a saved connection. The list is
   captured on entry, so a disappearing target stays visible as Closed and cannot
   be redirected to another pane. A tab result remembers its landing pane from
   that snapshot; if the pane closes but the tab remains, the row says Landing
   pane closed and cannot jump. Returning to Actions and back refreshes titles
   and landing panes.
   The live diagram previews the selected tab's split layout without reading its
   terminal contents or changing PTY size. The destination is numbered and highlighted;
   click any pane in the diagram to jump to that exact pane. Zoom is indicated and
   preserved. Closed destinations have no diagram or fallback click.
   Use Ctrl+Shift+J (Cmd+Shift+J on macOS) inside the deck to return to Actions.
   Choose **Rename tab** from Actions to give the current open tab a searchable name.
   Save with Ctrl+Enter (Cmd+Enter on macOS) or **Save name**; cancel with Escape.
   Save a blank name to resume following the terminal title. A name belongs to that
   exact tab until it closes; it is not written to a profile or shell. Search
   `Release Lab pane 02` to narrow to the second split of a named tab. Pane rows
   show their parent label after the numeric location. If multiple tabs have the
   same label, their locations stay distinct; add `tab 03` to narrow further.
   Choose **Swap pane positions**, select another running pane in this tab, then
   choose **Apply swap** or Ctrl+Enter (Cmd+Enter on macOS). Escape cancels.
   Focus follows the original session and only the moved panes take their new sizes.
   Restore a zoomed split first. The Open Sessions diagram still only navigates.
2. **Local command trail.** With opt-in shell integration, show local command boundaries,
   running/completed state, and explicitly supplied exit status. Selecting a valid entry
   scrolls to its output and never reruns anything. Treat shell markers as untrusted
   display data; do not infer prompts, persist command text, or keep stale anchors.
3. **Offline connection plan.** In **Open profile**, select a saved profile and
   choose **Preview plan** or press F2. Review the saved target, connection route,
   and exact tab or split destination without opening a session or contacting a host.
   An SSH plan describes the saved host-key policy, not a verified connection.
   Secrets, command text, and private file paths are not included. Scroll with
   Page Up / Page Down. **Back to profiles** or Escape returns to the same search,
   selection, and placement. If the original split closed, choose a new tab
   explicitly or reopen the picker; the preview never retargets a surviving pane.
   Opening a connection remains a separate action.

## Acceptance

Use a wide and a compact native window. Confirm discoverability, the empty state,
correct typed action targeting, saved theme separation, and exact focus recovery by
mouse and keyboard. Two synthetic PTYs must show stable geometry and receive no deck
navigation or query bytes. Validate real IME separately. Linux/X11 evidence does not
establish native Windows or macOS behavior.

Run `tools/check-vector-named-scope.sh` with a built binary to verify parent-label
search and exact routing with four local raw PTYs. Set
`PURRMINAL_WORKBENCH_TEST_PINYIN=1` on Linux with Fcitx5/Pinyin installed for native IME
input in the tab name and query.

Run `tools/check-profile-preview.sh` for the Linux/X11 offline-plan fixture.
It uses disposable local terminals and unresolvable synthetic saved hostnames,
with gates for unexpected resolver/connect attempts, process launch, and config
writes. It does not require or test a live SSH, Telnet, or serial endpoint.
