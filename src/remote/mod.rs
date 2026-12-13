//! Remote workflows: connection manager, connect flow, reconnect watch and
//! the SFTP side panel.
//!
//! [`RemoteHub`] is one entity owned by the workspace. While open it is a
//! full-body overlay (manager / profile editor / connect card); while
//! closed it only renders link alerts (auto-reconnect) in a corner.

pub mod connect;
pub mod i18n;
pub mod sftp_panel;
pub mod status;
pub mod style;
pub mod text_field;
mod handoff;
mod ime;
mod serial_picker;
mod view;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::*;
use purrminal_config::{Config, Profile, ProfileKind};
use purrminal_remote::catalog::{step_selection, Catalog, CatalogRow, CatalogSection};
use purrminal_remote::editor::{jump_candidates, Draft, DraftKind, Field, FieldError};
use purrminal_remote::flow::{classify, Command, ConnectFlow, FlowEvent, FlowState, ReconnectPolicy, Secret};
use purrminal_remote::recents::{now as unix_now, Outcome, Recents};
use purrminal_ssh::{HostKeyDecision, SshControl};

use crate::config_file::{ConfigFile, SaveFailure};
use crate::session::{PendingParts, RemoteStart, SharedVault};
use connect::{AttemptHandle, ConnectedSsh, Msg, Secrets};
use handoff::{LatestDelivery, OpenDelivery, OpenRequest, RespawnDelivery};
use ime::FieldInput;
use serial_picker::{SerialPicker, SerialScanPhase};
use text_field::TextField;

/// A connected SSH session waiting to become a pane.
pub struct PreparedLink {
    pub parts: PendingParts,
    pub description: String,
}

pub struct Binding {
    control: SshControl,
    secrets: Secrets,
}

pub enum RemoteEvent {
    /// Ordinary non-SSH launch; never used as fallback for an empty delivery.
    Open { profile: Profile, split: Option<u64>, recent: RefCell<Option<DirectRecent>> },
    /// Preconnected SSH and its own matching pane binding move together.
    Connected { profile: Profile, delivery: OpenDelivery<(PreparedLink, Binding)>, split: Option<u64> },
    /// Replace a pane's dead session only if its matching reconnect is still current.
    Respawn { pane: u64, profile: Profile, delivery: RespawnDelivery<(PreparedLink, SshControl)> },
    ConfigChanged(Config),
    /// The overlay closed; restore terminal focus.
    Dismissed,
}

impl EventEmitter<RemoteEvent> for RemoteHub {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Search,
    Quick,
}

/// Quick launches are one-shot: the URI, history and saved profiles keep their
/// usual meaning. A pointer activation must still match the target it offered.
#[derive(Clone, Copy)]
enum QuickOpen<'a> {
    Default,
    ShiftEnter,
    LineButton(&'a purrminal_remote::QuickTarget),
}

impl QuickOpen<'_> {
    fn profile(self, target: &purrminal_remote::QuickTarget, user: &str) -> Option<Profile> {
        if let Self::LineButton(shown) = self
            && (!matches!(target, purrminal_remote::QuickTarget::Telnet { .. }) || target != shown)
        {
            return None;
        }
        let mut profile = target.to_profile(user);
        if !matches!(self, Self::Default) && let ProfileKind::Telnet(options) = &mut profile.kind {
            options.input_mode = purrminal_config::TelnetInputMode::Readline;
        }
        Some(profile)
    }
}

#[cfg(test)]
mod quick_open_tests {
    use super::*;
    use purrminal_config::TelnetInputMode;
    use purrminal_remote::parse_quick;

    #[::core::prelude::v1::test]
    fn line_open_changes_only_this_telnet_profiles_input_mode() {
        let target = parse_quick("telnet://[::1]:2323").unwrap();
        let ordinary = target.to_profile("test");
        let mut line = ordinary.clone();
        let ProfileKind::Telnet(options) = &mut line.kind else { panic!("Telnet fixture") };
        assert_eq!(options.input_mode, TelnetInputMode::LocalEcho);
        options.input_mode = TelnetInputMode::Readline;
        for action in [QuickOpen::ShiftEnter, QuickOpen::LineButton(&target)] {
            assert_eq!(action.profile(&target, "test"), Some(line.clone()));
        }
        assert_eq!(QuickOpen::Default.profile(&target, "test"), Some(ordinary));
    }

    #[::core::prelude::v1::test]
    fn stale_line_button_never_opens_another_target() {
        let shown = parse_quick("telnet://127.0.0.1:2323").unwrap();
        for input in ["telnet://127.0.0.1:2324", "user@fixture:22", "COM3@9600"] {
            let current = parse_quick(input).unwrap();
            assert!(QuickOpen::LineButton(&shown).profile(&current, "test").is_none());
            if !matches!(current, purrminal_remote::QuickTarget::Telnet { .. }) {
                assert_eq!(QuickOpen::ShiftEnter.profile(&current, "test"), Some(current.to_profile("test")));
            }
        }
    }
}

pub struct EditState {
    pub draft: Draft,
    pub field: usize,
    pub errors: Vec<FieldError>,
    save_error: Option<SaveFailure>,
    /// Only Save & connect on this same failed profile may continue its requested split.
    retry_split: Option<u64>,
    /// Text fields mirror the draft while editing.
    buffer: FieldInput,
    // Owned by this draft: replacing or closing the edit invalidates its scan.
    serial_picker: Option<SerialPicker>,
    // Stock X11 autorepeat can look like fresh key presses after a transition.
    serial_escape_latched: bool,
}

impl EditState {
    fn step_transport_choice(&mut self, field: Field, delta: i32) -> bool {
        use purrminal_remote::editor::{cycle_data_bits, cycle_serial_parity, cycle_stop_bits, cycle_telnet_input_mode, cycle_telnet_output_mode};
        match field {
            Field::DataBits => {
                self.draft.databits = cycle_data_bits(self.buffer.text(), delta).to_owned();
                self.buffer = FieldInput::draft(field, &self.draft.databits);
            }
            Field::StopBits => self.draft.stopbits = cycle_stop_bits(self.draft.stopbits, delta),
            Field::Parity => self.draft.parity = cycle_serial_parity(self.draft.parity, delta),
            Field::FlowControl => self.draft.serial_flow = self.draft.serial_flow.step(delta),
            Field::TelnetInputMode => self.draft.telnet_input_mode = cycle_telnet_input_mode(self.draft.telnet_input_mode, delta),
            Field::TelnetOutputMode => self.draft.telnet_output_mode = cycle_telnet_output_mode(self.draft.telnet_output_mode, delta),
            _ => return false,
        }
        true
    }

    fn sync_buffer(&mut self) {
        if let Some(f) = self.draft.fields().get(self.field) {
            if let Some(t) = self.draft.text_mut(*f) {
                *t = self.buffer.text().to_owned();
            }
        }
    }

