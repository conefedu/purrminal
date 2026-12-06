use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

use purrminal_config::{ConfigError, Severity, import::import_tabby_yaml};

const MAX_BYTES: u64 = 1024 * 1024;
pub const MAX_ROWS: usize = 60;

pub struct PreviewRow {
    pub name: String,
    pub kind: &'static str,
    /// None is the built-in ungrouped label, not a user-provided name.
    pub group: Option<String>,
    pub needs_review: bool,
}

impl PreviewRow {
    pub fn group_label(&self, ungrouped: &str) -> String {
        self.group.as_deref().unwrap_or(ungrouped).to_owned()
    }
}

/// Display-only records. Connection options and raw diagnostics are not
/// retained by Settings and cannot be applied or used to open a session.
pub struct ImportPreview {
    pub rows: Vec<PreviewRow>,
    pub total: usize,
    pub skipped: usize,
    pub warnings: usize,
    pub errors: usize,
}

/// Only display-safe facts cross from the reader to the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    Unreadable,
    NotRegularFile,
    TooLarge,
    NotUtf8,
    ExpectedMapping,
    DuplicateId { first: usize, second: usize },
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
        ConfigError::DuplicateImportedProfileId { first, second, .. } => ReadError::DuplicateId { first, second },
        _ => ReadError::InvalidYaml,
    })?;
    let issues = report.config.validate();
    let rows = report.config.profiles.iter().enumerate()
        .filter(|(_, p)| report.fallback_added.as_deref() != Some(p.id.as_str()));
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
                group,
                needs_review: issues.iter().any(|issue| {
                    issue.severity == Severity::Error && issue.path.starts_with(&prefix)
                }),
            }
        })
        .collect();
    Ok(ImportPreview {
        rows,
        total,
        skipped: report.skipped_profiles.len(),
        warnings: report.warnings.len()
            + issues.iter().filter(|x| x.severity == Severity::Warning).count(),
        errors: issues.iter().filter(|x| x.severity == Severity::Error).count(),
    })
}

fn label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(100).collect()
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
        let capped = format!("{sixty}  - {{id: ssh:hidden, type: ssh, name: Hidden diagnostic, options: {{host: \"\", user: \"\", port: 22}}}}\n  - {{id: dropped, type: unsupported}}\n");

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
        let cases: [(&Path, Option<&[u8]>, ReadError, &str, &str); 6] = [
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
