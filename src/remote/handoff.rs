//! Destination and single-use deliveries for an already-completed SSH attempt.
//! An ordinary open belongs to its request. A reconnect belongs to its live pane.
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// Placement belongs to the initiating card, never to the hub's next request.
#[derive(Default)]
pub(super) struct OpenRequest {
    split: Option<u64>,
    routed: bool,
}

impl OpenRequest {
    pub(super) fn routed(split: Option<u64>) -> Self { Self { split, routed: true } }

    pub(super) fn from_editor(split: Option<u64>) -> Self { Self { split, routed: false } }

    pub(super) fn is_routed(&self) -> bool { self.routed }

    pub(super) fn split(&self) -> Option<u64> { self.split }

    pub(super) fn split_for_edit(&self, card_id: &str, draft_id: Option<&str>) -> Option<u64> {
        self.split.filter(|_| draft_id == Some(card_id))
    }

    /// The destination and owning receipt are made from the same completed request.
    pub(super) fn complete<T>(self, value: T) -> (Option<u64>, OpenDelivery<T>) {
        (self.split, OpenDelivery(Cell::new(Some(value))))
    }
}

/// A completed first connection cannot be put back, duplicated, or treated as a reconnect.
pub struct OpenDelivery<T>(Cell<Option<T>>);

impl<T> OpenDelivery<T> {
    pub(crate) fn take(&self) -> Option<T> { self.0.take() }
}

/// Only the matching pane's authority may claim this reconnect; the event cannot take it directly.
pub struct RespawnDelivery<T>(Rc<Cell<Option<T>>>);
pub(super) struct LatestDelivery<T>(Weak<Cell<Option<T>>>);

impl<T> LatestDelivery<T> {
    pub(super) fn new() -> Self { Self(Weak::new()) }

    pub(super) fn cancel(&mut self) {
        if let Some(slot) = std::mem::take(&mut self.0).upgrade() { slot.take(); }
    }

    pub(super) fn offer(&mut self, value: T) -> RespawnDelivery<T> {
        self.cancel();
        let slot = Rc::new(Cell::new(Some(value)));
        self.0 = Rc::downgrade(&slot);
        RespawnDelivery(slot)
    }

    pub(super) fn claim(&mut self, delivery: &RespawnDelivery<T>) -> Option<T> {
        if !self.0.ptr_eq(&Rc::downgrade(&delivery.0)) { return None; }
        self.0 = Weak::new();
        delivery.0.take()
    }
}

impl<T> Drop for LatestDelivery<T> {
    fn drop(&mut self) { self.cancel(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe<'a>(&'a Cell<u32>);

    impl Drop for Probe<'_> {
        fn drop(&mut self) { self.0.set(self.0.get() + 1); }
    }

    #[test]
    fn replacement_request_cannot_inherit_a_discarded_cards_split() {
        let cancelled = OpenRequest::routed(Some(42));
        assert!(cancelled.is_routed());
        assert_eq!(cancelled.split(), Some(42));
        let manager = OpenRequest::default();
        assert!(!manager.is_routed());
        assert_eq!(manager.complete(()).0, None);

        assert_eq!(cancelled.split_for_edit("p", Some("other")), None);
        assert_eq!(cancelled.split_for_edit("p", None), None);
        let editor = OpenRequest::from_editor(cancelled.split_for_edit("p", Some("p")));
        assert!(!editor.is_routed()); // back goes to the manager after editing
        assert_eq!(editor.complete(()).0, Some(42));
        assert_eq!(OpenRequest::routed(None).complete(()).0, None);
    }

    #[test]
    fn first_success_owns_only_its_request_and_closes_if_unclaimed() {
        let closes = Cell::new(0);
        let (split, first) = OpenRequest::routed(Some(7)).complete(Probe(&closes));
        assert_eq!(split, Some(7));
        let resource = first.take().unwrap();
        assert!(first.take().is_none());
        drop(first);
        assert_eq!(closes.get(), 0);
        drop(resource);
        assert_eq!(closes.get(), 1);

        let (_, abandoned) = OpenRequest::default().complete(Probe(&closes));
        drop(abandoned);
        assert_eq!(closes.get(), 2);
    }

    #[test]
    fn queued_success_is_claimable_only_by_its_current_pane() {
        let (a, b, c) = (Cell::new(0), Cell::new(0), Cell::new(0));
        let (mut first, mut other) = (LatestDelivery::new(), LatestDelivery::new());
        let stale = first.offer(Probe(&a));
        let current = first.offer(Probe(&b));
        let foreign = other.offer(Probe(&c));
        assert_eq!(a.get(), 1);
        assert!(first.claim(&stale).is_none());
        assert!(first.claim(&foreign).is_none());
        assert!(other.claim(&current).is_none());
        let resource = first.claim(&current).unwrap();
        assert!(first.claim(&current).is_none());
        drop(other); // unbind before queued receipt is read
        assert_eq!(c.get(), 1);
        drop((stale, current, foreign, first));
        assert_eq!((a.get(), b.get(), c.get()), (1, 0, 1));
        drop(resource);
        assert_eq!(b.get(), 1);
    }
}