    /// A profile is publishable (and eligible to connect) only after the
    /// guarded write accepts it. Leave the draft and focused buffer intact
    /// when the write is rejected.
    fn save(&mut self, config: &Config, file: &ConfigFile) -> Option<(Config, Profile)> {
        self.sync_buffer();
        self.errors = self.draft.validate(config);
        if let Some(first) = self.errors.first() {
            if let Some(i) = self.draft.fields().iter().position(|f| *f == first.field) {
                self.field = i;
                self.buffer = FieldInput::draft(first.field, self.draft.text(first.field).unwrap_or(""));
            }
            return None;
        }
        let profile = self.draft.to_profile(config);
        let mut next = config.clone();
        match next.profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(slot) => *slot = profile.clone(),
            None => next.profiles.push(profile.clone()),
        }
        self.save_error = file.save(&next).err();
        self.save_error.is_none().then_some((next, profile))
    }
}

#[cfg(test)]
mod profile_write_tests {
    use super::*;
    use std::fs;

    fn editor(draft: Draft, new_name: &str) -> EditState {
        EditState {
            draft,
            field: 0,
            errors: vec![],
            save_error: None,
            retry_split: None,
            buffer: FieldInput::draft(Field::Name, new_name),
            serial_picker: None, serial_escape_latched: false,
        }
    }

    #[::core::prelude::v1::test]
    fn changed_file_rejects_replacement_without_discarding_the_edited_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut original = Config::default();
        let mut draft = Draft::new(DraftKind::Telnet);
        draft.name = "Original fixture".into();
        draft.host = "127.0.0.1".into();
        let profile = draft.to_profile(&original);
        original.profiles.push(profile.clone());
        original.save(&path).unwrap();

        let (loaded, file) = ConfigFile::load(Some(path.clone()));
        let mut edit = editor(Draft::from_profile(&profile).unwrap(), "Unsaved fixture");
        let mut latest = loaded.clone();
        latest.appearance.font_size += 1.;
        file.fork_workspace().save(&latest).unwrap();
        let latest_bytes = fs::read(&path).unwrap();

        assert!(edit.save(&loaded, &file).is_none());
        assert_eq!(edit.save_error, Some(SaveFailure::Changed));
        assert!(edit.errors.is_empty());
        assert_eq!(edit.field, 0);
        assert_eq!(edit.buffer.text(), "Unsaved fixture");
        assert_eq!(edit.draft.name, "Unsaved fixture");
        assert_eq!(edit.draft.id.as_deref(), Some(profile.id.as_str()));
        assert_eq!(fs::read(&path).unwrap(), latest_bytes);
        assert_eq!(Config::load(&path).unwrap().profile(&profile.id), Some(&profile));
    }

    #[::core::prelude::v1::test]
    fn telnet_receive_display_edits_only_the_draft_until_saved_and_reopens() {
        use purrminal_config::{import::import_tabby_yaml, TelnetInputMode, TelnetOutputMode};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // A Tabby profile that sends hex and also *independently* displays hex.
        let imported = import_tabby_yaml("profiles:\n  - {type: telnet, id: rig, name: Rig, options: {host: localhost, inputMode: readline-hex, outputMode: hex}}")
            .unwrap().config;
        imported.save(&path).unwrap();
        for (before, after, delta) in [
            (TelnetOutputMode::Hex, TelnetOutputMode::Normal, -1),
            (TelnetOutputMode::Normal, TelnetOutputMode::Hex, 1),
        ] {
            let (current, file) = ConfigFile::load(Some(path.clone()));
            let original = current.profile("rig").unwrap();
            let mut edit = editor(Draft::from_profile(original).unwrap(), &original.name);
            let field = Field::TelnetOutputMode;
            edit.field = edit.draft.fields().iter().position(|f| *f == field).unwrap();
            edit.buffer = FieldInput::draft(field, "");
            assert_eq!(edit.draft.telnet_output_mode, before);
            assert_eq!(edit.draft.telnet_input_mode, TelnetInputMode::ReadlineHex);

            let disk_before = fs::read(&path).unwrap();
            assert!(edit.step_transport_choice(field, delta));
            assert_eq!(edit.draft.telnet_output_mode, after);
            assert_eq!(fs::read(&path).unwrap(), disk_before);

            let mut expected = original.clone();
            let ProfileKind::Telnet(options) = &mut expected.kind else { panic!("Telnet profile") };
            options.output_mode = after;
            let (_, saved) = edit.save(&current, &file).unwrap();
            assert_eq!(saved, expected);
            let reopened = Config::load(&path).unwrap();
            assert_eq!(reopened.profile("rig"), Some(&expected));
        }
    }

    #[::core::prelude::v1::test]
    fn data_bits_arrows_correct_the_focused_text_without_saving_or_changing_other_options() {
        use purrminal_config::import::import_tabby_yaml;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        import_tabby_yaml("profiles:\n  - {type: serial, id: rig, name: Rig, options: {port: fixture, baudrate: 9600, databits: 9, stopbits: 2, parity: even, xon: true}}")
            .unwrap().config.save(&path).unwrap();
        let (current, file) = ConfigFile::load(Some(path.clone()));
        let mut expected = current.profile("rig").unwrap().clone();
        let mut edit = editor(Draft::from_profile(&expected).unwrap(), &expected.name);
        let before = fs::read(&path).unwrap();
        assert!(edit.save(&current, &file).is_none());
        assert_eq!(edit.draft.fields()[edit.field], Field::DataBits);
        assert_eq!(edit.buffer.text(), "9");
        assert_eq!(edit.draft.to_profile(&current), expected);
        for (delta, value) in [(-1, "8"), (1, "5"), (1, "6")] {
            assert!(edit.step_transport_choice(Field::DataBits, delta));
            assert_eq!(edit.buffer.text(), value);
            edit.sync_buffer();
            assert_eq!(edit.draft.databits, value);
            assert!(edit.draft.validate(&current).is_empty());
        }
        edit.buffer.backspace(false);
        edit.buffer.insert("7", false);
        edit.sync_buffer();
        assert!(edit.step_transport_choice(Field::DataBits, -1));
        assert_eq!(fs::read(&path).unwrap(), before);
        let ProfileKind::Serial(options) = &mut expected.kind else { panic!("serial profile") };
        options.databits = 6;
        assert_eq!(edit.save(&current, &file).unwrap().1, expected);
        assert_eq!(Config::load(&path).unwrap().profile("rig"), Some(&expected));
    }

    #[::core::prelude::v1::test]
    fn serial_stop_bits_keep_imported_framing_until_explicit_edit_and_save() {
        use purrminal_config::{import::import_tabby_yaml, stop_bits::StopBits::*};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let imported = import_tabby_yaml("profiles:\n  - {type: serial, id: rig, name: Rig, options: {port: fixture, baudrate: 9600, stopbits: 1.5, parity: even, rtscts: true}}")
            .unwrap().config;
        imported.save(&path).unwrap();
        for (before, after, delta) in [(OnePointFive, Two, 1), (Two, One, -1)] {
            let (current, file) = ConfigFile::load(Some(path.clone()));
            let original = current.profile("rig").unwrap();
            let mut edit = editor(Draft::from_profile(original).unwrap(), &original.name);
            let field = Field::StopBits;
            edit.field = edit.draft.fields().iter().position(|f| *f == field).unwrap();
            edit.buffer = FieldInput::draft(field, "");
            assert_eq!(edit.draft.stopbits, before);
            assert_eq!(&edit.draft.to_profile(&current), original);

            let disk_before = fs::read(&path).unwrap();
            assert!(edit.step_transport_choice(field, delta));
            assert_eq!(fs::read(&path).unwrap(), disk_before);
            let mut expected = original.clone();
            let ProfileKind::Serial(options) = &mut expected.kind else { panic!("serial profile") };
            options.stopbits = after;
            let (_, saved) = edit.save(&current, &file).unwrap();
            assert_eq!(saved, expected);
            assert_eq!(Config::load(&path).unwrap().profile("rig"), Some(&expected));
        }
    }

    #[::core::prelude::v1::test]
    fn imported_serial_parity_survives_rename_then_changes_only_on_save() {
        use purrminal_config::{import::import_tabby_yaml, Parity};

        let dir = tempfile::tempdir().unwrap();
        for (text, parity, delta, replacement) in [
            ("mark", Parity::Mark, 1, Parity::None),
            ("space", Parity::Space, -1, Parity::Odd),
        ] {
            let path = dir.path().join(format!("{text}.toml"));
            let yaml = format!("profiles:\n  - {{type: serial, id: rig, name: Rig, options: {{port: fixture, parity: {text}, databits: 7, stopbits: 2, xoff: true}}}}");
            import_tabby_yaml(&yaml).unwrap().config.save(&path).unwrap();
            let (current, file) = ConfigFile::load(Some(path.clone()));
            let mut expected = current.profile("rig").unwrap().clone();
            let mut edit = editor(Draft::from_profile(&expected).unwrap(), "Renamed");
            assert_eq!(edit.draft.parity, parity);
            expected.name = "Renamed".into();
            assert_eq!(edit.save(&current, &file).unwrap().1, expected);

            let (current, file) = ConfigFile::load(Some(path.clone()));
            assert_eq!(current.profile("rig"), Some(&expected));
            let mut edit = editor(Draft::from_profile(&expected).unwrap(), &expected.name);
            edit.field = edit.draft.fields().iter().position(|f| *f == Field::Parity).unwrap();
            edit.buffer = FieldInput::draft(Field::Parity, "");
            let before = fs::read(&path).unwrap();
            assert!(edit.step_transport_choice(Field::Parity, delta));
            assert_eq!(fs::read(&path).unwrap(), before);
            let ProfileKind::Serial(options) = &mut expected.kind else { panic!("serial profile") };
            options.parity = replacement;
            assert_eq!(edit.save(&current, &file).unwrap().1, expected);
            assert_eq!(Config::load(&path).unwrap().profile("rig"), Some(&expected));
        }
    }

    #[::core::prelude::v1::test]
    fn serial_flow_edits_preserve_imported_flags_until_changed_and_saved() {
        use purrminal_config::import::import_tabby_yaml;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let imported = import_tabby_yaml("profiles:\n  - {type: serial, id: rig, name: Rig, options: {port: fixture, baudrate: 9600, stopbits: 2, parity: even, rtscts: true, xoff: true}}")
            .unwrap().config;
        imported.save(&path).unwrap();
        for (delta, flags) in [
            (0, (true, false, true)), (1, (true, false, false)),
            (1, (false, true, true)), (1, (false, false, false)), (-1, (false, true, true)),
        ] {
            let (current, file) = ConfigFile::load(Some(path.clone()));
            let original = current.profile("rig").unwrap();
            let mut edit = editor(Draft::from_profile(original).unwrap(), "Renamed");
            let mut expected = original.clone();
            expected.name = "Renamed".into();
            let disk_before = fs::read(&path).unwrap();
            if delta != 0 {
                let field = Field::FlowControl;
                edit.field = edit.draft.fields().iter().position(|f| *f == field).unwrap();
                edit.buffer = FieldInput::draft(field, "");
                assert!(edit.step_transport_choice(field, delta));
            }
            assert_eq!(fs::read(&path).unwrap(), disk_before);
            let ProfileKind::Serial(options) = &mut expected.kind else { panic!("serial profile") };
            (options.rtscts, options.xon, options.xoff) = flags;
            let (_, saved) = edit.save(&current, &file).unwrap();
            assert_eq!(saved, expected);
            assert_eq!(Config::load(&path).unwrap().profile("rig"), Some(&expected));
        }
    }

    #[::core::prelude::v1::test]
    fn busy_first_save_can_retry_the_same_draft_without_losing_the_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (config, file) = ConfigFile::load(Some(path.clone()));
        let mut draft = Draft::new(DraftKind::Telnet);
        draft.host = "127.0.0.1".into();
        let mut edit = editor(draft, "Retry fixture");
        let lock = fs::File::create(path.with_extension("toml.lock")).unwrap();
        lock.try_lock().unwrap();

        assert!(edit.save(&config, &file).is_none());
        assert_eq!(edit.save_error, Some(SaveFailure::Busy));
        assert_eq!(edit.buffer.text(), "Retry fixture");
        assert!(!path.exists());

        drop(lock);
        let (saved, profile) = edit.save(&config, &file).unwrap();
        assert_eq!(edit.save_error, None);
        assert_eq!(saved.profile(&profile.id), Some(&profile));
        assert_eq!(profile.name, "Retry fixture");
        assert_eq!(Config::load(&path).unwrap().profile(&profile.id), Some(&profile));
    }
}

