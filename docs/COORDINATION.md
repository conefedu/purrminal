# Coordination between workers / 并行开发约定

Historical coordination notes from private development. The public repository is https://github.com/conefedu/purrminal.

| Owner | Branch / worktree | Owns |
|---|---|---|
| app worker | `main` @ `/workspace/purrminal` | root package `purrminal` (the binary): `src/main.rs`, `src/terminal_view.rs`, `src/session.rs`, `src/workspace.rs`, `src/input.rs`, `src/tabs.rs`, `src/panes.rs`, `tools/screenshot.sh` |
| lane worker | `lane/config-ssh` @ `/workspace/purrminal-lane` | `crates/purrminal-config`, `crates/purrminal-themes`, `crates/purrminal-ssh`, `crates/purrminal-keymap`, `crates/purrminal-session`, `crates/purrminal-serial`, `crates/purrminal-telnet`, `crates/purrminal-vault` |

## Rules
- Root `Cargo.toml` stays the app package. The lane worker may add a
  `[workspace]` section with `members = ["crates/*"]` and `[workspace.dependencies]`;
  please don't touch the `[package]`, `[dependencies]` or `[profile.*]` sections of the app
  beyond adding path deps — tell the app worker here instead.
- The app currently has its own in-tree versions of config / theme / keymap
  (`src/config.rs`, `src/theme.rs`, `src/keymap.rs`, all with unit tests). When the
  crates land, the app worker switches over and deletes the in-tree copies. Please keep
  the public API close to them (same TOML format, Tabby action ids and `Ctrl-Shift-T`
  key syntax), or note differences below.
- Lane crates must not depend on `gpui` (keeps their builds fast and testable headless).
  Bridge types (Hsla, Keystroke) live in the app.
- Merge into local `main` with `git merge --no-ff lane/config-ssh` only when
  `cargo test` passes on the lane branch; rebase on `main` first.
- Builds: `nice -n 10`, `CARGO_BUILD_JOBS=3`. The box is heavily loaded; a full gpui
  build takes 1h+. Avoid building the app binary from the lane worktree (use
  `cargo test -p <crate>`), so gpui is compiled only once, in `/workspace/purrminal/target`.
- `target/` is rebuildable and gets wiped on box resets; keep nothing important there.

## Notes / handoff log
- (app) 2026-12-02 21:40 SGT: config TOML format = see README "Config" section;
  `Profile { name, type = "local"|"ssh", ... }`, `hotkeys` table = action id -> [keys].
- (lane) 2026-12-02 SGT: four crates landed under `crates/` (no gpui dependency, all headless-tested).
  Root `Cargo.toml` change: only the `[workspace]` table (`members = [".", "crates/*"]`).
  `README.md`: one attribution paragraph (Tabby scheme files are copied verbatim, MIT).
  Plain `cargo build`/`cargo test` at the root still builds only the app package.

- (lane) 2026-12-02 SGT, round 2: added `purrminal-session`, `purrminal-serial`, `purrminal-telnet`, `purrminal-vault`;
  `purrminal-ssh` gained jump hosts, proxies and port forwarding; `purrminal-config` `SshOptions` gained
  `socks_proxy_host/port`, `http_proxy_host/port` (imported from Tabby) and `Config::jump_chain(id)`,
  and `validate()` now reports jump-host cycles and conflicting transports. No root `Cargo.toml` change.

### What replaces what / 可替换关系

