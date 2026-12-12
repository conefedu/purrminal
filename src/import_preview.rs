use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

use purrminal_config::{ConfigError, Severity, import::{
    SerialImportReview, SplitLayoutReason, SplitLayoutReview, TabbySourceError, import_tabby_yaml,
}};

const MAX_BYTES: u64 = 1024 * 1024;
pub const MAX_ROWS: usize = 60;
const MAX_SPLIT_ROWS: usize = 8;

pub struct PreviewRow {
    pub name: String,
    pub kind: &'static str,
    /// None is the built-in ungrouped label, not a user-provided name.
    pub group: Option<String>,
    pub needs_review: bool,
    pub serial_review: Option<SerialImportReview>,
}

impl PreviewRow {
    /// Only fixed translation keys cross into the UI, never raw warnings.
    pub fn serial_review_labels(&self) -> impl Iterator<Item = &'static str> {
        let review = self.serial_review.unwrap_or_default();
        [
            review.baudrate_fell_back.then_some("Check the baud rate before connecting. The default is 115200 with no prompt."),
            review.stream_mode_skipped.then_some("Serial input and output modes are not imported."),
            review.send_newlines_fell_back.then_some("Keyboard → device: newline rule skipped; line endings kept."),
            review.receive_newlines_fell_back.then_some("Device → terminal: newline rule skipped; line endings kept."),
            review.unsupported_framing.then_some("This version cannot open the saved serial framing."),
            (self.serial_review == Some(SerialImportReview::default()))
                .then_some("Review the serial settings before connecting."),
        ].into_iter().flatten()
    }

    pub fn group_label(&self, ungrouped: &str) -> String {
        self.group.as_deref().unwrap_or(ungrouped).to_owned()
    }
}

/// Only display data from the outer profile. Embedded profile IDs, names,
/// commands, directories, connection details, and YAML never reach Settings.
pub struct SplitPreviewRow {
    pub source_row: usize,
    pub name: Option<String>,
    pub reason: SplitLayoutReason,
    pub was_default: bool,
}

impl SplitPreviewRow {
    pub fn reason_label(&self) -> &'static str {
        match self.reason {
            SplitLayoutReason::MissingToken => "The saved layout is missing.",
            SplitLayoutReason::InvalidLayout => "The saved layout structure is invalid.",
            SplitLayoutReason::UnsupportedPane => "This layout includes an unsupported pane type.",
            SplitLayoutReason::UnrepresentableGeometry => "The original pane proportions cannot be preserved.",
            SplitLayoutReason::UnrepresentableDepth => "This layout needs more than eight split levels in Purrminal.",
            SplitLayoutReason::ValidLocalLayout => "Local panes only. Skipped by profile conversion.",
            SplitLayoutReason::ReviewLimit => "This layout exceeds the inspection limit.",
            SplitLayoutReason::LiveState => "This layout includes saved session state.",
        }
    }
}

fn split_preview_rows(reviews: &[SplitLayoutReview]) -> Vec<SplitPreviewRow> {
    let shown = reviews.len().min(MAX_SPLIT_ROWS);
    // Keep the source default visible, even when it falls outside the cap.
    // Nothing here resolves a name to a launch target.
    let later_default = reviews[shown..].iter().find(|row| row.was_default);
    reviews[..shown - usize::from(later_default.is_some())].iter()
        .chain(later_default)
        .map(|row| SplitPreviewRow {
            source_row: row.source_row,
            name: crate::profile_preview_model::clean_label(&row.name, None),
            reason: row.reason,
            was_default: row.was_default,
        }).collect()
}

/// Display-only records. Connection options and raw diagnostics are not
/// retained by Settings and cannot be applied or used to open a session.
pub struct ImportPreview {
    pub rows: Vec<PreviewRow>,
    pub split_rows: Vec<SplitPreviewRow>,
    pub split_total: usize,
    pub total: usize,
    pub skipped: usize,
    pub generated_shell_note: Option<&'static str>,
    pub warnings: usize,
    pub errors: usize,
}

/// Keep only app-owned categories and a 1-based rule ordinal. Never store a
/// source option value, raw error message, field path or profile identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SshIssue {
    ProxyCommand, ProxyHost, ProxyPort, JumpHost, Transport, Forwards,
    Rule { number: usize, field: ForwardField },
    OtherRoute, Auth, PrivateKeys, Username,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForwardField { Kind, Host, Port, TargetAddress, TargetPort }

impl SshIssue {
    fn route(field: &str) -> Self {
        match field {
            "proxyCommand" => Self::ProxyCommand,
            "httpProxyHost" | "socksProxyHost" => Self::ProxyHost,
            "httpProxyPort" | "socksProxyPort" => Self::ProxyPort,
            "jumpHost" => Self::JumpHost,
            "transport" => Self::Transport,
            "forwardedPorts" => Self::Forwards,
            _ => {
                // Config uses zero-based indices in field paths. Accept only
                // the converter's shape; unknown future fields stay private.
                let Some((index, key)) = field.strip_prefix("forwardedPorts[")
                    .and_then(|rest| rest.split_once("].")) else { return Self::OtherRoute };
                let Some(number) = index.parse::<usize>().ok().and_then(|n| n.checked_add(1))
                    else { return Self::OtherRoute };
                let field = match key {
                    "type" => ForwardField::Kind,
                    "host" => ForwardField::Host,
                    "port" => ForwardField::Port,
                    "targetAddress" => ForwardField::TargetAddress,
                    "targetPort" => ForwardField::TargetPort,
                    _ => return Self::OtherRoute,
                };
                Self::Rule { number, field }
            }
        }
    }
}