pub struct ConnectCard {
    pub profile: Profile,
    pub flow: ConnectFlow,
    pub attempt: Option<AttemptHandle>,
    pub hostkey_reply: Option<std::sync::mpsc::Sender<HostKeyDecision>>,
    pub secret: TextField,
    pub secrets: Secrets,
    pub remember: bool,
    /// Wall-clock start for the elapsed readout.
    pub started: Instant,
    pub banner: Option<String>,
    /// Opened from outside the manager (profile picker, palette): cancelling
    /// closes the overlay instead of returning to the list.
    request: OpenRequest,
}

pub enum Mode {
    Browse,
    Edit(Box<EditState>),
    Connect(Box<ConnectCard>),
}

/// A live SSH pane opened from the hub (watched for reconnects, SFTP).
pub struct LiveLink {
    pub profile: Profile,
    pub control: SshControl,
    pub flow: ConnectFlow,
    pub attempt: Option<AttemptHandle>,
    pub secrets: Secrets,
    /// Last SSH ping round trip.
    respawn: LatestDelivery<(PreparedLink, SshControl)>,
    pub rtt_ms: Option<u32>,
    pub ping_inflight: bool,
    pub last_ping: Option<Instant>,
}

/// Live numbers for a pane's status-bar segments.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkStats {
    pub rtt_ms: Option<u32>,
    pub cipher: Option<String>,
    pub kex: Option<String>,
    pub rx: u64,
    pub tx: u64,
    pub state: &'static str,
}

/// ssh-agent identities, loaded in the background when the manager opens.
#[derive(Debug, Clone, Default)]
pub struct AgentView {
    pub keys: Vec<purrminal_ssh::AgentKey>,
    pub error: Option<String>,
    pub loaded: bool,
}