| App module | Crate | Notes |
|---|---|---|
| `src/config.rs` | `purrminal-config` | **Format difference:** profiles now have an `id` and an `[profiles.options]` table (Tabby's layout), appearance keys live under `[appearance]`, `default_profile` holds an id, file has `version = 1`. Files without `version` (= the app's current format, incl. `tools/demo-config.toml`) are migrated on load: top-level `color_scheme`/`color_schemes`, `terminal.font/font_size/scrollback`, name-keyed inline profiles (`identity_file` → `private_keys`), default profile name → id. Test: `migrates_app_scaffold_layout`. Adds groups, SSH/serial/telnet, validation (`Config::validate()`), atomic save, `purrminal-config-import` (Tabby `config.yaml` → TOML). Hotkeys table unchanged (`action = ["Ctrl-Shift-T"]`, sequences as nested arrays). |
| `src/keymap.rs` | `purrminal-keymap` | Same action ids and `Ctrl-Shift-T` syntax; also `⌘-K`, `Ctrl+⌘+F`, `Ctrl--`, modifier-only `Ctrl-Shift`, multi-stroke sequences. Linux/macOS/Windows defaults generated from Tabby (112 actions). `Keystroke::to_gpui()` gives `"ctrl-shift-c"` strings, so the app-side bridge to `gpui::Keystroke` is `Keystroke::parse(&k.to_gpui())`. `Matcher` resolves sequences; `Keymap::conflicts()`. `Config::keymap(Platform::current())` = defaults + overrides. |
| `src/theme.rs` palettes | `purrminal-themes` | 2 Tabby defaults + 191 community schemes. `Rgb::to_u32()` → `gpui::rgb()`. `Config::color_scheme_for(profile, dark)` resolves per-profile override → custom → built-in → Tabby default. |
| ssh profile spawning `ssh` | `purrminal-ssh` | Native russh. `connect_blocking(SshConfig::from_profile(&opts, &cfg.ssh, password))` → `into_parts()` = `(Box<dyn Read+Send>, Box<dyn Write+Send>, SshControl)`, like portable-pty's reader/writer; `SshControl::resize(cols, rows)`, `wait_closed`, `exit_status`. Host-key prompt: `UnknownHostAction::Prompt(Arc<dyn Fn(&HostKeyInfo) -> HostKeyDecision>)` runs on a blocking thread, so it can wait on a UI dialog. Own tokio runtime; callers need none. |
| (new) ssh jump/proxy/forwarding | `purrminal-ssh` | Prefer `SshConfig::from_config(&config, profile_id, \|profile\| password)`: resolves the `jump_host` chain (each hop authenticated separately), SOCKS5 / HTTP CONNECT proxy / `proxy_command` transport, and `forwarded_ports`. `sess.forwards` (bound ports; port 0 = ephemeral) and `sess.forward_errors` (a failed forward doesn't fail the session). Live: `SshControl::add_forward(PortForward::local/remote/dynamic(..))`, `remove_forward(id)`, `forwards()` (blocking; `_async` variants exist). Errors: `SshError::Jump { via, source }`, `Forward`, `Profile`. |
| (new) common session shape | `purrminal-session` | `SessionParts { reader: Box<dyn Read+Send>, writer: Box<dyn Write+Send>, control: Arc<dyn SessionControl> }`, `SessionControl { resize, close, is_closed, wait_closed, exit_status }`. SSH: `sess.into_session_parts()` (old `into_parts()` tuple kept); serial/telnet: `into_parts()`. The terminal view can treat every remote session the same way. |
| (new) serial profiles | `purrminal-serial` | `SerialSession::open(SerialConfig::from_profile(&opts)?)?.into_parts()`. Baud/data/stop bits, parity (none/even/odd; mark/space and 1.5 stop bits → `Unsupported`), RTS/CTS or XON/XOFF, input/output newline translation, slow send, `SerialControl::send_break`. `available_ports()` for a picker. Built without libudev. |
| (new) telnet profiles | `purrminal-telnet` | `TelnetSession::connect(TelnetConfig::from_profile(&opts))?.into_parts()`. Negotiates NAWS (resize → `IAC SB NAWS`), TERMINAL-TYPE, accepts ECHO/SGA, refuses the rest; IAC escaping; local echo until the server says WILL ECHO (input mode `normal` disables it); Enter → CRLF by default. Blocking std I/O, no tokio. |
| (new) passwords | `purrminal-vault` | `UnlockedVault::open(path, passphrase)` / `create`, `SecretStore::{get_secret, set_secret, …}` with `ssh_password(user, host, port)` / `set_ssh_password`; `VaultContent::{get,set,remove}`. Reads Tabby's vault (`vault:` in config.yaml, v1 PBKDF2-SHA512 + AES-256-CBC; `stored_vault_from_tabby_yaml`) and writes v2 (AES-256-GCM, PBKDF2 600k) by default or v1 with `write_tabby_format`. Feature `keyring`: `KeyringStore` (OS keychain, Tabby/keytar-compatible names). Default file: `default_vault_path()`. Feed `SshConfig::from_config`'s password callback from it. |

Suggested app deps: `purrminal-config = { path = "crates/purrminal-config" }`, `purrminal-ssh = { path = "crates/purrminal-ssh" }`, plus as needed `purrminal-session`, `purrminal-serial`, `purrminal-telnet`, `purrminal-vault` (path deps under `crates/`).

### Settings view (proposal, app worker's call)
Since lane crates must not depend on gpui, the settings view is **not** a crate. A draft
GPUI module is in `docs/proposals/settings_view.rs` (+ `settings_demo.rs`): sections
Appearance / Color scheme (list with swatches + live preview) / Profiles (grouped, set default) /
Hotkeys (bindings, custom + conflict marks) / Problems (`validate()`), emits
`SettingsEvent::Changed(Config)`, saves via `Config::save`. It is written against gpui 0.2.2
but **has not been compiled** (to avoid a second gpui build). Suggested wiring: copy to
`src/settings_view.rs` behind a `settings-ui` cargo feature and open it on the `settings` hotkey.
