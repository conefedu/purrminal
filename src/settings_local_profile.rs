//! Draft-only editing for local profiles. Applying a draft never saves or starts a process.
use purrminal_config::{Config, LocalOptions, Profile, ProfileKind};

use crate::line_edit::Entry;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Field { Name, Program }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftProblem {
    PendingInput,
    InvalidName,
    UnavailableTarget,
    InvalidProgram,
}

impl DraftProblem {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::PendingInput => "Finish entering text before applying.",
            Self::InvalidName => "Enter a name with 1 to 80 characters.",
            Self::UnavailableTarget => "This local profile is missing or has a duplicate ID.",
            Self::InvalidProgram => "Enter a single executable name or path.",
        }
    }
}

pub(crate) struct Draft {
    target: Option<String>,
    pub active: Field,
    pub name: Entry,
    pub program: Entry,
    pub problem: Option<DraftProblem>,
}

impl Draft {
    pub fn new(target: Option<&Profile>) -> Self {
        Self {
            target: target.map(|p| p.id.clone()),
            active: Field::Name,
            name: Entry::new(target.map_or_else(String::new, |p| p.name.clone())),
            program: Entry::default(),
            problem: None,
        }
    }

    pub fn adding(&self) -> bool { self.target.is_none() }

    pub fn entry(&self) -> &Entry {
        match self.active { Field::Name => &self.name, Field::Program => &self.program }
    }

    pub fn entry_mut(&mut self) -> &mut Entry {
        match self.active { Field::Name => &mut self.name, Field::Program => &mut self.program }
    }

    fn reserved(cfg: &Config, id: &str) -> bool {
        cfg.profiles.iter().any(|p| p.id == id
            || matches!(&p.kind, ProfileKind::Ssh(ssh) if ssh.jump_host.as_deref() == Some(id)))
            || cfg.default_profile.as_deref() == Some(id)
            || cfg.hotkeys.keys().any(|key| key.rsplit_once('.').is_some_and(|(_, suffix)| suffix == id))
    }

    fn allocate(cfg: &Config, base: &str) -> String {
        if !Self::reserved(cfg, base) { return base.to_owned(); }
        (2usize..).map(|n| format!("{base}-{n}")).find(|id| !Self::reserved(cfg, id))
            .expect("a finite config cannot reserve all profile IDs")
    }

    pub fn apply(&self, cfg: &mut Config) -> Result<bool, DraftProblem> {
        if self.name.composition.active() || self.program.composition.active() {
            return Err(DraftProblem::PendingInput);
        }
        let name = self.name.text().trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(DraftProblem::InvalidName);
        }
        if let Some(id) = &self.target {
            if !cfg.profile(id).is_some_and(|p| matches!(p.kind, ProfileKind::Local(_))) {
                return Err(DraftProblem::UnavailableTarget);
            }
            let p = cfg.profiles.iter_mut().find(|p| p.id == *id).expect("unique profile");
            if p.name == name { return Ok(false); }
            p.name = name.to_owned();
            return Ok(true);
        }
        let command = self.program.text().trim();
        if command.len() > 1024 || command.chars().any(char::is_control) {
            return Err(DraftProblem::InvalidProgram);
        }

