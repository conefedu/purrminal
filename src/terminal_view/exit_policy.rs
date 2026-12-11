//! Presentation policy once the reader has delivered EOF. This does not open
//! a transport; SSH's existing link watcher still owns its retry decisions.
use purrminal_config::{Profile, ProfileKind, SessionEndBehavior};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExitPolicy {
    Ordinary,
    Keep,
    ManualReopen,
}

impl ExitPolicy {
    pub(super) fn for_profile(profile: &Profile) -> Self {
        match (&profile.kind, profile.behavior_on_session_end) {
            (_, SessionEndBehavior::Keep) => Self::Keep,
            (ProfileKind::Serial(_) | ProfileKind::Telnet(_), SessionEndBehavior::Reconnect) =>
                Self::ManualReopen,
            _ => Self::Ordinary,
        }
    }

    pub(super) fn retain(self, input_failed: bool) -> bool {
        self != Self::Ordinary || input_failed
    }

    pub(super) fn banner(self) -> &'static str {
        match self {
            Self::ManualReopen => "Session ended · Read-only. Use Open profile to start a new session.",
            _ => "Session ended · Read-only",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;

    #[test]
    fn only_reconnect_on_serial_or_telnet_gets_the_manual_fallback() {
        use SessionEndBehavior::{Auto, Close, Keep, Reconnect};
        for kind in [
            ProfileKind::Local(Default::default()), ProfileKind::Ssh(Default::default()),
            ProfileKind::Serial(Default::default()), ProfileKind::Telnet(Default::default()),
        ] {
            let manual = matches!(kind, ProfileKind::Serial(_) | ProfileKind::Telnet(_));
            for behavior in [Auto, Close, Keep, Reconnect] {
                let mut profile = Profile::new("test-id", "test profile", kind.clone());
                profile.behavior_on_session_end = behavior;
                let policy = ExitPolicy::for_profile(&profile);
                assert_eq!(policy == ExitPolicy::ManualReopen, manual && behavior == Reconnect);
                assert_eq!(policy.retain(false), behavior == Keep || (manual && behavior == Reconnect));
                assert!(policy.retain(true), "an input failure must never discard the output");
                let expected = if manual && behavior == Reconnect {
                    "会话已结束，只读。可用「打开配置」开始新会话。"
                } else {
                    "会话已结束 · 只读"
                };
                assert_eq!(Locale::SimplifiedChinese.text(policy.banner()), expected);
            }
        }
    }
}