pub struct RemoteHub {
    pub config: Config,
    file: ConfigFile,
    vault: SharedVault,
    pub catalog: Catalog,
    pub recents: Rc<Recents>,
    history: RecentHistory,
    pub focus: FocusHandle,
    pub open: bool,
    pub mode: Mode,
    pub pane: Pane,
    query: FieldInput,
    quick: FieldInput,
    ime_generation: u64,
    serial_generation: u64,
    _ime_activation: Subscription,
    pub quick_error: Option<String>,
    pub rows: Vec<CatalogRow>,
    pub selected: Option<usize>,
    pub collapsed: HashSet<CatalogSection>,
    pub scroll: ScrollHandle,
    short_browse_preview: bool,
    // Only the currently visible compact detail owns this wheel/keyboard offset.
    short_preview_scroll: Option<(Size<Pixels>, String, ScrollHandle)>,
    short_edit_scroll: ScrollHandle,
    pub links: HashMap<u64, LiveLink>,
    epoch: Instant,
    _ticker: Task<()>,
    pub toast: Option<(String, Instant)>,
    /// Profile id armed for deletion (press Delete twice).
    pub delete_armed: Option<String>,
    delete_error: Option<SaveFailure>,
    /// Hosts from `~/.ssh/config` not saved as profiles yet.
    pub imports: Vec<Profile>,
    pub agent: AgentView,
    last_traffic: HashMap<u64, (u64, u64)>,
}

/// One mutable authority for each on-disk Remote Hub history in this app.
#[derive(Default)]
struct RecentHistories(HashMap<PathBuf, RecentHistory>);

impl Global for RecentHistories {}

impl RecentHistories {
    fn for_path(&mut self, path: Option<&Path>) -> RecentHistory {
        let Some(path) = path else { return RecentHistory::new(None) };
        self.0.entry(path.to_path_buf())
            .or_insert_with(|| RecentHistory::new(Some(path)))
            .clone()
    }
}

#[derive(Clone)]
struct RecentHistory {
    path: Option<PathBuf>,
    current: Rc<RefCell<Rc<Recents>>>,
}

impl RecentHistory {
    fn new(path: Option<&Path>) -> Self {
        Self {
            path: path.map(Path::to_path_buf),
            current: Rc::new(RefCell::new(Rc::new(path.map(Recents::load).unwrap_or_default()))),
        }
    }

    fn snapshot(&self) -> Rc<Recents> {
        self.current.borrow().clone()
    }

    fn edit(&self, persist: bool, edit: impl FnOnce(&mut Recents)) {
        let mut current = self.current.borrow_mut();
        edit(Rc::make_mut(&mut current));
        if persist && let Some(path) = &self.path && let Err(e) = current.save(path) {
            log::warn!("recents: {e}");
        }
    }
}

/// One direct Remote Hub launch, not a profile/pane lookup performed after
/// an async connect. Lives with the new TerminalView, including tab moves.
pub struct DirectRecent {
    history: RecentHistory,
    profile_id: String,
}

impl DirectRecent {
    pub(crate) fn finish(slot: &mut Option<Self>, result: RemoteStart) {
        let Some(Self { history, profile_id }) = slot.take() else { return };
        // Failures are shown in their terminal. Don't replace the last
        // successful link time or convert a failed attempt into a history row.
        if result == RemoteStart::Connected {
            history.edit(true, |recent| recent.record(&profile_id, unix_now(), Outcome::Connected, None));
        }
    }
}

#[cfg(test)]
mod shared_history_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn sibling_connections_accumulate_without_reordering_a_held_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recents.toml");
        let mut store = RecentHistories::default();
        let left = store.for_path(Some(&path));
        let right = store.for_path(Some(&path));
        let empty = right.snapshot();

        left.edit(true, |r| r.record("serial:a", 100, Outcome::Connected, None));
        let visible = right.snapshot();
        assert_eq!(visible.most_recent(4), ["serial:a"]);
        right.edit(true, |r| r.record("serial:b", 101, Outcome::Connected, None));
        left.edit(true, |r| r.record("serial:a", 102, Outcome::Connected, None));

        assert!(empty.profiles.is_empty());
        assert_eq!(visible.most_recent(4), ["serial:a"]);
        assert_eq!(visible.get("serial:a").unwrap().count, 1);
        let final_history = Recents::load(&path);
        assert_eq!(final_history.most_recent(4), ["serial:a", "serial:b"]);
        assert_eq!(final_history.get("serial:a").unwrap().count, 2);
        assert_eq!(final_history.get("serial:b").unwrap().count, 1);
        assert_eq!(left.snapshot(), right.snapshot());
        assert_eq!(left.snapshot().as_ref(), &final_history);
    }

    #[::core::prelude::v1::test]
    fn direct_result_is_consumed_at_most_once_and_failure_leaves_history_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recents.toml");
        let history = RecentHistory::new(Some(&path));
        let for_id = |id: &str| Some(DirectRecent { history: history.clone(), profile_id: id.into() });

        let mut failed = for_id("serial:never-ready");
        DirectRecent::finish(&mut failed, RemoteStart::Failed);
        DirectRecent::finish(&mut failed, RemoteStart::Connected);
        assert!(failed.is_none());
        assert!(history.snapshot().profiles.is_empty());
        assert!(!path.exists());

        let mut ready = for_id("telnet:ready");
        DirectRecent::finish(&mut ready, RemoteStart::Connected);
        DirectRecent::finish(&mut ready, RemoteStart::Connected);
        assert_eq!(history.snapshot().get("telnet:ready").unwrap().count, 1);
        let before = std::fs::read(&path).unwrap();

        let mut retry = for_id("telnet:ready");
        DirectRecent::finish(&mut retry, RemoteStart::Failed);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(history.snapshot().get("telnet:ready").unwrap().outcome, Outcome::Connected);
    }

    #[::core::prelude::v1::test]
    fn transient_edits_do_not_save_and_unrelated_paths_are_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let first_path = dir.path().join("recents.toml");
        let second_path = dir.path().join("other").join("recents.toml");
        let mut store = RecentHistories::default();
        let first = store.for_path(Some(&first_path));
        let sibling = store.for_path(Some(&first_path));
        let other = store.for_path(Some(&second_path));
        let memory = store.for_path(None);
        let separate_memory = store.for_path(None);
        first.edit(false, |r| r.record_quick("synthetic.invalid"));
        memory.edit(true, |r| r.record("local:memory", 1, Outcome::Connected, None));
        assert!(!first_path.exists() && !second_path.exists());
        assert_eq!(sibling.snapshot().quick, ["synthetic.invalid"]);
        assert!(other.snapshot().quick.is_empty());
        assert!(separate_memory.snapshot().profiles.is_empty());
        sibling.edit(true, |r| r.record("serial:good", 1, Outcome::Connected, None));
        assert_eq!(Recents::load(&first_path).quick, ["synthetic.invalid"]);
        assert!(!second_path.exists());
    }
}

const TICK: Duration = Duration::from_millis(120);

impl RemoteHub {
    fn translator(&self) -> i18n::Translator {
        i18n::Translator(crate::i18n::Locale::for_config(&self.config))
    }

