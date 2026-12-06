//! Default local command selection; explicit profile commands bypass this module.

pub(crate) fn default_shell() -> String {
    #[cfg(windows)]
    {
        windows_shell(
            std::env::var("COMSPEC").ok(),
            std::env::var("SystemRoot").ok(),
        )
    }
    #[cfg(not(windows))]
    {
        unix_shell(std::env::var("SHELL").ok())
    }
}

fn set(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

#[cfg(any(windows, test))]
fn windows_shell(comspec: Option<String>, system_root: Option<String>) -> String {
    if let Some(program) = set(comspec) {
        return program;
    }
    if let Some(root) = set(system_root) {
        return format!(r"{}\System32\cmd.exe", root.trim_end_matches(['\\', '/']));
    }
    "cmd.exe".into()
}

#[cfg(any(not(windows), test))]
fn unix_shell(shell: Option<String>) -> String {
    set(shell).unwrap_or_else(|| "/bin/bash".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_prefers_comspec_and_preserves_spaces() {
        let comspec = r"C:\Program Files\Example\cmd.exe";
        assert_eq!(
            windows_shell(Some(comspec.into()), Some(r"C:\Windows".into())),
            comspec
        );
    }

    #[test]
    fn windows_falls_back_to_system_directory_then_command_processor() {
        assert_eq!(
            windows_shell(Some(" \t".into()), Some(r"D:\Windows\".into())),
            r"D:\Windows\System32\cmd.exe"
        );
        assert_eq!(windows_shell(None, None), "cmd.exe");
        assert_eq!(windows_shell(None, Some(" ".into())), "cmd.exe");
    }

    #[test]
    fn unix_uses_login_shell_and_preserves_original_bash_fallback() {
        assert_eq!(unix_shell(Some("/usr/bin/fish".into())), "/usr/bin/fish");
        assert_eq!(unix_shell(None), "/bin/bash");
        assert_eq!(unix_shell(Some("\t".into())), "/bin/bash");
    }
}
