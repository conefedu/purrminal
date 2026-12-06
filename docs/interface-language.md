# Interface language

Open **Settings → Language** and choose **English** or **简体中文**. The change
is immediate; click **Save changes / 保存更改** to keep it after restarting.

Existing configurations with no language setting use English. To set it in
TOML, add `language = "zh-CN"` under `[appearance]` (`"en"` for English).
Unsupported language tags fall back to English and are preserved when other
settings are saved. Terminal output, profile names, IDs and keystrokes are not
translated. Technical diagnostic details without a translation stay in English.

The offline `purrminal-config-import` command keeps a nonempty language string
saved at the root of an original Tabby YAML file, such as `language: zh-CN`.
The same English fallback applies to missing or unsupported languages.

The app-owned message catalog is in `src/i18n.rs`. Translate UI strings at
the render boundary, not configuration values or terminal data. For new
languages, add a locale and a selectable label written in that language.
Run `tools/check-settings.sh` on a disposable X11 display to check live
switching, persistence, and the existing settings paths.