        // A new custom command must not become the implicit fallback shell.
        // Materialize the old stock fallback first only when no saved local
        // resolved as the default. Preserve the user's explicit default ID.
        let fallback = cfg.default_profile();
        if !cfg.has_ambiguous_default() && cfg.profile(&fallback.id).is_none() {
            let mut safe = Profile::default_local();
            safe.id = Self::allocate(cfg, "local:default");
            cfg.profiles.push(safe);
        }
        let id = Self::allocate(cfg, "local:custom");
        let options = LocalOptions { command: command.to_owned(), ..LocalOptions::default() };
        cfg.profiles.push(Profile::new(&id, name, ProfileKind::Local(options)));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use purrminal_config::{Hotkey, SshOptions};
    #[test]
    fn creates_exact_program_without_replacing_implicit_default_or_reserved_ids() {
        let remote = Profile::new("ssh:outside", "Remote", ProfileKind::Ssh(SshOptions {
            jump_host: Some("local:custom".into()), ..SshOptions::default()
        }));
        let mut cfg = Config { default_profile: None, profiles: vec![remote.clone()], ..Config::default() };
        cfg.hotkeys.insert("profile.local:custom-2".into(), vec![Hotkey::Single("Ctrl-K".into())]);
        let mut form = Draft::new(None);
        assert!(form.name.insert("  夜班  "));
        assert!(form.program.insert("/opt/Local Shell/program"));
        assert_eq!(form.apply(&mut cfg), Ok(true));
        assert_eq!(cfg.profiles[0], remote);
        assert!(cfg.default_profile.is_none());
        assert_eq!(cfg.default_profile().id, "local:default");
        let added = cfg.profile("local:custom-3").unwrap();
        assert_eq!(added.name, "夜班");
        assert_eq!(added.kind, ProfileKind::Local(LocalOptions {
            command: "/opt/Local Shell/program".into(), ..LocalOptions::default()
        }));
    }

    #[test]
    fn renaming_is_exact_and_does_not_change_any_launch_options() {
        let mut cfg = Config::default();
        let ProfileKind::Local(options) = &mut cfg.profiles[0].kind else { panic!() };
        options.args.push("keep exactly".into());
        options.env.insert("SYNTHETIC".into(), "unchanged".into());
        let old = cfg.profiles[0].clone();
        let mut form = Draft::new(Some(&old));
        form.name.select_all();
        assert!(form.name.insert("Night terminal"));
        cfg.profiles.push(old.clone());
        assert_eq!(form.apply(&mut cfg), Err(DraftProblem::UnavailableTarget));
        cfg.profiles.pop();
        assert_eq!(form.apply(&mut cfg), Ok(true));
        let mut expected = old;
        expected.name = "Night terminal".into();
        assert_eq!(cfg.profiles[0], expected);
    }

    #[test]
    fn invalid_draft_categories_keep_config_unchanged_and_localize() {
        use crate::i18n::Locale;
        use DraftProblem::*;
        let mut cfg = Config::default();
        let before = cfg.to_toml_string().unwrap();
        let mut form = Draft::new(None);
        assert_eq!(form.apply(&mut cfg), Err(InvalidName));
        assert!(form.name.insert(&"中".repeat(81)));
        assert_eq!(form.apply(&mut cfg), Err(InvalidName));
        form.name.select_all();
        assert!(form.name.insert(&"中".repeat(80)));
        for field in [Field::Name, Field::Program] {
            form.active = field;
            form.entry_mut().composition.mark("ni", None);
            assert_eq!(form.apply(&mut cfg), Err(PendingInput));
            form.entry_mut().composition.clear();
        }
        assert!(form.program.insert(&"p".repeat(1025)));
        assert_eq!(form.apply(&mut cfg), Err(InvalidProgram));
        assert_eq!(cfg.to_toml_string().unwrap(), before);

        for (problem, en, zh) in [
            (PendingInput, "Finish entering text before applying.", "请先确认或取消正在输入的文字，再应用配置。"),
            (InvalidName, "Enter a name with 1 to 80 characters.", "请输入 1 到 80 个字符的名称，不能包含换行或控制字符。"),
            (UnavailableTarget, "This local profile is missing or has a duplicate ID.", "找不到此本地配置，或配置 ID 重复。"),
            (InvalidProgram, "Enter a single executable name or path.", "请输入可执行文件名或路径（最多 1,024 字节）。留空使用默认 shell。"),
        ] {
            assert_eq!(Locale::English.text(problem.label()), en);
            assert_eq!(Locale::SimplifiedChinese.text(problem.label()), zh);
        }

        assert!(form.program.delete(false));
        assert_eq!(form.program.text().len(), 1024);
        assert_eq!(form.apply(&mut cfg), Ok(true));
        assert_eq!(cfg.profiles.last().unwrap().name.chars().count(), 80);
    }

}