/// Effective local launch fields may come from the row or its defaults.
/// Preserve the field category, not a program, path, argument or env entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalIssue {
    Command,
    Arguments,
    WorkingDirectory,
    Environment,
    Other,
}

impl LocalIssue {
    fn option(field: &str) -> Self {
        match field {
            "command" => Self::Command,
            "args" => Self::Arguments,
            "cwd" => Self::WorkingDirectory,
            "env" => Self::Environment,
            _ => Self::Other,
        }
    }
}

/// Only display-safe facts cross from the reader to the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    Unreadable,
    NotRegularFile,
    TooLarge,
    NotUtf8,
    ExpectedMapping,
    TabbySource(TabbySourceError),
    DuplicateId { first: usize, second: usize },
    Local { row: usize, issue: LocalIssue },
    Ssh { row: usize, issue: SshIssue },
    InvalidYaml,
}

pub(crate) fn read_preview(path: &Path) -> Result<ImportPreview, ReadError> {
    let metadata = fs::metadata(path).map_err(|_| ReadError::Unreadable)?;
    if !metadata.is_file() {
        return Err(ReadError::NotRegularFile);
    }
    if metadata.len() > MAX_BYTES {
        return Err(ReadError::TooLarge);
    }
    let mut data = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(|_| ReadError::Unreadable)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(ReadError::TooLarge);
    }
    let text = std::str::from_utf8(&data).map_err(|_| ReadError::NotUtf8)?;
    let report = import_tabby_yaml(text).map_err(|error| match error {
        ConfigError::TabbyYamlMustBeMapping => ReadError::ExpectedMapping,
        ConfigError::TabbySource(reason) => ReadError::TabbySource(reason),
        ConfigError::DuplicateImportedProfileId { first, second, .. } => ReadError::DuplicateId { first, second },
        ConfigError::InvalidLocalOption { row, field, .. } => ReadError::Local { row, issue: LocalIssue::option(field) },
        ConfigError::InvalidSshRouteOption { row, field, .. } => ReadError::Ssh { row, issue: SshIssue::route(&field) },
        ConfigError::InvalidSshAuthOption { row, field, .. } => ReadError::Ssh {
            row, issue: match field {
                "user" => SshIssue::Username,
                "privateKeys" => SshIssue::PrivateKeys,
                _ => SshIssue::Auth,
            },
        },
        _ => ReadError::InvalidYaml,
    })?;
    let issues = report.config.validate();
    let rows = report.source_profile_rows();
    let total = rows.clone().count();
    let rows = rows
        .take(MAX_ROWS)
        .map(|(idx, p)| {
            let group = p.group.as_deref()
                .and_then(|id| report.config.groups.iter().find(|g| g.id == id))
                .map(|g| label(&g.name));
            let prefix = format!("profiles[{idx}].");
            PreviewRow {
                name: label(&p.name),
                kind: p.type_name(),
                serial_review: report.serial_reviews.get(&p.id).copied(),
                group,
                needs_review: issues.iter().any(|issue| {
                    issue.severity == Severity::Error && issue.path.starts_with(&prefix)
                }),
            }
        })
        .collect();
    Ok(ImportPreview {
        rows,
        split_rows: split_preview_rows(&report.split_layout_reviews),
        split_total: report.split_layout_reviews.len(),
        total,
        skipped: report.skipped_profiles.len(),
        generated_shell_note: generated_shell_note(report.fallback_added.as_deref(), report.config.default_profile.as_deref()),
        warnings: report.warnings.len()
            + issues.iter().filter(|x| x.severity == Severity::Warning).count(),
        errors: issues.iter().filter(|x| x.severity == Severity::Error).count(),
    })
}

/// The source can already own the stock ID. Only the converter knows which
/// shell it added; neither that ID nor a profile name is a display label here.
fn generated_shell_note(added: Option<&str>, default: Option<&str>) -> Option<&'static str> {
    let added = added?;
    Some(if Some(added) == default {
        "Conversion adds a local shell as the default. It is not counted as a source profile."
    } else {
        "Conversion keeps the selected default and adds a local shell. The added shell is not counted as a source profile."
    })
}

