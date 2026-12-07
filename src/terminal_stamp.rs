//! The exact terminal grid instance and its local content revision.
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GridId(u64);

impl GridId {
    pub(crate) fn fresh() -> Self {
        // Once per grid allocation, not per parser chunk. Refuse exhaustion
        // rather than making an old and a new grid share an identity.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut id = NEXT.load(Ordering::Relaxed);
        loop {
            let next = id.checked_add(1).expect("terminal grid identities exhausted");
            match NEXT.compare_exchange_weak(id, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return Self(id),
                Err(current) => id = current,
            }
        }
    }

    pub(crate) fn at(self, revision: u64) -> ContentStamp {
        ContentStamp { grid: self, revision }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ContentStamp {
    grid: GridId,
    pub(crate) revision: u64,
}
