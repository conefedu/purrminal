//! Bounded local PTY input and nonblocking wakeups for the Linux driver.
//!
//! Accepted means queued, not delivered. Closing discards pending requests;
//! a request already leased by the driver may have reached the PTY in part.
use std::{
    collections::VecDeque,
    io::{self, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InputAdmission {
    Accepted,
    Full,
    TooLarge,
    Closed,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct CloseReport {
    pub(crate) discarded_items: usize,
    pub(crate) discarded_bytes: usize,
    /// Entire currently leased request, not the number of bytes sent.
    pub(crate) in_flight_request_bytes: usize,
}

pub(crate) struct Input(Arc<Shared>);
pub(crate) struct Drain(Arc<Shared>);

struct Shared {
    max_bytes: usize,
    max_items: usize,
    closed: AtomicBool,
    state: Mutex<State>,
    wake: UnixStream,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Box<[u8]>>,
    pending_bytes: usize,
    in_flight: usize,
}

/// Return the producer, the sole consumer, and the consumer's wake descriptor.
/// Both wake ends are nonblocking. Readiness is a hint to recheck queue state,
/// not a per-item event. The driver must do so before every blocking poll.
pub(crate) fn channel(max_bytes: usize, max_items: usize) -> io::Result<(Input, Drain, UnixStream)> {
    if max_bytes == 0 || max_items == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty PTY input capacity"));
    }

    let (wake, ready) = UnixStream::pair()?;
    wake.set_nonblocking(true)?;
    ready.set_nonblocking(true)?;
    let shared = Arc::new(Shared {
        max_bytes,
        max_items,
        closed: AtomicBool::new(false),
        state: Mutex::new(State::default()),
        wake,
    });
    Ok((Input(Arc::clone(&shared)), Drain(shared), ready))
}

impl Shared {
    fn signal(&self) -> io::Result<()> {
        let mut wake = &self.wake;
        loop {
            match wake.write(&[1]) {
                Ok(1) => return Ok(()),
                // A full nonblocking wake socket is already readable.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
                Ok(_) => return Err(io::Error::new(io::ErrorKind::WriteZero, "PTY input wake")),
            }
        }
    }

    fn close(&self) -> CloseReport {
        self.close_locked(self.state.lock().unwrap())
    }

    fn close_locked(&self, mut state: MutexGuard<'_, State>) -> CloseReport {
        if self.closed.swap(true, Ordering::AcqRel) {
            return CloseReport::default();
        }

        let discarded = std::mem::take(&mut state.pending);
        let report = CloseReport {
            discarded_items: discarded.len(),
            discarded_bytes: std::mem::take(&mut state.pending_bytes),
            in_flight_request_bytes: state.in_flight,
        };
        drop(state);
        // A closed wake reader needs no notification. Otherwise wake an idle
        // worker even if no writes were queued and no PTY event is pending.
        let _ = self.signal();
        drop(discarded);
        report
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

impl Input {
    /// Enqueue the entire request or reject it without copying it. No device
    /// lock or device write is performed on the calling thread.
    pub(crate) fn try_write(&self, bytes: &[u8]) -> InputAdmission {
        self.try_write_with(bytes.len(), || Box::from(bytes))
    }

    /// Transfer an already encoded paste when its allocation matches its
    /// charge. A larger allocation keeps the borrowed path's memory bound.
    pub(crate) fn try_write_owned(&self, bytes: Vec<u8>) -> InputAdmission {
        if bytes.capacity() == bytes.len() {
            self.try_write_with(bytes.len(), || bytes.into_boxed_slice())
        } else {
            let admission = self.try_write(&bytes);
            drop(bytes);
            admission
        }
    }

    // Keep make as a parameter so rejected owned payloads drop after the
    // queue guard. Do not build a payload or copy bytes before admission.
    fn try_write_with(&self, len: usize, make: impl FnOnce() -> Box<[u8]>) -> InputAdmission {
        let mut state = self.0.state.lock().unwrap();
        if self.0.is_closed() {
            return InputAdmission::Closed;
        }
        if len == 0 {
            return InputAdmission::Accepted;
        }
        if len > self.0.max_bytes {
            return InputAdmission::TooLarge;
        }
        if state.pending.len() + usize::from(state.in_flight != 0) >= self.0.max_items
            || len > self.0.max_bytes - state.pending_bytes - state.in_flight
        {
            return InputAdmission::Full;
        }

        // Signal under the short queue lock before empty -> nonempty so the
        // same worker cannot observe a wake and miss its queued request.
        if state.pending.is_empty() && self.0.signal().is_err() {
            self.0.close_locked(state);
            return InputAdmission::Closed;
        }
        state.pending.push_back(make());
        state.pending_bytes += len;
        InputAdmission::Accepted
    }

    pub(crate) fn close(&self) -> CloseReport {
        self.0.close()
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.close();
    }
}

impl Drain {
    pub(crate) fn close(&self) -> CloseReport { self.0.close() }

    #[cfg(test)]
    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    /// Nonblocking and single-lease. A leased allocation still counts toward
    /// both bounds; the driver tracks its partial-write offset independently.
    pub(crate) fn try_next(&mut self) -> Option<Work> {
        let mut state = self.0.state.lock().unwrap();
        if self.0.is_closed() || state.in_flight != 0 {
            return None;
        }
        let bytes = state.pending.pop_front()?;
        state.pending_bytes -= bytes.len();
        state.in_flight = bytes.len();
        Some(Work {
            shared: self.0.clone(),
            bytes: Some(bytes),
        })
    }
}

impl Drop for Drain {
    fn drop(&mut self) {
        self.0.close();
    }
}

pub(crate) struct Work {
    shared: Arc<Shared>,
    bytes: Option<Box<[u8]>>,
}

impl Work {
    pub(crate) fn bytes(&self) -> &[u8] {
        self.bytes.as_deref().unwrap()
    }

    /// Check before each actual write. Cancellation cannot undo bytes a
    /// short write already sent; the driver must never retry the whole item.
    pub(crate) fn cancelled(&self) -> bool {
        self.shared.is_closed()
    }

    pub(crate) fn complete(mut self) {
        self.release();
    }

    fn release(&mut self) {
        // Keep the payload charged until its allocation is actually freed.
        drop(self.bytes.take());
        self.shared.state.lock().unwrap().in_flight = 0;
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        if self.bytes.is_some() {
            // When one write may have reached the PTY in part, never skip it
            // and continue with later admitted input.
            self.shared.close();
            self.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, sync::mpsc, thread, time::Duration};

    const TIMEOUT: Duration = Duration::from_secs(2);

    #[test]
    fn exact_capacity_owned_input_reuses_the_payload_allocation() {
        let (input, mut drain, _ready) = channel(8, 3).unwrap();
        let exact = Vec::from(Box::<[u8]>::from(b"first".as_slice()));
        assert_eq!(exact.capacity(), exact.len());
        let ptr = exact.as_ptr();
        assert_eq!(input.try_write_owned(exact), InputAdmission::Accepted);
        let active = drain.try_next().unwrap();
        assert_eq!(active.bytes().as_ptr(), ptr);
        assert_eq!(active.bytes(), b"first");

        let mut slack = Vec::with_capacity(128);
        slack.extend_from_slice("终".as_bytes());
        assert_eq!(input.try_write_owned(slack), InputAdmission::Accepted);
        assert_eq!(input.try_write_owned(vec![1]), InputAdmission::Full);
        assert!(drain.try_next().is_none());
        active.complete();
        let next = drain.try_next().unwrap();
        assert_eq!(next.bytes(), "终".as_bytes());
        next.complete();
        assert!(drain.try_next().is_none());
    }

    #[test]
    fn rejected_payload_factory_is_not_called_or_dropped_under_the_queue_lock() {
        struct DropProbe<'a>(&'a Shared, &'a std::cell::Cell<usize>);
        impl Drop for DropProbe<'_> {
            fn drop(&mut self) {
                assert!(self.0.state.try_lock().is_ok());
                self.1.set(self.1.get() + 1);
            }
        }
        use InputAdmission::*;
        let dropped = std::cell::Cell::new(0);
        let reject = |input: &Input, len, expected| {
            let probe = DropProbe(&input.0, &dropped);
            let before = dropped.get();
            assert_eq!(input.try_write_with(len, move || {
                drop(probe);
                panic!("no payload expected")
            }), expected);
            assert_eq!(dropped.get(), before + 1);
        };
        let (input, _drain, ready) = channel(4, 1).unwrap();
        reject(&input, 0, Accepted);
        reject(&input, 5, TooLarge);
        assert_eq!(input.try_write(b"full"), Accepted);
        reject(&input, 1, Full);
        input.close();
        reject(&input, 0, Closed);
        drop(ready);

        let (input, mut drain, ready) = channel(4, 1).unwrap();
        drop(ready);
        reject(&input, 1, Closed);
        assert!(drain.try_next().is_none());
    }

    #[test]
    fn payload_limits_include_the_active_request() {
        use InputAdmission::*;
        let (input, mut drain, _ready) = channel(10, 10).unwrap();
        assert_eq!(input.try_write(b""), Accepted);
        assert!(drain.try_next().is_none());
        assert_eq!(input.try_write(b"abc"), Accepted);
        assert_eq!(input.try_write(b"line\r\n"), Accepted);
        let active = drain.try_next().unwrap();
        assert_eq!(active.bytes(), b"abc");
        assert!(drain.try_next().is_none());
        assert_eq!(input.try_write(b"yes"), Full);
        assert_eq!(input.try_write(b"!"), Accepted);
        assert_eq!(input.try_write(b"?"), Full);
        assert_eq!(input.try_write(&[1; 11]), TooLarge);
        active.complete();
        assert_eq!(input.try_write(b"xyz"), Accepted);

        for bytes in [b"line\r\n".as_slice(), b"!", b"xyz"] {
            let item = drain.try_next().unwrap();
            assert_eq!(item.bytes(), bytes);
            item.complete();
        }
    }

    #[test]
    fn item_limit_counts_the_active_request_even_when_bytes_are_available() {
        use InputAdmission::*;
        let (input, mut drain, _ready) = channel(1024, 2).unwrap();
        assert_eq!(input.try_write(b"a"), Accepted);
        assert_eq!(input.try_write(b"b"), Accepted);
        let item = drain.try_next().unwrap();
        for _ in 0..20 {
            assert_eq!(input.try_write(b"c"), Full);
        }
        item.complete();
        assert_eq!(input.try_write(b"c"), Accepted);
        for expected in [b"b", b"c"] {
            let item = drain.try_next().unwrap();
            assert_eq!(item.bytes(), expected);
            item.complete();
        }
    }

    #[test]
    fn wakes_on_empty_to_nonempty_and_on_close_not_per_queued_item() {
        use InputAdmission::*;
        let (input, mut drain, mut ready) = channel(64, 4).unwrap();
        let mut b = [0; 8];
        assert_eq!(ready.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(input.try_write(b"a"), Accepted);
        assert_eq!(input.try_write(b"b"), Accepted);
        assert_eq!(ready.read(&mut b).unwrap(), 1);
        for expected in [b"a", b"b"] {
            let item = drain.try_next().unwrap();
            assert_eq!(item.bytes(), expected);
            item.complete();
        }
        assert_eq!(ready.read(&mut b).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(input.try_write(b"c"), Accepted);
        assert_eq!(ready.read(&mut b).unwrap(), 1);
        assert_eq!(input.close().discarded_items, 1);
        assert_eq!(ready.read(&mut b).unwrap(), 1);
        assert!(drain.is_closed());
        assert!(drain.try_next().is_none());
        assert_eq!(input.try_write(&[0; 65]), Closed);
    }

    #[test]
    fn close_does_not_wait_for_the_device_worker_and_accounts_pending_bytes() {
        use InputAdmission::*;
        let (input, mut drain, _ready) = channel(64, 4).unwrap();
        for bytes in [b"active".as_slice(), b"pending", b"tail"] {
            assert_eq!(input.try_write(bytes), Accepted);
        }
        let (has_lease, started) = mpsc::sync_channel(0);
        let (resume, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            let work = drain.try_next().unwrap();
            assert_eq!(work.bytes(), b"active");
            has_lease.send(()).unwrap();
            wait.recv_timeout(TIMEOUT).expect("closing must not wait for the leased write");
            assert!(work.cancelled());
            work.complete();
            assert!(drain.try_next().is_none());
        });
        started.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(input.close(), CloseReport {
            discarded_items: 2,
            discarded_bytes: 11,
            in_flight_request_bytes: 6,
        });
        assert_eq!(input.try_write(b""), Closed);
        assert_eq!(input.close(), CloseReport::default());
        resume.send(()).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn broken_wake_receiver_does_not_claim_new_input() {
        let (input, mut drain, ready) = channel(8, 1).unwrap();
        drop(ready);
        assert_eq!(input.try_write(b"x"), InputAdmission::Closed);
        assert!(drain.is_closed());
        assert!(drain.try_next().is_none());
    }

    #[test]
    fn dropping_either_endpoint_closes_the_queue() {
        let (input, mut drain, mut ready) = channel(8, 1).unwrap();
        drop(input);
        let mut wake = [0];
        assert_eq!(ready.read(&mut wake).unwrap(), 1);
        assert!(drain.is_closed());
        assert!(drain.try_next().is_none());

        let (input, drain, _ready) = channel(8, 1).unwrap();
        drop(drain);
        assert_eq!(input.try_write(b"x"), InputAdmission::Closed);
    }

    #[test]
    fn failed_write_does_not_skip_to_later_bytes() {
        let (input, mut drain, _ready) = channel(16, 2).unwrap();
        assert_eq!(input.try_write(b"first"), InputAdmission::Accepted);
        assert_eq!(input.try_write(b"later"), InputAdmission::Accepted);
        drop(drain.try_next().unwrap());
        assert_eq!(input.try_write(b"x"), InputAdmission::Closed);
        assert!(drain.try_next().is_none());
    }

    #[test]
    fn alternating_plain_multiline_and_protocol_requests_are_fifo() {
        let inputs: [&[u8]; 4] =
            [b"z", b"\x1b[200~line1\nline2\x1b[201~", b"\x1b[?1;2c", "你好".as_bytes()];
        let (input, mut drain, _ready) = channel(128, 4).unwrap();
        for bytes in inputs {
            assert_eq!(input.try_write(bytes), InputAdmission::Accepted);
        }
        for bytes in inputs {
            let item = drain.try_next().unwrap();
            assert_eq!(item.bytes(), bytes);
            item.complete();
        }
    }
}
