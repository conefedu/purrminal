//! Ephemeral shape of the input, not an identity, version, or sync key.
//! No source ID, provider string, profile name, or option value is retained.
use serde_yaml::Value;

/// Original source list, before legacy normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceTable {
    Profiles,
    LegacyShells,
    LegacySsh,
    LegacySerial,
}

impl SourceTable {
    pub fn path(self) -> &'static str {
        match self {
            Self::Profiles => "profiles",
            Self::LegacyShells => "terminal.profiles",
            Self::LegacySsh => "ssh.connections",
            Self::LegacySerial => "serial.connections",
        }
    }
}

/// Whether the source row actually contained a YAML string as its ID. Text
/// does not mean a valid or stable identity. Legacy IDs are always reminted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceIdForm {
    Absent,
    Null,
    Text,
    Number,
    Boolean,
    Other,
    Unresolved,
}

impl SourceIdForm {
    pub fn label(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Null => "null",
            Self::Text => "text",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Other => "other",
            Self::Unresolved => "unresolved",
        }
    }
}

/// Only known literal provider names are exposed. Flat legacy connection
/// tables choose their provider by table; a nested option named `type` is not
/// evidence of a provider declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceProvider {
    Local,
    Ssh,
    Serial,
    Telnet,
    SplitLayout,
    OtherText,
    NotLiteral,
    TableDefined,
}

impl SourceProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ssh => "ssh",
            Self::Serial => "serial",
            Self::Telnet => "telnet",
            Self::SplitLayout => "split-layout",
            Self::OtherText => "other-text",
            Self::NotLiteral => "not-literal",
            Self::TableDefined => "table-defined",
        }
    }
}

/// All ordinals are one-based within their own table. `output_row` refers
/// only to the config *as returned by this conversion*, never a later edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProfileOrigin {
    pub table: SourceTable,
    pub source_row: usize,
    pub source_id: SourceIdForm,
    pub source_type: SourceProvider,
    /// None if this source row was skipped by the importer.
    pub output_row: Option<usize>,
}

/// Anonymous positional receipt, built by the same conversion that returned
/// its report. Neither the snapshot nor its row ordinals are persisted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FreshProfileOrigins {
    rows: Vec<ProfileOrigin>,
    generated_fallback: bool,
}

impl FreshProfileOrigins {
    pub fn rows(&self) -> &[ProfileOrigin] {
        &self.rows
    }

    /// A generated local fallback has a config slot but no source row.
    pub fn fallback_output_row(&self) -> Option<usize> {
        self.generated_fallback.then_some(1)
    }

    pub(super) fn capture(&mut self, table: SourceTable, source_row: usize, row: &Value) {
        let (source_id, source_type) = match row {
            Value::Mapping(m) if !m.contains_key("<<") => {
                let id = match m.get("id") {
                    None => SourceIdForm::Absent,
                    Some(Value::Null) => SourceIdForm::Null,
                    Some(Value::String(_)) => SourceIdForm::Text,
                    Some(Value::Number(_)) => SourceIdForm::Number,
                    Some(Value::Bool(_)) => SourceIdForm::Boolean,
                    Some(_) => SourceIdForm::Other,
                };
                let ty = match m.get("type") {
                    Some(Value::String(s)) => match s.as_str() {
                        "local" => SourceProvider::Local,
                        "ssh" => SourceProvider::Ssh,
                        "serial" => SourceProvider::Serial,
                        "telnet" => SourceProvider::Telnet,
                        "split-layout" => SourceProvider::SplitLayout,
                        _ => SourceProvider::OtherText,
                    },
                    _ => SourceProvider::NotLiteral,
                };
                (id, ty)
            }
            _ => (SourceIdForm::Unresolved, SourceProvider::NotLiteral),
        };
        let source_type = match table {
            SourceTable::LegacySsh | SourceTable::LegacySerial => SourceProvider::TableDefined,
            SourceTable::Profiles | SourceTable::LegacyShells => source_type,
        };
        self.rows.push(ProfileOrigin { table, source_row, source_id, source_type, output_row: None });
    }

    /// Legacy lists append in the same order as their normalized rows. Mark
    /// only after the real converter has admitted the row; skips stay None.
    pub(super) fn converted(&mut self, normalized_index: usize, output_row: usize) {
        self.rows[normalized_index].output_row = Some(output_row);
    }

    pub(super) fn prepend_fallback(&mut self) {
        self.generated_fallback = true;
        for row in &mut self.rows {
            if let Some(number) = &mut row.output_row {
                *number += 1;
            }
        }
    }
}
