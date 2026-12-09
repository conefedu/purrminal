# Connections: Telnet receive display (Linux X11)

This focused test drives the native editor with keyboard input on a private, authenticated Xvfb display. The fixture imports a synthetic Tabby profile that sends **and** displays hex, with distinct incoming and outgoing newline rules. Its default local child is `/bin/cat`; its only remote endpoint is a private IPv4 loopback listener that fails the check if contacted.

Use `purrminal` and `purrminal-config-import` from the **same revision**. For the real-window test use the staged Linux preview built with the repository's GPUI X11 focus/input patches (see [Linux native pilot](linux-native-pilot.md)). The importer can be built with `cargo build --locked -p purrminal-config --bin purrminal-config-import`.

```sh
# No X server or network: actual YAML imports and receipt self-tests only.
python3 tools/check-telnet-receive-editor.py --self-test --importer /path/to/purrminal-config-import

# Native window. Requires Python 3.11+, Xvfb, xvfb-run, xauth, xdotool,
# ImageMagick (import and convert), Tesseract English and a working GPU/software renderer.
python3 tools/check-telnet-receive-editor.py --bin /path/to/purrminal --importer /path/to/purrminal-config-import
```

The driver opens Connections (`Ctrl+Shift+O`), edits the selected Telnet profile (`Ctrl+E`), tabs to **Receive display**, and checks the visible label with OCR. It changes hex to text, checks the unsaved bytes, cancels and verifies the original label, then repeats the edit and saves with `Ctrl+S`. A new app process must show the saved text mode and switch back to hex with Space. Each save compares the **entire parsed configuration**, allowing only the target profile's receive mode to differ; omitting the default normal value is valid TOML. A missing display, failed OCR, wrong control, unexpected connection, or missing receipt is a failure, not a skip.

Home, XDG directories and configuration are disposable. No real profile is opened and no server data is exchanged. This is a focused English keyboard check, not pointer, IME, screenshot fidelity or cross-platform acceptance. A `fixture-only` pass never substitutes for the distinct `PASS X11` result.