    pub fn new(config: Config, file: ConfigFile, vault: SharedVault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ime_activation = cx.observe_window_activation(window, |hub, window, cx| {
            // A native window switch can dismiss its candidate without an
            // unmark callback to the currently rendered editor.
            if !window.is_window_active() && hub.ime_entry_mut().is_some() {
                hub.reset_ime_target();
                cx.notify();
            }
        });
        let recents_path = match &file {
            ConfigFile::Writable { path, .. } => Some(path.with_file_name("recents.toml")),
            _ => None,
        };
        let history = cx.default_global::<RecentHistories>().for_path(recents_path.as_deref());
        let recents = history.snapshot();
        let ticker = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
            cx.background_executor().timer(TICK).await;
            if this.update(cx, |hub, cx| hub.tick(cx)).is_err() {
                break;
            }
        });
        let mut hub = Self {
            catalog: Catalog::new(&config),
            config,
            file,
            vault,
            recents,
            history,
            focus: cx.focus_handle(),
            open: false,
            mode: Mode::Browse,
            pane: Pane::Search,
            query: FieldInput::ime(""),
            quick: FieldInput::plain(""),
            ime_generation: 0,
            serial_generation: 0,
            _ime_activation: ime_activation,
            quick_error: None,
            rows: vec![],
            selected: None,
            collapsed: HashSet::new(),
            scroll: ScrollHandle::new(),
            short_browse_preview: false,
            short_preview_scroll: None,
            short_edit_scroll: ScrollHandle::new(),
            links: HashMap::new(),
            epoch: Instant::now(),
            _ticker: ticker,
            toast: None,
            delete_armed: None,
            delete_error: None,
            imports: vec![],
            agent: AgentView::default(),
            last_traffic: HashMap::new(),
        };
        hub.refresh_rows();
        hub
    }

    pub fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    pub fn set_config(&mut self, config: Config, cx: &mut Context<Self>) {
        self.config = config;
        self.imports.retain(|p| self.config.profile(&p.id).is_none());
        self.catalog = Catalog::with_imports(&self.config, &self.imports);
        self.refresh_rows();
        cx.notify();
    }

    pub fn refresh_rows(&mut self) {
        let keep = self.selected_id();
        // Publish metadata and row order from the same snapshot. Unrelated
        // repaints in this window do not move the keyboard target.
        self.recents = self.history.snapshot();
        self.rows = self.catalog.rows(self.query.text(), &self.recents, &self.collapsed);
        self.selected = keep
            .and_then(|id| self.rows.iter().position(|r| r.profile_id() == Some(id.as_str())))
            .or_else(|| step_selection(&self.rows, None, 1));
    }

    pub fn selected_id(&self) -> Option<String> {
        self.selected.and_then(|i| self.rows.get(i)).and_then(|r| r.profile_id()).map(String::from)
    }

    pub fn show(&mut self, query: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_ime_target();
        self.open = true;
        if !matches!(self.mode, Mode::Connect(_)) {
            self.mode = Mode::Browse;
        }
        // A fresh open starts from an empty filter so stale searches never
        // hide profiles; callers can still seed one (e.g. `type:ssh`).
        self.query = FieldInput::ime(query.unwrap_or(""));
        self.pane = Pane::Search;
        self.short_browse_preview = false;
        self.delete_error = None;
        self.reload_sources(cx);
        self.refresh_rows();
        window.focus(&self.focus);
        cx.notify();
    }

    /// Re-reads `~/.ssh/config` and (in the background) the ssh-agent keys.
    fn reload_sources(&mut self, cx: &mut Context<Self>) {
        let home = dirs::home_dir();
        self.imports = home
            .as_deref()
            .map(|h| purrminal_remote::sshconfig::to_profiles(&purrminal_remote::sshconfig::load_user_config(h), &self.config, Some(h)))
            .unwrap_or_default();
        self.catalog = Catalog::with_imports(&self.config, &self.imports);
        let sock: Option<PathBuf> = self.config.ssh.agent_socket.clone().map(PathBuf::from).or_else(|| std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from));
        let Some(sock) = sock else {
            self.agent = AgentView { keys: vec![], error: Some("no agent (SSH_AUTH_SOCK unset)".into()), loaded: true };
            return;
        };
        let task = cx.background_spawn(async move { purrminal_ssh::agent_keys_blocking(Some(&sock)) });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let r = task.await;
            let _ = this.update(cx, |hub, cx| {
                hub.agent = match r {
                    Ok(keys) => AgentView { keys, error: None, loaded: true },
                    Err(e) => AgentView { keys: vec![], error: Some(e.to_string()), loaded: true },
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves imported `~/.ssh/config` hosts (and the jump hosts they need).
    pub fn import_hosts(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let mut want: Vec<String> = ids;
        let mut i = 0;
        while i < want.len() {
            if let Some(ProfileKind::Ssh(o)) = self.imports.iter().find(|p| p.id == want[i]).map(|p| &p.kind) {
                if let Some(j) = &o.jump_host {
                    if self.imports.iter().any(|p| &p.id == j) && !want.contains(j) {
                        want.push(j.clone());
                    }
                }
            }
            i += 1;
        }
        let mut next = self.config.clone();
        let mut n = 0;
        for p in self.imports.iter().filter(|p| want.contains(&p.id)) {
            if next.profile(&p.id).is_none() {
                next.profiles.push(p.clone());
                n += 1;
            }
        }
        if n == 0 {
            return;
        }
        let keep = self.selected_id();
        if self.persist(next, cx).is_ok() {
            self.flash(self.translator().tf("Imported {} host(s) from ~/.ssh/config", &[&n]));
        }
        if let Some(id) = keep {
            if let Some(i) = self.rows.iter().position(|r| r.profile_id() == Some(id.as_str())) {
                self.selected = Some(i);
            }
        }
        cx.notify();
    }

    /// A profile picked outside the manager (picker, palette, welcome):
    /// SSH runs through the connect card; others open directly.
    pub fn open_profile(&mut self, profile: Profile, split: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let ssh = matches!(profile.kind, ProfileKind::Ssh(_));
        if ssh {
            self.open = true;
            window.focus(&self.focus);
        }
        self.connect_for(profile, OpenRequest::routed(split), cx);
    }

    /// Status-bar numbers for `pane`, when it is a hub-opened SSH link.
    pub fn link_stats(&self, pane: u64) -> Option<LinkStats> {
        let l = self.links.get(&pane)?;
        let n = l.control.negotiated();
        let (rx, tx) = l.control.traffic();
        let state = match &l.flow.state {
            FlowState::Connected { .. } => "live",
            FlowState::Reconnecting { .. } | FlowState::Connecting { .. } => "retry",
            _ => "down",
        };
        Some(LinkStats { rtt_ms: l.rtt_ms, cipher: n.as_ref().map(|n| n.cipher.clone()), kex: n.map(|n| n.kex), rx, tx, state })
    }

    /// Pings live links every few seconds for the latency segment.
    fn ping_links(&mut self, cx: &mut Context<Self>) {
        for (pane, l) in self.links.iter_mut() {
            if l.ping_inflight || !matches!(l.flow.state, FlowState::Connected { .. }) || l.last_ping.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
                continue;
            }
            l.ping_inflight = true;
            l.last_ping = Some(Instant::now());
            let control = l.control.clone();
            let pane = *pane;
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let r = control.ping_async().await;
                let _ = this.update(cx, |hub, cx| {
                    if let Some(l) = hub.links.get_mut(&pane) {
                        l.ping_inflight = false;
                        if let Ok(d) = r {
                            l.rtt_ms = Some(d.as_micros().div_ceil(1000) as u32);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.reset_ime_target();
        if !self.open {
            return;
        }
        self.open = false;
        if let Mode::Connect(card) = &mut self.mode {
            if !matches!(card.flow.state, FlowState::Connected { .. }) {
                card.flow.handle(FlowEvent::Cancel);
                if let Some(tx) = card.hostkey_reply.take() {
                    let _ = tx.send(HostKeyDecision::Reject);
                }
            }
        }
        self.mode = Mode::Browse;
        cx.emit(RemoteEvent::Dismissed);
        cx.notify();
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    // ---- browsing -------------------------------------------------------

    pub fn toggle_group(&mut self, key: &CatalogSection, cx: &mut Context<Self>) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.clone());
        }
        self.refresh_rows();
        cx.notify();
    }

    pub fn toggle_favorite(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut config = self.config.clone();
        let Some(p) = config.profiles.iter_mut().find(|p| p.id == id) else { return };
        p.favorite = !p.favorite;
        let fav = p.favorite;
        let name = p.name.clone();
        if self.persist(config, cx).is_ok() {
            self.flash(if fav { self.translator().tf("★ {} pinned", &[&name]) } else { self.translator().tf("{} unpinned", &[&name]) });
        }
    }

    fn publish_config(&mut self, config: Config, cx: &mut Context<Self>) {
        self.set_config(config.clone(), cx);
        cx.emit(RemoteEvent::ConfigChanged(config));
    }

    /// Pin and import retain their existing session-only fallback.
    fn persist(&mut self, config: Config, cx: &mut Context<Self>) -> Result<(), String> {
        let saved = self.file.save(&config);
        self.publish_config(config, cx);
        match saved {
            Ok(_) => Ok(()),
            Err(e) => {
                let msg = match e {
                    crate::config_file::SaveFailure::Blocked => self.translator().t("Saved for this session only (settings file is read-only)"),
                    crate::config_file::SaveFailure::Changed => self.translator().t("Settings file changed on disk; change kept for this session"),
                    crate::config_file::SaveFailure::Busy => self.translator().t("Settings are being saved elsewhere; try again"),
                    crate::config_file::SaveFailure::UnsupportedEdit => self.translator().t("Unsupported fields would be lost; changes are temporary"),
                    crate::config_file::SaveFailure::Other => self.translator().t("Could not write the settings file"),
                };
                self.flash(msg);
                Err(msg.into())
            }
        }
    }

    fn quick_connect(&mut self, action: QuickOpen<'_>, window: &mut Window, cx: &mut Context<Self>) {
        // The full-size Quick bar can also be clicked while Filter owns an IME mark.
        if !self.open || !matches!(self.mode, Mode::Browse)
            || self.ime_entry_mut().is_some_and(|e| e.composition.active()) {
            return;
        }
        match purrminal_remote::parse_quick(self.quick.text()) {
            Ok(target) => {
                let Some(profile) = action.profile(&target, &purrminal_remote::quick::local_user()) else { return };
                self.quick_error = None;
                self.history.edit(false, |recent| recent.record_quick(self.quick.text()));
                self.connect(profile, window, cx);
            }
            Err(_) if matches!(action, QuickOpen::LineButton(_)) => {}
            Err(e) => {
                self.quick_error = Some(self.translator().quick_error(&e));
                cx.notify();
            }
        }
    }

    pub fn connect_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else { return };
        let Some(p) = self.config.profile(&id).cloned().or_else(|| self.imports.iter().find(|p| p.id == id).cloned()) else { return };
        self.connect(p, window, cx);
    }

    /// SSH goes through the connect card; serial and telnet open directly.
    pub fn connect(&mut self, profile: Profile, _window: &mut Window, cx: &mut Context<Self>) {
        self.connect_for(profile, OpenRequest::default(), cx);
    }

    fn connect_for(&mut self, profile: Profile, request: OpenRequest, cx: &mut Context<Self>) {
        self.reset_ime_target();
        if !matches!(profile.kind, ProfileKind::Ssh(_)) {
            let recent = if matches!(profile.kind, ProfileKind::Serial(_) | ProfileKind::Telnet(_)) {
                Some(DirectRecent { history: self.history.clone(), profile_id: profile.id.clone() })
            } else {
                self.history.edit(true, |recent| recent.record(&profile.id, unix_now(), Outcome::Connected, None));
                None
            };
            self.hide(cx);
            let split = request.split();
            cx.emit(RemoteEvent::Open { profile, split, recent: RefCell::new(recent) });
            return;
        }
        let ProfileKind::Ssh(o) = &profile.kind else { unreachable!() };
        let mut flow = ConnectFlow::new(&o.user, &o.host, connect::can_prompt_password(&profile), ReconnectPolicy::default());
        let now = self.now_ms();
        let mut card = ConnectCard {
            flow: ConnectFlow::new("", "", false, ReconnectPolicy::default()),
            profile,
            attempt: None,
            hostkey_reply: None,
            secret: TextField::default(),
            secrets: Secrets::default(),
            remember: true,
            started: Instant::now(),
            banner: None,
            request,
        };
        for c in flow.handle(FlowEvent::Start { now }) {
            if c == Command::Attempt {
                card.attempt = Some(connect::start(card.profile.clone(), self.config.clone(), self.vault.clone(), card.secrets.clone()));
            }
        }
        card.flow = flow;
        self.mode = Mode::Connect(Box::new(card));
        cx.notify();
    }

    // ---- connect card ---------------------------------------------------

    pub fn answer_host_key(&mut self, accept: bool, save: bool, cx: &mut Context<Self>) {
        let Mode::Connect(card) = &mut self.mode else { return };
        for c in card.flow.handle(FlowEvent::HostKeyDecision { accept, save }) {
            if let Command::AnswerHostKey { accept, save } = c {
                let d = match (accept, save) {
                    (false, _) => HostKeyDecision::Reject,
                    (true, false) => HostKeyDecision::AcceptOnce,
                    (true, true) => HostKeyDecision::AcceptAndSave,
                };
                if let Some(tx) = card.hostkey_reply.take() {
                    let _ = tx.send(d);
                }
            }
        }
        cx.notify();
    }

    pub fn submit_secret(&mut self, cx: &mut Context<Self>) {
        let now = self.now_ms();
        let config = self.config.clone();
        let vault = self.vault.clone();
        let Mode::Connect(card) = &mut self.mode else { return };
        let FlowState::NeedSecret { secret, .. } = card.flow.state.clone() else { return };
        if card.secret.text.is_empty() {
            return;
        }
        match secret {
            Secret::Password { .. } => card.secrets.password = Some(card.secret.text.clone()),
            Secret::Passphrase { key_path } => {
                card.secrets.passphrases.insert(key_path, card.secret.text.clone());
            }
        }
        card.secret.clear();
        for c in card.flow.handle(FlowEvent::SecretSubmitted { now }) {
            if c == Command::Attempt {
                card.attempt = Some(connect::start(card.profile.clone(), config.clone(), vault.clone(), card.secrets.clone()));
            }
        }
        cx.notify();
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) {
        let now = self.now_ms();
        let (config, vault) = (self.config.clone(), self.vault.clone());
        let Mode::Connect(card) = &mut self.mode else { return };
        let ev = if matches!(card.flow.state, FlowState::Cancelled) { FlowEvent::Start { now } } else { FlowEvent::Retry { now } };
        for c in card.flow.handle(ev) {
            if c == Command::Attempt {
                card.started = Instant::now();
                card.attempt = Some(connect::start(card.profile.clone(), config.clone(), vault.clone(), card.secrets.clone()));
            }
        }
        cx.notify();
    }

    pub fn cancel_connect(&mut self, cx: &mut Context<Self>) {
        self.reset_ime_target();
        let routed = matches!(&self.mode, Mode::Connect(c) if c.request.is_routed());
        if let Mode::Connect(card) = &mut self.mode {
            card.flow.handle(FlowEvent::Cancel);
            if let Some(tx) = card.hostkey_reply.take() {
                let _ = tx.send(HostKeyDecision::Reject);
            }
            card.attempt = None;
        }
        self.mode = Mode::Browse;
        self.refresh_rows();
        if routed {
            self.hide(cx);
        }
        cx.notify();
    }

    fn on_connected(&mut self, session: ConnectedSsh, cx: &mut Context<Self>) {
        let Mode::Connect(card) = &mut self.mode else { return };
        let latency = card.started.elapsed().as_millis() as u32;
        // Store a typed password in the vault when it's unlocked and asked to.
        if card.remember {
            if let (Some(pw), ProfileKind::Ssh(o)) = (&card.secrets.password, &card.profile.kind) {
                let mut guard = self.vault.lock().unwrap();
                if let Some(v) = guard.as_mut() {
                    if let Err(e) = purrminal_vault::SecretStore::set_ssh_password(v, &o.user, &o.host, o.port, pw) {
                        log::warn!("vault: {e}");
                    }
                }
            }
        }
        let profile = card.profile.clone();
        let secrets = card.secrets.clone();
        let request = std::mem::take(&mut card.request);
        for e in &session.forward_errors {
            self.toast = Some((self.translator().tf("forward failed: {}", &[&e]), Instant::now()));
        }
        let description = match &profile.kind {
            ProfileKind::Ssh(o) => format!("{}@{}:{}", o.user, o.host, o.port),
            _ => profile.name.clone(),
        };
        let link = PreparedLink { parts: session.parts, description };
        self.history.edit(true, |recent| recent.record(&profile.id, unix_now(), Outcome::Connected, Some(latency)));
        let (split, delivery) = request.complete((link, Binding { control: session.control, secrets }));
        self.open = false;
        self.mode = Mode::Browse;
        cx.emit(RemoteEvent::Connected { profile, delivery, split });
        cx.notify();
    }

    pub fn bind_pane(&mut self, pane: u64, profile: Profile, binding: Binding) {
        let Binding { control, secrets } = binding;
        let mut flow = ConnectFlow::new("", "", false, ReconnectPolicy::default());
        let now = self.now_ms();
        flow.handle(FlowEvent::Start { now });
        flow.handle(FlowEvent::Connected { now });
        self.links.insert(pane, LiveLink { profile, control, flow, attempt: None, secrets,
            respawn: LatestDelivery::new(), rtt_ms: None, ping_inflight: false, last_ping: None });
    }

    pub fn claim_respawn(&mut self, pane: u64, delivery: &RespawnDelivery<(PreparedLink, SshControl)>) -> Option<PreparedLink> {
        let now = self.now_ms();
        let live = self.links.get_mut(&pane)?;
        let (link, control) = live.respawn.claim(delivery)?;
        live.control = control;
        live.flow.handle(FlowEvent::Connected { now });
        let name = live.profile.name.clone();
        self.flash(self.translator().tf("{} reconnected", &[&name]));
        Some(link)
    }

    pub fn unbind_pane(&mut self, pane: u64) {
        self.links.remove(&pane); // drops pending attempts and invalidates unclaimed reconnects
        self.last_traffic.remove(&pane);
    }

    pub fn link(&self, pane: u64) -> Option<&LiveLink> {
        self.links.get(&pane)
    }

    /// The pane's session ended: keep the pane for a reconnect if the
    /// connection dropped (no remote exit status) rather than the user
    /// exiting the shell.
    pub fn should_hold(&mut self, pane: u64, cx: &mut Context<Self>) -> bool {
        let now = self.now_ms();
        let Some(link) = self.links.get_mut(&pane) else { return false };
        if link.control.exit_status().is_some() {
            self.links.remove(&pane);
            return false;
        }
        if matches!(link.flow.state, FlowState::Connected { .. }) {
            link.flow.handle(FlowEvent::Disconnected { now, reason: "connection lost".into() });
            cx.notify();
        }
        link.flow.policy.enabled
    }

    pub fn reconnect_now(&mut self, pane: u64, cx: &mut Context<Self>) {
        let now = self.now_ms();
        self.drive_link(pane, FlowEvent::Retry { now }, cx);
    }

    pub fn stop_reconnect(&mut self, pane: u64, cx: &mut Context<Self>) {
        if let Some(l) = self.links.get_mut(&pane) {
            l.respawn.cancel();
            l.flow.handle(FlowEvent::Cancel);
            l.attempt = None;
        }
        cx.notify();
    }

    fn drive_link(&mut self, pane: u64, ev: FlowEvent, cx: &mut Context<Self>) {
        let (config, vault) = (self.config.clone(), self.vault.clone());
        let Some(l) = self.links.get_mut(&pane) else { return };
        for c in l.flow.handle(ev) {
            if c == Command::Attempt {
                l.respawn.cancel();
                l.attempt = Some(connect::start(l.profile.clone(), config.clone(), vault.clone(), l.secrets.clone()));
            }
        }
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = self.now_ms();
        let mut dirty = false;
        self.ping_links(cx);
        // Traffic counters feed the status bar; repaint when they move.
        for (pane, l) in &self.links {
            let t = l.control.traffic();
            if self.last_traffic.insert(*pane, t) != Some(t) {
                dirty = true;
            }
        }
        if self.toast.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(4)) {
            self.toast = None;
            dirty = true;
        }
        // Connect card: drain the attempt.
        let mut connected = None;
        if let Mode::Connect(card) = &mut self.mode {
            if card.flow.busy() {
                dirty = true; // elapsed readout
            }
            let msgs: Vec<Msg> = card.attempt.as_ref().map(|a| a.rx.try_iter().collect()).unwrap_or_default();
            for m in msgs {
                dirty = true;
                match m {
                    Msg::Step(s) => {
                        card.flow.handle(FlowEvent::Step(s));
                    }
                    Msg::HostKey(view, reply) => {
                        card.hostkey_reply = Some(reply);
                        card.flow.handle(FlowEvent::HostKeyPrompt(view));
                    }
                    Msg::Done(Ok(sess)) => {
                        card.banner = sess.banner.clone();
                        card.attempt = None;
                        connected = Some(sess);
                    }
                    Msg::Done(Err(e)) => {
                        card.attempt = None;
                        let fe = classify(&e);
                        self.history.edit(false, |recent| {
                            recent.record(&card.profile.id, unix_now(), Outcome::Failed(fe.title.clone()), None);
                        });
                        card.flow.handle(FlowEvent::Failed(fe));
                    }
                }
            }
        }
        if let Some(sess) = connected {
            self.on_connected(sess, cx);
        }
        // Links: reconnect loop.
        let panes: Vec<u64> = self.links.keys().copied().collect();
        let mut respawn = vec![];
        for pane in panes {
            let (config, vault) = (self.config.clone(), self.vault.clone());
            let Some(l) = self.links.get_mut(&pane) else { continue };
            if l.flow.busy() {
                dirty = true;
            }
            if matches!(l.flow.state, FlowState::Reconnecting { .. }) {
                for c in l.flow.handle(FlowEvent::Tick { now }) {
                    if c == Command::Attempt {
                        l.respawn.cancel();
                        l.attempt = Some(connect::start(l.profile.clone(), config.clone(), vault.clone(), l.secrets.clone()));
                    }
                }
            }
            let msgs: Vec<Msg> = l.attempt.as_ref().map(|a| a.rx.try_iter().collect()).unwrap_or_default();
            for m in msgs {
                match m {
                    Msg::Step(s) => {
                        l.flow.handle(FlowEvent::Step(s));
                    }
                    // Unattended reconnects never trust a new key.
                    Msg::HostKey(_, reply) => {
                        let _ = reply.send(HostKeyDecision::Reject);
                    }
                    Msg::Done(Ok(sess)) => {
                        l.attempt = None;
                        let link = PreparedLink { parts: sess.parts, description: l.profile.name.clone() };
                        respawn.push((pane, l.profile.clone(), l.respawn.offer((link, sess.control))));
                    }
                    Msg::Done(Err(e)) => {
                        l.attempt = None;
                        l.flow.handle(FlowEvent::Failed(classify(&e)));
                    }
                }
            }
        }
        for (pane, profile, delivery) in respawn {
            cx.emit(RemoteEvent::Respawn { pane, profile, delivery });
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }

    // ---- editor ---------------------------------------------------------

    pub fn edit(&mut self, id: Option<&str>, kind: DraftKind, cx: &mut Context<Self>) {
        self.reset_ime_target();
        let draft = id.and_then(|id| self.config.profile(id)).and_then(Draft::from_profile).unwrap_or_else(|| Draft::new(kind));
        let buffer = FieldInput::draft(Field::Name, draft.text(Field::Name).unwrap_or(""));
        let retry_split = match &self.mode {
            Mode::Connect(card) => card.request.split_for_edit(&card.profile.id, draft.id.as_deref()),
            _ => None,
        };
        self.delete_error = None;
        self.mode = Mode::Edit(Box::new(EditState { draft, field: 0, errors: vec![], save_error: None, retry_split, buffer, serial_picker: None, serial_escape_latched: false }));
        self.short_edit_scroll = ScrollHandle::new();
        self.open = true;
        cx.notify();
    }

    pub fn focus_field(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.serial_picker().is_some() { return; }
        self.reset_ime_target();
        let Mode::Edit(edit) = &mut self.mode else { return };
        edit.serial_escape_latched = false; // Explicit keyboard or pointer field focus.
        edit.sync_buffer();
        let n = edit.draft.fields().len();
        edit.field = index.min(n - 1);
        let f = edit.draft.fields()[edit.field];
        edit.buffer = FieldInput::draft(f, edit.draft.text(f).unwrap_or(""));
        // A short form or Telnet mode selector can be below the fold.
        self.short_edit_scroll.scroll_to_item(edit.field);
        cx.notify();
    }

    pub fn set_draft_kind(&mut self, kind: DraftKind, cx: &mut Context<Self>) {
        if !matches!(&self.mode, Mode::Edit(edit) if edit.draft.id.is_none() && edit.draft.kind != kind) {
            return;
        }
        self.reset_ime_target();
        let Mode::Edit(edit) = &mut self.mode else { return };
        edit.sync_buffer();
        let name = edit.draft.name.clone();
        let mut d = Draft::new(kind);
        d.name = name;
        d.group = edit.draft.group.clone();
        d.tags = edit.draft.tags.clone();
        edit.serial_picker = None;
        edit.draft = d;
        edit.field = 0;
        edit.buffer = FieldInput::draft(Field::Name, &edit.draft.name);
        edit.errors.clear();
        self.short_edit_scroll = ScrollHandle::new();
        cx.notify();
    }

    /// Cycle choice fields without accepting, saving or opening the draft.
    pub fn cycle_field(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.serial_picker().is_some() { return; }
        let config = &self.config;
        let Mode::Edit(edit) = &mut self.mode else { return };
        let f = edit.draft.fields()[edit.field];
        let step = |len: usize, cur: usize| ((cur as i32 + delta).rem_euclid(len as i32)) as usize;
        match f {
            Field::Group => {
                let mut opts = vec![String::new()];
                opts.extend(config.groups.iter().map(|g| g.id.clone()));
                let cur = opts.iter().position(|g| *g == edit.draft.group).unwrap_or(0);
                edit.draft.group = opts[step(opts.len(), cur)].clone();
            }
            Field::Auth => {
                use purrminal_config::SshAuth::*;
                let opts = [None, Some(PublicKey), Some(Agent), Some(Password), Some(KeyboardInteractive)];
                let cur = opts.iter().position(|a| *a == edit.draft.auth).unwrap_or(0);
                edit.draft.auth = opts[step(opts.len(), cur)];
            }
            Field::JumpHost => {
                let mut opts = vec![String::new()];
                opts.extend(jump_candidates(config, edit.draft.id.as_deref()).into_iter().map(|(id, _)| id.to_string()));
                let cur = opts.iter().position(|g| *g == edit.draft.jump_host).unwrap_or(0);
                edit.draft.jump_host = opts[step(opts.len(), cur)].clone();
            }
            field if edit.step_transport_choice(field, delta) => self.short_edit_scroll.scroll_to_item(edit.field),
            Field::Baud => {
                let rate = purrminal_remote::editor::cycle_baud_preset(edit.buffer.text(), delta);
                edit.buffer = FieldInput::plain(&rate.to_string());
                edit.draft.baud = edit.buffer.text().to_owned();
            }
            _ => return,
        }
        edit.errors = edit.draft.validate(config);
        cx.notify();
    }

    pub fn save_draft(&mut self, connect_after: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if self.serial_picker().is_some() { return; }
        // Some backends cancel preedit on click before dispatch (X11),
        // but never save or connect while a mark is still live here.
        if self.ime_entry_mut().is_some_and(|entry| entry.composition.active()) {
            return;
        }
        self.reset_ime_target();
        let Mode::Edit(edit) = &mut self.mode else { return };
        let Some((next, profile)) = edit.save(&self.config, &self.file) else {
            if edit.save_error.is_some() {
                self.toast = None;
            }
            cx.notify();
            return;
        };
        let retry_split = edit.retry_split;
        self.publish_config(next, cx);
        self.mode = Mode::Browse;
        self.query.clear();
        self.refresh_rows();
        if let Some(i) = self.rows.iter().position(|r| r.profile_id() == Some(profile.id.as_str())) {
            self.selected = Some(i);
            self.scroll.scroll_to_item(i);
        }
        self.flash(self.translator().tf("{} saved", &[&profile.name]));
        if connect_after {
            self.connect_for(profile, OpenRequest::from_editor(retry_split), cx);
        }
        cx.notify();
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id() else { return };
        let mut next = self.config.clone();
        let Some(i) = next.profiles.iter().position(|p| p.id == id) else { return };
        let gone = next.profiles.remove(i);
        self.delete_error = self.file.save(&next).err();
        if self.delete_error.is_none() {
            self.publish_config(next, cx);
            self.flash(self.translator().tf("{} deleted", &[&gone.name]));
        } else {
            self.toast = None;
        }
        cx.notify();
    }
}

impl Focusable for RemoteHub {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
