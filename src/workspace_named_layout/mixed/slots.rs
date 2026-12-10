//! Private, ordered ownership for one in-process preparation. A ticket identifies
//! a leaf *occurrence*, not a profile, and is never serialized or a launch grant.
//! Payloads must own their cleanup. This module cannot start or publish anything.
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Local,
    Ssh,
}

pub(super) enum Leaf<L, S> {
    Local(L),
    Ssh(S),
}

impl<L, S> Leaf<L, S> {
    pub(super) fn kind(&self) -> Kind {
        match self {
            Self::Local(_) => Kind::Local,
            Self::Ssh(_) => Kind::Ssh,
        }
    }
}

#[derive(Clone)]
pub(super) struct Ticket {
    generation: Arc<()>,
    index: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Rejected {
    Stale,
    Invalid,
    Incomplete,
    Changed,
}

struct Slot<L, S> {
    kind: Kind,
    value: Option<Leaf<L, S>>,
}

pub(super) struct Batch<R, L, S> {
    revision: R,
    generation: Arc<()>,
    slots: Option<Vec<Slot<L, S>>>,
}

impl<R: PartialEq, L, S> Batch<R, L, S> {
    /// Called only after checking the record's depth, pane count and focus.
    /// Freeze the entire shape before issuing a single delivery ticket.
    pub(super) fn new(revision: R, kinds: impl IntoIterator<Item = Kind>) -> (Self, Vec<Ticket>) {
        let generation = Arc::new(());
        let slots: Vec<_> = kinds.into_iter().map(|kind| Slot { kind, value: None }).collect();
        let tickets = (0..slots.len()).map(|index| Ticket { generation: generation.clone(), index }).collect();
        (Self { revision, generation, slots: Some(slots) }, tickets)
    }

    pub(super) fn deliver(&mut self, ticket: &Ticket, leaf: Leaf<L, S>) -> Result<(), Rejected> {
        if !Arc::ptr_eq(&self.generation, &ticket.generation) {
            // A late result owns and drops its payload, not the replacement batch.
            return Err(Rejected::Stale);
        }
        if let Some(slot) = self.slots.as_mut().and_then(|slots| slots.get_mut(ticket.index)) {
            if slot.kind == leaf.kind() && slot.value.is_none() {
                slot.value = Some(leaf);
                return Ok(());
            }
        }
        // Reject the entire current preparation on a duplicate or wrong kind.
        self.slots = None;
        Err(Rejected::Invalid)
    }

    /// Consume once. Missing occurrences, invalidation, cancellation (drop)
    /// and revision drift all drop every private owner without a partial result.
    pub(super) fn finish(self, current: &R) -> Result<Vec<Leaf<L, S>>, Rejected> {
        if &self.revision != current { return Err(Rejected::Changed); }
        let slots = self.slots.ok_or(Rejected::Invalid)?;
        if slots.is_empty() { return Err(Rejected::Incomplete); }
        slots.into_iter().map(|s| s.value.ok_or(Rejected::Incomplete)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Clone, Default)]
    struct Counts(Rc<RefCell<Vec<u8>>>);

    struct Guard(u8, Counts);
    impl Drop for Guard {
        fn drop(&mut self) { self.1.0.borrow_mut().push(self.0); }
    }

    impl Counts {
        fn guard(&self, id: u8) -> Guard { Guard(id, self.clone()) }
        fn closed(&self) -> Vec<u8> {
            let mut ids = self.0.borrow().clone();
            ids.sort_unstable();
            ids
        }
    }

    #[test]
    fn reordered_completions_keep_distinct_occurrences_and_transfer_ownership_once() {
        for order in [[0,1,2], [0,2,1], [1,0,2], [1,2,0], [2,0,1], [2,1,0]] {
            let c = Counts::default();
            // Slots 0 and 2 can be the very same saved SSH profile.
            let (mut b, t) = Batch::new(17, [Kind::Ssh, Kind::Local, Kind::Ssh]);
            for i in order {
                let g = c.guard(i as u8);
                let leaf = if i == 1 { Leaf::Local(g) } else { Leaf::Ssh(g) };
                b.deliver(&t[i], leaf).unwrap();
            }
            let ready = b.finish(&17).unwrap();
            assert!(c.closed().is_empty());
            assert!(matches!(ready.as_slice(), [Leaf::Ssh(Guard(0, _)), Leaf::Local(Guard(1, _)), Leaf::Ssh(Guard(2, _))]));
            drop(ready);
            assert_eq!(c.closed(), [0,1,2]);
        }
    }

    #[test]
    fn same_revision_does_not_make_an_old_ticket_current() {
        let c = Counts::default();
        let (mut old, ot) = Batch::<_, Guard, Guard>::new(3, [Kind::Local]);
        old.deliver(&ot[0], Leaf::Local(c.guard(0))).unwrap();
        drop(old);
        let (mut new, nt) = Batch::<_, Guard, Guard>::new(3, [Kind::Local]);
        new.deliver(&nt[0], Leaf::Local(c.guard(1))).unwrap();
        assert_eq!(new.deliver(&ot[0], Leaf::Local(c.guard(2))), Err(Rejected::Stale));
        assert_eq!(c.closed(), [0,2]);
        drop(new.finish(&3).unwrap());
        assert_eq!(c.closed(), [0,1,2]);
    }

    #[test]
    fn invalid_current_completion_cancels_all_private_owners_immediately() {
        for duplicate in [false, true] {
            let c = Counts::default();
            let (mut b, t) = Batch::new(4, [Kind::Ssh, Kind::Local]);
            b.deliver(&t[0], Leaf::Ssh(c.guard(0))).unwrap();
            let i = if duplicate { 0 } else { 1 };
            assert_eq!(b.deliver(&t[i], Leaf::Ssh(c.guard(1))), Err(Rejected::Invalid));
            assert_eq!(c.closed(), [0,1]);
            assert_eq!(b.deliver(&t[1], Leaf::Local(c.guard(2))), Err(Rejected::Invalid));
            assert!(matches!(b.finish(&4), Err(Rejected::Invalid)));
            assert_eq!(c.closed(), [0,1,2]);
        }
    }

    #[test]
    fn missing_drift_and_abandonment_never_release_partial_results() {
        for mode in 0..3 {
            let c = Counts::default();
            let (mut b, t) = Batch::new((9, 12), [Kind::Ssh, Kind::Local, Kind::Ssh]);
            b.deliver(&t[0], Leaf::Ssh(c.guard(0))).unwrap();
            b.deliver(&t[2], Leaf::Ssh(c.guard(2))).unwrap();
            if mode == 0 {
                assert!(matches!(b.finish(&(9, 12)), Err(Rejected::Incomplete)));
                assert_eq!(c.closed(), [0,2]);
            } else {
                b.deliver(&t[1], Leaf::Local(c.guard(1))).unwrap();
                if mode == 1 { assert!(matches!(b.finish(&(9, 13)), Err(Rejected::Changed))); }
                else { drop(b); }
                assert_eq!(c.closed(), [0,1,2]);
            }
        }
    }
}
