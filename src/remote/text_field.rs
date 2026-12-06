//! Minimal single-line text editing for the remote views (end-of-line
//! cursor, word delete, paste). IME composition is handled by the
//! workspace's own inputs; these fields take plain typed characters.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextField {
    pub text: String,
}

pub enum Edit {
    Changed,
    Unchanged,
}

impl TextField {
    pub fn new(s: &str) -> Self {
        Self { text: s.into() }
    }

    pub fn insert(&mut self, s: &str, multiline: bool) -> Edit {
        let clean: String = s.chars().filter(|c| (multiline && *c == '\n') || !c.is_control()).collect();
        if clean.is_empty() {
            return Edit::Unchanged;
        }
        self.text.push_str(&clean);
        Edit::Changed
    }

    pub fn backspace(&mut self, word: bool) -> Edit {
        if self.text.is_empty() {
            return Edit::Unchanged;
        }
        if word {
            let trimmed = self.text.trim_end_matches(|c: char| c.is_whitespace());
            let cut = trimmed
                .char_indices()
                .rev()
                .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
                .map(|(i, c)| i + c.len_utf8())
                .unwrap_or(0);
            let cut = if cut == trimmed.len() { trimmed.len() - trimmed.chars().last().map(char::len_utf8).unwrap_or(0) } else { cut };
            self.text.truncate(cut);
        } else {
            self.text.pop();
        }
        Edit::Changed
    }

    pub fn clear(&mut self) -> Edit {
        if self.text.is_empty() {
            Edit::Unchanged
        } else {
            self.text.clear();
            Edit::Changed
        }
    }

    /// `•` per character, for secrets.
    pub fn masked(&self) -> String {
        "•".repeat(self.text.chars().count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing() {
        let mut f = TextField::new("");
        f.insert("ops@web-01", false);
        f.insert("\u{7}", false);
        assert_eq!(f.text, "ops@web-01");
        f.backspace(true);
        assert_eq!(f.text, "ops@web-");
        f.backspace(true);
        assert_eq!(f.text, "ops@web");
        f.backspace(true);
        assert_eq!(f.text, "ops@");
        f.backspace(false);
        assert_eq!(f.text, "ops");
        assert_eq!(f.masked(), "•••");
        f.insert("a\nb", false);
        assert_eq!(f.text, "opsab");
        f.insert("\nc", true);
        assert_eq!(f.text, "opsab\nc");
        f.clear();
        assert!(matches!(f.backspace(false), Edit::Unchanged));
    }
}