fn label(text: &str) -> String {
    // Only a missing group is ungrouped; a present but blank label stays blank.
    crate::profile_preview_model::clean_label(text, None).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_only_source_profiles_and_display_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.yaml");
        let fixture = b"groups: [{id: labs, name: Labs}]\nprofiles:\n  - {id: good, type: ssh, name: Demo, group: labs, options: {host: demo.invalid, password: SECRET_FIXTURE}}\n  - {id: bad, type: ssh, name: Needs host}\n  - {id: other, type: unsupported}\n";
        fs::write(&path, fixture).unwrap();
        let proof = read_preview(&path).unwrap();
        assert_eq!(proof.total, 2);
        assert_eq!(proof.skipped, 1);
        assert!(proof.errors > 0 && proof.warnings > 0);
        assert_eq!((&proof.rows[0].name[..], proof.rows[0].kind, proof.rows[0].group.as_deref()), ("Demo", "ssh", Some("Labs")));
        assert!(!proof.rows[0].needs_review && proof.rows[1].needs_review);
        assert_eq!(fs::read(path).unwrap(), fixture);
    }

    #[test]
    fn generated_shell_notice_distinguishes_the_default_without_counting_a_source_row() {
        use crate::i18n::Locale;
        let default = Some(("Conversion adds a local shell as the default. It is not counted as a source profile.",
            "转换时会添加一个本地 shell 作为默认配置。它不计入源配置数量。"));
        let additional = Some(("Conversion keeps the selected default and adds a local shell. The added shell is not counted as a source profile.",
            "转换时会保留选中的默认配置，并添加一个本地 shell。新增的 shell 不计入源配置数量。"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fallback.yaml");
        for (source, total, expected) in [
            ("{}", 0, default),
            ("terminal: {profile: PRIVATE_ID}\nprofiles: [{id: PRIVATE_ID, type: ssh, name: Private, options: {host: demo.invalid}}]", 1, additional),
            ("terminal: {profile: 'local:default'}\nprofiles: [{id: 'local:default', type: local, name: 'Default shell'}]", 1, None),
            // Same source name and stock ID, but no selected default: the importer adds a distinct shell.
            ("profiles: [{id: 'local:default', type: local, name: 'Default shell'}]", 1, default),
        ] {
            fs::write(&path, source).unwrap();
            let p = read_preview(&path).unwrap();
            assert_eq!((p.total, p.rows.len()), (total, total));
            assert_eq!(p.generated_shell_note.map(|key| (Locale::English.text(key), Locale::SimplifiedChinese.text(key))), expected);
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[test]
    fn ordinary_labels_share_split_display_rules_without_changing_source_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("labels.yaml");
        let source = r#"groups:
  - {id: servers, name: "  سرو\u202Eر\u202C\u200Cها  "}
  - {id: blank, name: "\u2067 \n\t \u2069"}
profiles:
  - {type: local, id: a, name: "  מ\u202Eש\u202Cרד  א\u2028ב\nג\t\u061C  ", group: servers}
  - {type: split-layout, name: "  מ\u202Eש\u202Cרד  א\u2028ב\nג\t\u061C  "}
  - {type: local, id: b, name: Blank group, group: blank}
  - {type: local, id: c, name: No group}
"#;
        fs::write(&path, source).unwrap();
        let preview = read_preview(&path).unwrap();
        assert_eq!(preview.rows[0].name, "משרד  אבג");
        assert_eq!(preview.split_rows[0].name.as_deref(), Some(preview.rows[0].name.as_str()));
        // Keep Persian's join control and ordinary RTL letters, not directional overrides.
        assert_eq!(preview.rows[0].group.as_deref(), Some("سرور\u{200c}ها"));
        assert_eq!(preview.rows[1].group.as_deref(), Some(""));
        assert_eq!(preview.rows[2].group, None);
        assert_eq!(preview.rows[1].group_label("未分组"), "");
        assert_eq!(preview.rows[2].group_label("未分组"), "未分组");
        let imported = import_tabby_yaml(source).unwrap().config;
        assert_eq!(imported.profile("a").unwrap().name, "  מ\u{202e}ש\u{202c}רד  א\u{2028}ב\nג\t\u{061c}  ");
        assert_eq!(imported.groups.iter().find(|g| g.id == "servers").unwrap().name, "  سرو\u{202e}ر\u{202c}\u{200c}ها  ");
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    #[test]
    fn ordinary_labels_show_an_ellipsis_only_when_visible_text_exceeds_the_split_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("length.yaml");
        let prefix = "界".repeat(47);
        let exact = format!("{prefix}🦊");
        let long = format!("{exact}終");
        // Invisible markers can surround enough whitespace to fill the entire label budget.
        let padding = format!("\\u2067{}\\n\\u2069", " ".repeat(80));
        let source = format!(r#"groups:
  - {{id: edge, name: "{padding}{exact}{padding}"}}
  - {{id: long, name: "{long}"}}
  - {{id: blank, name: "{padding}"}}
profiles:
  - {{type: local, id: a, name: "{padding}{exact}{padding}", group: edge}}
  - {{type: local, id: b, name: "{long}", group: long}}
  - {{type: local, id: c, name: Blank group, group: blank}}
  - {{type: split-layout, name: "{long}"}}
  - {{type: split-layout, name: "{padding}"}}
"#);
        fs::write(&path, &source).unwrap();
        let preview = read_preview(&path).unwrap();
        assert_eq!(preview.rows[0].name, exact);
        assert_eq!(preview.rows[0].group.as_deref(), Some(exact.as_str()));
        let shortened = format!("{prefix}…");
        assert_eq!(preview.rows[1].name, shortened);
        assert_eq!(preview.rows[1].group.as_deref(), Some(shortened.as_str()));
        assert_eq!(preview.rows[2].group.as_deref(), Some(""));
        assert_eq!(preview.split_rows[0].name.as_deref(), Some(shortened.as_str()));
        assert_eq!(preview.split_rows[1].name, None);
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    #[test]
    fn skipped_split_diagnostics_exclude_private_fields_and_do_not_count_as_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layouts.yaml");
        let source = r#"terminal: {profile: "PRIVATE_ID"}
profiles:
  - {type: local, id: local:desk, name: Same}
  - {type: split-layout, id: PRIVATE_ID, name: "S\u202Ea\u2067m\u2028e", options: {recoveryToken: "PRIVATE_TOKEN"}}
  - {type: split-layout, name: Same, options: {cwd: PRIVATE_CWD, command: PRIVATE_COMMAND}}
  - {type: split-layout, name: "\u200E \u2067"}
  - {type: split-layout, name: المكتب}
  - {type: split-layout, id: PRIVATE_UNNAMED}
"#;
        fs::write(&path, source).unwrap();
        let p = read_preview(&path).unwrap();
        assert_eq!((p.total, p.rows.len(), p.skipped, p.split_total), (1, 1, 5, 5));
        assert_eq!(p.rows[0].name, "Same");
        let shown: Vec<_> = p.split_rows.iter().map(|r| (r.source_row, r.name.as_deref(), r.was_default)).collect();
        assert_eq!(shown, [
            (2, Some("Same"), true), (3, Some("Same"), false), (4, None, false),
            (5, Some("المكتب"), false), (6, None, false),
        ]);
        assert_eq!(p.split_rows[0].reason, SplitLayoutReason::InvalidLayout);
        assert_eq!(p.split_rows[1].reason, SplitLayoutReason::MissingToken);
        for row in &p.split_rows {
            assert!(!row.reason_label().contains("PRIVATE_"));
        }
        assert_eq!(fs::read(path).unwrap(), source.as_bytes());
    }

    #[test]
    fn split_preview_caps_rows_but_keeps_the_late_default_and_full_counts() {
        use crate::i18n::Locale;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capped-splits.yaml");
        let total = MAX_SPLIT_ROWS + 3;
        let mut text = format!("terminal: {{profile: layout{total}}}\nprofiles:\n");
        for i in 1..=total {
            text.push_str(&format!("  - {{type: split-layout, id: layout{i}, name: Same}}\n"));
        }
        fs::write(&path, &text).unwrap();
        let p = read_preview(&path).unwrap();
        assert_eq!((p.total, p.rows.len(), p.skipped, p.split_total), (0, 0, total, total));
        let ordinals: Vec<_> = p.split_rows.iter().map(|r| r.source_row).collect();
        assert_eq!(ordinals, (1..MAX_SPLIT_ROWS).chain([total]).collect::<Vec<_>>());
        assert!(p.split_rows.last().unwrap().was_default);
        assert_eq!(Locale::English.yaml_split_cap(8, 11).as_deref(), Some("Showing 8 of 11 skipped layouts."));
        assert_eq!(Locale::SimplifiedChinese.yaml_split_cap(8, 11).as_deref(), Some("已跳过 11 个布局，此处显示 8 个。"));
        assert_eq!(Locale::English.yaml_split_cap(8, 8), None);
        assert_eq!(fs::read(path).unwrap(), text.as_bytes());
    }

    #[test]
    fn split_preview_uses_fixed_localized_reasons_and_truncates_literal_names() {
        use crate::i18n::Locale;
        use SplitLayoutReason::*;
        for (reason, zh) in [
            (MissingToken, "缺少保存的分屏结构。"),
            (InvalidLayout, "保存的分屏结构无效。"),
            (UnsupportedPane, "布局中有不支持的分屏类型。"),
            (UnrepresentableGeometry, "无法保留原有的分屏比例。"),
            (ValidLocalLayout, "仅含本地分屏；普通配置转换会跳过此布局。"),
            (ReviewLimit, "布局超出检查上限。"),
            (UnrepresentableDepth, "此布局在 Purrminal 中需要超过八级分屏。"),
            (LiveState, "布局中包含已保存的会话状态。"),
        ] {
            let records = [SplitLayoutReview { source_row: 1, name: "终".repeat(64), reason, was_default: false }];
            let rows = split_preview_rows(&records);
            let row = &rows[0];
            assert!(row.name.as_deref().unwrap().ends_with('…'));
            assert!(row.name.as_deref().unwrap().chars().count() < 64);
            assert_eq!(Locale::SimplifiedChinese.text(row.reason_label()), zh);
        }
    }

    #[test]
    fn serial_reviews_follow_imported_identity_and_never_expose_option_values() {
        use crate::i18n::Locale;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.yaml");
        let source = r#"version: 8
profileDefaults:
  serial:
    options: {port: PRIVATE_DEVICE, baudrate: 9600, inputNewlines: PRIVATE_SEND_RULE}
profiles:
  - {type: unsupported, name: Hidden}
  - {type: serial, name: Same}
  - {type: serial, id: "serial:imported:1", name: Same, options: {inputNewlines: null, outputNewlines: PRIVATE_RULE}}
  - {type: serial, name: Frame, options: {stopbits: 1.5, parity: mark}}
  - {type: serial, name: Healthy, options: {inputNewlines: strip, outputNewlines: implicit_lf}}
  - {type: serial, name: Prompt, options: {inputNewlines: null, baudrate: null}}
"#;
        fs::write(&path, source).unwrap();
        let p = read_preview(&path).unwrap();
        // One skipped type, two directional warnings, three warnings for the
        // framing row (including its inherited send rule), and a baud warning.
        assert_eq!((p.total, p.skipped, p.warnings, p.errors), (5, 1, 7, 0));
        let named: Vec<_> = p.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(named, ["Same", "Same", "Frame", "Healthy", "Prompt"]);
        for (idx, expected) in [
            vec!["键盘 → 设备：未转换换行规则，将保留原换行。"],
            vec!["设备 → 终端：未转换换行规则，将保留原换行。"],
            vec!["键盘 → 设备：未转换换行规则，将保留原换行。", "当前版本不支持此串口帧格式，无法打开连接。"],
            vec![],
            vec!["连接时不会询问波特率，请提前核对默认值 115200。"],
        ].into_iter().enumerate() {
            let row = &p.rows[idx];
            let safe: Vec<_> = row.serial_review_labels().collect();
            assert!(safe.iter().all(|key| !key.contains("PRIVATE_")));
            assert_eq!(safe.iter().map(|key| Locale::SimplifiedChinese.text(key)).collect::<Vec<_>>(), expected);
            assert!(!row.needs_review);
        }
        assert_eq!(fs::read(path).unwrap(), source.as_bytes());
    }

    #[test]
    fn serial_preview_distinguishes_baud_fallback_from_explicit_115200_and_groups_skipped_modes() {
        use crate::i18n::Locale;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("serial.yaml");
        let source = r#"version: 8
profileDefaults:
  serial:
    options: {port: PRIVATE_DEVICE, inputMode: readline-hex}
groups:
  - id: lab
    defaults:
      serial:
        options: {baudrate: 115200, inputMode: null}
profiles:
  - {type: serial, name: Both, options: {outputMode: PRIVATE_MODE, inputNewlines: PRIVATE_RULE}}
  - {type: serial, name: Explicit, group: lab}
  - {type: serial, name: Invalid, group: lab, options: {baudrate: PRIVATE_VALUE}}
  - {type: serial, name: Output, group: lab, options: {outputMode: hex}}
  - {type: serial, name: Other, group: lab, options: {xany: true}}
"#;
        fs::write(&path, source).unwrap();
        let p = read_preview(&path).unwrap();
        assert_eq!((p.rows.len(), p.warnings, p.errors), (5, 7, 0));
        let labels = |i: usize| p.rows[i].serial_review_labels().collect::<Vec<_>>();
        let baud = "Check the baud rate before connecting. The default is 115200 with no prompt.";
        let modes = "Serial input and output modes are not imported.";
        assert_eq!(purrminal_config::SerialOptions::default().baudrate, 115_200);
        assert_eq!(labels(0), [baud, modes, "Keyboard → device: newline rule skipped; line endings kept."]);
        assert!(labels(1).is_empty());
        assert_eq!(labels(2), [baud]);
        assert_eq!(labels(3), [modes]);
        assert_eq!(labels(4), ["Review the serial settings before connecting."]);
        assert_eq!(Locale::SimplifiedChinese.text(modes), "不导入串口输入和输出模式。");
        assert_eq!(fs::read(path).unwrap(), source.as_bytes());
    }

    #[test]
    fn hidden_serial_notices_count_once_without_leaking_to_visible_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capped.yaml");
        let mut text = String::from("profiles:\n");
        for i in 0..MAX_ROWS {
            text.push_str(&format!("  - {{type: local, name: Row{i}}}\n"));
        }
        text.push_str("  - {type: serial, options: {port: PRIVATE_DEVICE, baudrate: 9600, inputNewlines: PRIVATE_RULE}}\n");
        fs::write(&path, text).unwrap();
        let p = read_preview(&path).unwrap();
        assert_eq!((p.total, p.rows.len(), p.warnings), (MAX_ROWS + 1, MAX_ROWS, 1));
        assert!(p.rows.iter().all(|r| r.serial_review_labels().next().is_none()));
    }

    #[test]
    fn preview_localizes_missing_groups_without_changing_any_named_group() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("groups.yaml");
        let fixture = r#"
groups:
  - {id: real-en, name: Ungrouped}
  - {id: real-zh, name: 未分组}
  - {id: real-empty, name: ""}
profiles:
  - {id: local:en-label, type: local, name: Real English, group: real-en}
  - {id: local:none, type: local, name: No source group}
  - {id: local:zh-label, type: local, name: Real Chinese, group: real-zh}
  - {id: local:empty-label, type: local, name: Real empty label, group: real-empty}
  - {id: local:legacy-label, type: local, name: Legacy group, group: Legacy Ungrouped}
"#;
        fs::write(&path, fixture).unwrap();

        let preview = read_preview(&path).unwrap();
        assert_eq!(preview.total, 5);
        let actual: Vec<_> = preview.rows.iter()
            .map(|row| (row.name.as_str(), row.group.as_deref()))
            .collect();
        assert_eq!(actual, [
            ("Real English", Some("Ungrouped")),
            ("No source group", None),
            ("Real Chinese", Some("未分组")),
            ("Real empty label", Some("")),
            ("Legacy group", Some("Legacy Ungrouped")),
        ]);

        for (locale, expected) in [
            (Locale::English, ["Ungrouped", "Ungrouped", "未分组", "", "Legacy Ungrouped"]),
            (Locale::SimplifiedChinese, ["Ungrouped", "未分组", "未分组", "", "Legacy Ungrouped"]),
        ] {
            let fallback = locale.text("Ungrouped");
            let rendered: Vec<_> = preview.rows.iter().map(|r| r.group_label(fallback)).collect();
            assert_eq!(rendered.iter().map(String::as_str).collect::<Vec<_>>(), expected);
        }
        assert_eq!(fs::read(path).unwrap().as_slice(), fixture.as_bytes());
    }

    #[test]
    fn summary_counts_validation_beyond_the_display_cap() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.yaml");
        let source_row = |id: &str| format!("  - {{id: local:{id}, type: local, name: Visible {id}}}\n");
        let sixty = format!("profiles:\n{}", (1..=60).map(|i| source_row(&i.to_string())).collect::<String>());
        // The hidden row is convertible but has a validation warning (name) and error (host).
        let capped = format!("{sixty}  - {{id: ssh:hidden, type: ssh, name: '', options: {{host: '', user: operator, port: 22}}}}\n  - {{id: dropped, type: unsupported}}\n");

        for (yaml, expected) in [
            ("profiles: []".into(), (0, 0, 0, 0, 0)),
            (format!("profiles:\n{}", source_row("default")), (1, 1, 0, 0, 0)),
            (sixty, (60, 60, 0, 0, 0)),
            (capped, (61, 60, 1, 2, 1)),
        ] {
            fs::write(&path, &yaml).unwrap();
            let p = read_preview(&path).unwrap();
            assert_eq!((p.total, p.rows.len(), p.skipped, p.warnings, p.errors), expected);
            assert!(p.rows.iter().all(|row| row.name.starts_with("Visible ") && !row.needs_review));
            let en = Locale::English;
            let zh = Locale::SimplifiedChinese;
            let en_cap = en.yaml_preview_cap(p.rows.len(), p.total);
            let zh_cap = zh.yaml_preview_cap(p.rows.len(), p.total);
            if p.total == 61 {
                assert_eq!(en_cap.as_deref(), Some("Showing 60 of 61 profiles. Counts include rows not shown."));
                assert_eq!(zh_cap.as_deref(), Some("显示前 60 项，共 61 项。统计包含未显示的项目。"));
                assert_eq!(en.yaml_preview_counts(p.total, p.skipped, p.warnings, p.errors),
                    ["61 profiles", "1 skipped", "2 warnings", "1 error"]);
                assert_eq!(zh.yaml_preview_counts(p.total, p.skipped, p.warnings, p.errors),
                    ["61 项配置", "跳过 1 项", "2 条警告", "1 条错误"]);
            } else {
                assert_eq!((en_cap, zh_cap), (None, None));
            }
            assert_eq!(fs::read(&path).unwrap().as_slice(), yaml.as_bytes());
        }
        assert_eq!(Locale::English.yaml_preview_counts(1, 0, 1, 0),
            ["1 profile", "0 skipped", "1 warning", "0 errors"]);
    }

    #[test]
    fn preview_failures_localize_without_exposing_source_values() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PRIVATE_FILE.yaml");
        let cases: [(&Path, Option<&[u8]>, ReadError, &str, &str); 9] = [
            (&path, None, ReadError::Unreadable,
                "Could not read the selected file.", "无法读取所选文件。"),
            (dir.path(), None, ReadError::NotRegularFile,
                "Select a regular YAML file.", "请选择普通 YAML 文件。"),
            (&path, Some(b"\xff"), ReadError::NotUtf8,
                "The selected file is not UTF-8.", "所选文件不是 UTF-8 编码。"),
            (&path, Some(b"- PRIVATE_CONTENT"), ReadError::ExpectedMapping,
                "Expected a Tabby YAML configuration, not a list or value.",
                "Tabby YAML 的顶层应为键值结构，不能是列表或单个值。"),
            (&path, Some(b"PRIVATE_CONTENT: ["), ReadError::InvalidYaml,
                "Could not parse the selected file as Tabby YAML.", "无法将所选文件解析为 Tabby YAML。"),
            (&path, Some(b"encrypted: true\nvault: PRIVATE_CONTENT"), ReadError::TabbySource(TabbySourceError::Encrypted),
                "This configuration is encrypted. Select a separate unencrypted copy with only the settings you want to import.",
                "这份配置已加密。请选择单独的未加密副本，只保留你要导入的设置。"),
            (&path, Some(b"encrypted: PRIVATE_CONTENT"), ReadError::TabbySource(TabbySourceError::InvalidEncryptionFlag),
                "The top-level encrypted flag must be true, false, or null.",
                "顶层 encrypted 字段必须为 true、false 或 null。"),
            (&path, Some(b"<<: {encrypted: true, vault: PRIVATE_CONTENT}"), ReadError::TabbySource(TabbySourceError::RootMerge),
                "Expand top-level YAML merge keys in a separate copy, then select it.",
                "请在单独的副本中展开顶层 YAML 合并键，再选择该副本。"),
            (&path, Some(b"profiles: [{id: local:unique, type: local}, {id: PRIVATE_ID, type: local}, {id: skipped, type: unsupported}, {id: PRIVATE_ID, type: local}]"),
                ReadError::DuplicateId { first: 2, second: 4 },
                "Duplicate profile ID in source rows 2 and 4.", "源文件中第 2 项和第 4 项配置的 ID 重复。"),
        ];
        for (path, payload, expected, en, zh) in cases {
            if let Some(payload) = payload {
                fs::write(path, payload).unwrap();
            }
            let actual = read_preview(path).err().unwrap();
            assert_eq!(actual, expected);
            assert_eq!(Locale::English.yaml_preview_error(actual), en);
            assert_eq!(Locale::SimplifiedChinese.yaml_preview_error(actual), zh);
        }
        fs::write(&path, "version: 1").unwrap();
        assert_eq!(read_preview(&path).unwrap().total, 0);
    }

    #[test]
    fn color_scheme_preview_localizes_field_and_source_position_without_values() {
        use crate::i18n::Locale;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PRIVATE_FILE.yaml");
        for (source, en_location, zh_location, en_hint, zh_hint) in [
            ("terminal: {customColorSchemes: PRIVATE_VALUE}", "terminal.customColorSchemes", "terminal.customColorSchemes", "list of color schemes", "配色方案列表"),
            ("terminal: {customColorSchemes: [{name: Dracula}, {name: PRIVATE_VALUE, colors: []}]}", "terminal.customColorSchemes entry 2", "terminal.customColorSchemes 第 2 项", "16 ANSI colors", "16 个 ANSI 颜色"),
            ("terminal: {colorScheme: PRIVATE_VALUE}", "terminal.colorScheme", "terminal.colorScheme", "mapping", "键值"),
            ("terminal: {lightColorScheme: {name: PRIVATE_UNKNOWN}}", "terminal.lightColorScheme", "terminal.lightColorScheme", "full palette", "完整配色方案"),
            ("profiles: [{type: unsupported}, {type: local, name: PRIVATE_PROFILE, terminalColorScheme: {name: [PRIVATE_VALUE]}}]", "Source profile 2, terminalColorScheme", "源配置列表第 2 项的 terminalColorScheme", "nonempty", "非空"),
        ] {
            fs::write(&path, source).unwrap();
            let error = read_preview(&path).err().expect("invalid palette must not yield a preview");
            let en = Locale::English.yaml_preview_error(error);
            let zh = Locale::SimplifiedChinese.yaml_preview_error(error);
            assert!(en.contains(en_location) && en.contains(en_hint), "{en}");
            assert!(zh.contains(zh_location) && zh.contains(zh_hint), "{zh}");
            assert!(!format!("{en} {zh}").contains("PRIVATE"));
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
        let future = ReadError::TabbySource(TabbySourceError::ColorSchemeRow {
            field: "PRIVATE_FUTURE_FIELD", row: 5, reason: "PRIVATE_FUTURE_DIAGNOSTIC",
        });
        assert_eq!(Locale::English.yaml_preview_error(future), "Color scheme: Review this color scheme in a copy of the file.");
        assert_eq!(Locale::SimplifiedChinese.yaml_preview_error(future), "配色方案：请在文件副本中核对此配色方案。");
    }

    #[test]
    fn local_preview_identifies_direct_and_inherited_launch_errors_without_source_values() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PRIVATE_FILE.yaml");
        for (field, invalid, en_shape, zh_shape) in [
            ("command", "[PRIVATE_COMMAND]", "executable", "可执行"),
            ("args", "[ok, {PRIVATE_ARG: true}]", "one item per argument", "每个参数"),
            ("cwd", "{PRIVATE_PATH: false}", "directory", "目录"),
            ("env", "{PRIVATE_KEY: [PRIVATE_VALUE]}", "names and values", "名称和值"),
        ] {
            let bad = format!("{{{field}: {invalid}}}");
            // A failure in an inherited option identifies the affected
            // source row, not the row of the defaults or the visible index.
            for (global, group, options) in [
                (bad.as_str(), "{}", "{}"),
                ("{}", bad.as_str(), "{}"),
                ("{}", "{}", bad.as_str()),
            ] {
                let source = format!("version: 8\nprofileDefaults: {{local: {{options: {global}}}}}\ngroups: [{{id: lab, defaults: {{local: {{options: {group}}}}}}}]\nprofiles:\n  - {{type: unsupported}}\n  - {{type: local, name: PRIVATE_NAME, group: lab, options: {options}}}\n");
                fs::write(&path, &source).unwrap();
                let error = read_preview(&path).err().expect("malformed options cannot yield a partial preview");
                let en = Locale::English.yaml_preview_error(error);
                let zh = Locale::SimplifiedChinese.yaml_preview_error(error);
                assert!(en.contains("Source profile 2 (local)") && en.contains(field) && en.contains(en_shape), "{en}");
                assert!(zh.contains("源配置列表第 2 项（本地）") && zh.contains(field) && zh.contains(zh_shape), "{zh}");
                assert!(en.contains("defaults") && zh.contains("默认值"));
                assert!(!format!("{en} {zh} {error:?}").contains("PRIVATE_"));
                assert_eq!(fs::read_to_string(&path).unwrap(), source);
            }
        }
    }

    #[test]
    fn local_preview_uses_effective_values_and_distinguishes_a_parse_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.yaml");
        // A raw YAML syntax error is not an actionable launch-field error.
        fs::write(&path, "profiles: [").unwrap();
        assert_eq!(read_preview(&path).err(), Some(ReadError::InvalidYaml));
        // The corrected row masks a malformed inherited option. Do not scan
        // raw YAML for bad shapes or block a successfully converted preview.
        let corrected = "profileDefaults: {local: {options: {args: [{bad: default}]}}}\nprofiles: [{type: local, name: Fixed, options: {args: ['two words']}}]";
        fs::write(&path, corrected).unwrap();
        let preview = read_preview(&path).unwrap();
        assert_eq!(preview.total, 1);
        assert_eq!(preview.rows[0].name, "Fixed");
        assert_eq!(fs::read_to_string(&path).unwrap(), corrected);
    }

    #[test]
    fn unknown_local_launch_field_cannot_become_display_text() {
        use crate::i18n::Locale;
        let issue = LocalIssue::option("PRIVATE_FUTURE_FIELD");
        assert_eq!(issue, LocalIssue::Other);
        let error = ReadError::Local { row: 3, issue };
        let en = Locale::English.yaml_preview_error(error);
        let zh = Locale::SimplifiedChinese.yaml_preview_error(error);
        assert!(en.contains("local shell launch options") && zh.contains("启动选项"));
        assert!(!format!("{en} {zh} {error:?}").contains("PRIVATE_"));
    }

    #[test]
    fn ssh_preview_identifies_the_source_profile_without_showing_route_values() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PRIVATE_FILE.yaml");
        // The skipped profile still occupies the first source row. A later
        // valid-looking profile must not produce a partial preview on error.
        for (route, en_part, zh_part) in [
            ("proxyCommand: PRIVATE_COMMAND", "proxyCommand", "代理命令"),
            ("httpProxyPort: 65536", "1–65535", "1–65535"),
            ("socksProxyHost: [PRIVATE_ENDPOINT]", "proxy host", "代理主机"),
            ("jumpHost: [PRIVATE_HOP]", "jump host", "跳板"),
            ("forwardedPorts: {rule: PRIVATE_RULE}", "forwardedPorts", "forwardedPorts"),
            ("forwardedPorts: [{type: Dynamic, port: 0}, {type: Local, targetAddress: PRIVATE_TARGET, targetPort: 65536}]", "forwarding rule 2", "第 2 条转发规则"),
        ] {
            let source = format!("version: 8\nprofileDefaults: {{ssh: {{options: {{{route}}}}}}}\nprofiles:\n  - {{type: unsupported}}\n  - {{type: ssh, name: PRIVATE_NAME, options: {{host: PRIVATE_HOST, password: PRIVATE_PASSWORD}}}}\n  - {{type: local}}\n");
            fs::write(&path, &source).unwrap();
            let error = read_preview(&path).err().expect("invalid route must not return any rows");
            let en = Locale::English.yaml_preview_error(error);
            let zh = Locale::SimplifiedChinese.yaml_preview_error(error);
            assert!(en.contains("Source profile 2 (SSH)") && en.contains(en_part), "{en}");
            assert!(zh.contains("源配置列表第 2 项（SSH）") && zh.contains(zh_part), "{zh}");
            assert!(!format!("{en} {zh} {error:?}").contains("PRIVATE"));
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[test]
    fn ssh_preview_explains_authentication_without_exposing_source_values() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PRIVATE_FILE.yaml");
        for (options, issue, en_part, zh_part) in [
            ("auth: PRIVATE_MODE", SshIssue::Auth, "authentication method", "认证方式"),
            ("auth: publicKey, privateKeys: [ {path: PRIVATE_KEY} ]", SshIssue::PrivateKeys, "key-file paths", "密钥文件路径"),
            ("user: ''", SshIssue::Username, "literal SSH username", "SSH 用户名"),
            ("user: null", SshIssue::Username, "literal SSH username", "SSH 用户名"),
            ("user: '$PRIVATE_USER'", SshIssue::Username, "environment variables", "环境变量"),
        ] {
            let source = format!("version: 8\nprofiles:\n  - {{type: local}}\n  - {{type: ssh, options: {{host: PRIVATE_HOST, {options}}}}}\n");
            fs::write(&path, &source).unwrap();
            let error = read_preview(&path).err().expect("incompatible authentication must not return rows");
            assert_eq!(error, ReadError::Ssh { row: 2, issue });
            let en = Locale::English.yaml_preview_error(error);
            let zh = Locale::SimplifiedChinese.yaml_preview_error(error);
            assert!(en.contains("Source profile 2 (SSH)") && en.contains(en_part));
            assert!(zh.contains("源配置列表第 2 项（SSH）") && zh.contains(zh_part));
            assert!(!format!("{en} {zh} {error:?}").contains("PRIVATE"));
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[test]
    fn unknown_ssh_diagnostic_fields_cannot_turn_into_user_visible_text() {
        use crate::i18n::Locale;
        // In particular, do not display any unrecognized field or forwarded
        // port suffix that may be provided by future converter versions.
        for field in ["PRIVATE_FIELD", "forwardedPorts[PRIVATE_INDEX].port",
            "forwardedPorts[0].PRIVATE_SUFFIX", "forwardedPorts[999999999999999999999].type"] {
            let issue = SshIssue::route(field);
            assert_eq!(issue, SshIssue::OtherRoute);
            let error = ReadError::Ssh { row: 4, issue };
            assert!(Locale::English.yaml_preview_error(error).contains("Check the SSH route"));
            assert!(Locale::SimplifiedChinese.yaml_preview_error(error).contains("请检查"));
        }
    }

    #[test]
    fn preview_rejects_oversized_files() {
        use crate::i18n::Locale;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oversized.yaml");
        File::create(&path).unwrap().set_len(MAX_BYTES + 1).unwrap();
        let error = read_preview(&path).err().unwrap();
        assert_eq!(error, ReadError::TooLarge);
        assert_eq!(Locale::English.yaml_preview_error(error), "The YAML file exceeds the 1 MiB preview limit.");
        assert_eq!(Locale::SimplifiedChinese.yaml_preview_error(error), "该 YAML 文件超过 1 MiB 的预览上限。");
    }
}
