//! State of the display-only YAML picker/reader. A failure replaces any
//! successful result; an older callback cannot restore it after a drop/clear.
use crate::import_preview::{ImportPreview, ReadError};

#[derive(Clone, Copy)]
pub(super) enum Activity {
    Choosing,
    Reading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    ChooseFile,
    MultipleFiles,
    Read(ReadError),
}

#[derive(Default)]
pub(super) struct State {
    ticket: u64,
    pub(super) activity: Option<Activity>,
    pub(super) outcome: Option<Result<ImportPreview, Error>>,
}

impl State {
    pub(super) fn can_clear(&self) -> bool {
        self.activity.is_some() || self.outcome.is_some()
    }

    pub(super) fn start(&mut self, activity: Activity) -> u64 {
        self.ticket = self.ticket.wrapping_add(1);
        self.activity = Some(activity);
        // Only choosing and cancelling a picker may preserve its old result.
        if matches!(activity, Activity::Reading) {
            self.outcome = None;
        }
        self.ticket
    }

    pub(super) fn pending(&self, ticket: u64) -> bool {
        self.ticket == ticket && self.activity.is_some()
    }

    /// None denotes picker cancellation (not a new file or a read failure).
    pub(super) fn finish(&mut self, ticket: u64, result: Option<Result<ImportPreview, Error>>) -> bool {
        if !self.pending(ticket) {
            return false;
        }
        self.activity = None;
        if let Some(result) = result {
            self.outcome = Some(result);
        }
        true
    }

    pub(super) fn clear(&mut self) {
        self.ticket = self.ticket.wrapping_add(1);
        self.activity = None;
        self.outcome = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_preview::read_preview;

    #[test]
    fn stale_preview_callbacks_cannot_restore_rows_after_error_or_clear() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.yaml");
        std::fs::write(&path, "profiles: [{type: local, name: Original}]").unwrap();
        let good = || Ok(read_preview(&path).unwrap());
        let error = Error::Read(ReadError::InvalidYaml);
        let mut view = State::default();
        assert!(!view.can_clear());
        let slow = view.start(Activity::Reading);
        assert!(view.can_clear());
        let selected = view.start(Activity::Reading);
        assert!(view.finish(selected, Some(Err(error))));
        assert!(!view.finish(slow, Some(good())));
        assert!(!view.finish(selected, Some(good()))); // same callback twice
        assert_eq!(view.outcome.as_ref().unwrap().as_ref().err(), Some(&error));
        assert!(view.can_clear());
        let abandoned = view.start(Activity::Reading);
        assert!(view.outcome.is_none());
        view.clear();
        assert!(!view.can_clear());
        assert!(!view.finish(abandoned, Some(good())));
        assert!(view.outcome.is_none() && view.activity.is_none());
    }

    #[test]
    fn cancelling_a_chooser_preserves_rows_but_picker_failure_replaces_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.yaml");
        std::fs::write(&path, "profiles: [{type: local, name: Original}]").unwrap();
        let mut view = State::default();
        let original = view.start(Activity::Reading);
        assert!(view.finish(original, Some(Ok(read_preview(&path).unwrap()))));
        let cancelled = view.start(Activity::Choosing);
        assert!(view.finish(cancelled, None));
        assert_eq!(view.outcome.as_ref().unwrap().as_ref().unwrap().rows[0].name, "Original");
        let failed = view.start(Activity::Choosing);
        assert!(view.finish(failed, Some(Err(Error::ChooseFile))));
        assert!(matches!(view.outcome, Some(Err(Error::ChooseFile))));
        // A pending chooser loses ownership when a drop starts a new read.
        let stale = view.start(Activity::Choosing);
        let drop_ticket = view.start(Activity::Reading);
        assert!(!view.pending(stale) && view.outcome.is_none());
        assert!(!view.finish(stale, None));
        assert!(view.finish(drop_ticket, Some(Err(Error::MultipleFiles))));
        assert!(matches!(view.outcome, Some(Err(Error::MultipleFiles))));
    }
}
