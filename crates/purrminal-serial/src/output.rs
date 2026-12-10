//! One FIFO per physical connection. A lease stays charged while the device
//! is stalled; admission never locks the device or waits for space.
use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::Duration;

use purrminal_session::{NewlineMode, NewlineTranslator};
use serialport::SerialPort;

/// Maximum queued **encoded input** bytes, including the active packet.
/// Translation uses fixed-size chunks on the worker, not another whole paste.
pub const SERIAL_INPUT_BYTES: usize = 1024 * 1024;
const SERIAL_INPUT_ITEMS: usize = 2048;
const TRANSLATION_CHUNK: usize = 1024;
/// Some drivers return a temporary "not writable" error without waiting for
/// the port timeout. Don't busy-loop while the device has paused output.
const WRITE_RETRY_DELAY: Duration = Duration::from_millis(25);

enum Packet {
    Bytes(Box<[u8]>),
    Break(Duration, mpsc::Sender<io::Result<()>>),
}

#[derive(Default)]
struct State {
    pending: VecDeque<Packet>,
    // Both totals include the packet currently held by the worker.
    bytes: usize,
    items: usize,
    admitted: u64,
    completed: u64,
    input_failed: bool,
    error: Option<String>,
}

pub(super) struct Output {
    state: Mutex<State>,
    // Only the worker waits here. A new packet must never wake a flush waiter
    // instead of the idle worker.
    ready: Condvar,
    changed: Condvar,
    stopped: AtomicBool,
    max_bytes: usize,
    max_items: usize,
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "serial connection closed")
}

impl Default for Output {
    fn default() -> Self {
        Self::new(SERIAL_INPUT_BYTES, SERIAL_INPUT_ITEMS)
    }
}

impl Output {
    fn new(max_bytes: usize, max_items: usize) -> Self {
        assert!(max_bytes > 0 && max_items > 0);
        Self {
            state: Mutex::default(),
            ready: Condvar::new(),
            changed: Condvar::new(),
            stopped: AtomicBool::new(false),
            max_bytes,
            max_items,
        }
    }

    pub(super) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub(super) fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }

    pub(super) fn input_failed(&self) -> bool {
        self.state.lock().unwrap().input_failed
    }

    /// Idempotent close. A reader EOF can win the race with a failed write:
    /// publish the uncertain-input flag before allowing the app to see EOF.
    pub(super) fn stop(&self, requested: bool, error: Option<io::Error>) {
        let mut state = self.state.lock().unwrap();
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        state.input_failed = !requested && state.bytes != 0;
        state.error = error.map(|error| error.to_string());
        let discarded = std::mem::take(&mut state.pending);
        drop(state);
        self.ready.notify_all();
        self.changed.notify_all();
        drop(discarded);
    }

    fn admit(&self, len: usize, packet: impl FnOnce() -> Packet) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if self.stopped() {
            return Err(closed());
        }
        if len > self.max_bytes {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "serial input packet too large"));
        }
        if state.items >= self.max_items || len > self.max_bytes - state.bytes {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "serial input queue full"));
        }
        let next = state.admitted.checked_add(1).ok_or_else(|| io::Error::other("serial packet ID exhausted"))?;
        state.pending.push_back(packet());
        state.admitted = next;
        state.bytes += len;
        state.items += 1;
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return if self.stopped() { Err(closed()) } else { Ok(0) };
        }
        // Box<[u8]> owns exactly the charged length; don't copy a refusal.
        self.admit(bytes.len(), || Packet::Bytes(bytes.into()))?;
        Ok(bytes.len())
    }

    pub(super) fn send_break(&self, duration: Duration) -> io::Result<()> {
        let (tx, rx) = mpsc::channel();
        self.admit(0, || Packet::Break(duration, tx))?;
        rx.recv().map_err(|_| closed())?
    }

    /// A blocking library barrier, explicitly NOT used by interactive input.
    /// Later enqueues do not prolong a flush once its snapshot is complete.
    pub(super) fn flush(&self) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let target = state.admitted;
        while !self.stopped() && state.completed < target {
            state = self.changed.wait(state).unwrap();
        }
        if state.completed >= target { Ok(()) } else { Err(closed()) }
    }

    fn next(&self) -> Option<Packet> {
        let mut state = self.state.lock().unwrap();
        while !self.stopped() && state.pending.is_empty() {
            state = self.ready.wait(state).unwrap();
        }
        if self.stopped() { None } else { state.pending.pop_front() }
    }

    fn completed(&self, len: usize) {
        let mut state = self.state.lock().unwrap();
        state.bytes -= len;
        state.items -= 1;
        state.completed += 1;
        drop(state);
        self.changed.notify_all();
    }

    fn check(&self) -> io::Result<()> {
        if self.stopped() { Err(closed()) } else { Ok(()) }
    }

    fn pace(&self, delay: Duration) -> io::Result<()> {
        if !delay.is_zero() {
            let state = self.state.lock().unwrap();
            let _wait = self.changed.wait_timeout_while(state, delay, |_| !self.stopped()).unwrap();
        }
        self.check()
    }

    fn write_bytes<W: Write + ?Sized>(&self, port: &mut W, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            self.check()?;
            match port.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                    // A Write error accepted no bytes from this call. Keep the
                    // lease and retry only this suffix; positive short writes
                    // above are final. Never retry a drain or permanent error.
                    self.pace(WRITE_RETRY_DELAY)?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn packet<W: Write + ?Sized>(
        &self, port: &mut W, bytes: &[u8], translator: &mut Option<NewlineTranslator>,
        slow: Option<Duration>,
    ) -> io::Result<()> {
        for chunk in bytes.chunks(TRANSLATION_CHUNK) {
            self.check()?;
            let translated;
            let data = if let Some(nl) = translator {
                translated = nl.translate(chunk);
                translated.as_slice()
            } else {
                chunk
            };
            if let Some(delay) = slow {
                for byte in data {
                    self.write_bytes(port, std::slice::from_ref(byte))?;
                    self.check()?;
                    port.flush()?;
                    self.pace(delay)?;
                }
            } else {
                self.write_bytes(port, data)?;
            }
        }
        if slow.is_none() {
            self.check()?;
            port.flush()?;
        }
        Ok(())
    }

    fn transmit<W: Write + ?Sized>(
        &self, port: &mut W, bytes: Box<[u8]>, translator: &mut Option<NewlineTranslator>,
        slow: Option<Duration>,
    ) -> bool {
        let len = bytes.len();
        let result = self.packet(port, &bytes, translator, slow);
        // Never release the capacity charge before freeing its backing storage.
        drop(bytes);
        match result {
            Ok(()) => {
                self.completed(len);
                true
            }
            Err(e) => {
                // Do not replay an item after partial device I/O or a drain failure.
                self.stop(false, Some(e));
                false
            }
        }
    }

    pub(super) fn run(&self, mut port: Box<dyn SerialPort>, mode: NewlineMode, slow: Option<Duration>) {
        let mut translator = (mode != NewlineMode::Keep).then(|| NewlineTranslator::new(mode));
        while let Some(packet) = self.next() {
            match packet {
                Packet::Bytes(bytes) => {
                    if !self.transmit(&mut *port, bytes, &mut translator, slow) {
                        break;
                    }
                }
                Packet::Break(duration, done) => {
                    let result = self.check().and_then(|_| {
                        port.set_break()?;
                        let wait = self.pace(duration);
                        // Always clear an asserted break, even after cancellation.
                        let clear = port.clear_break().map_err(io::Error::from);
                        wait.and(clear)
                    });
                    let _ = done.send(result);
                    self.completed(0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn lease(q: &Output) -> Box<[u8]> {
        let Some(Packet::Bytes(data)) = q.next() else { panic!("expected bytes") };
        data
    }

    #[test]
    fn refusal_never_builds_a_packet_and_charges_the_inflight_box() {
        let q = Output::new(5, 2);
        assert_eq!(q.write(b"").unwrap(), 0);
        let refused = |n, kind| {
            assert_eq!(q.admit(n, || panic!("allocated a refused packet")).unwrap_err().kind(), kind);
        };
        refused(6, io::ErrorKind::InvalidInput);
        q.write(b"12345").unwrap();
        let first = lease(&q);
        refused(1, io::ErrorKind::WouldBlock);
        let mut wire = Vec::new();
        assert!(q.transmit(&mut wire, first, &mut None, None));
        q.write(b"6").unwrap();
        let second = lease(&q);
        q.write(b"7").unwrap();
        // Byte capacity remains, but the leased + queued items use both slots.
        refused(1, io::ErrorKind::WouldBlock);
        q.write(b"").unwrap();
        assert!(q.transmit(&mut wire, second, &mut None, None));
        assert!(q.transmit(&mut wire, lease(&q), &mut None, None));
        q.flush().unwrap();
        assert_eq!(wire, b"1234567");
    }

    #[test]
    fn translation_has_one_order_across_buffers_packets_and_protocol_replies() {
        for mode in [NewlineMode::Keep, NewlineMode::Cr, NewlineMode::Lf, NewlineMode::CrLf] {
            let q = Output::default();
            // CRLF straddles the internal scratch boundary and a packet boundary.
            let mut data = vec![b'\n'; TRANSLATION_CHUNK - 1];
            data.extend_from_slice(b"\r\n\x1b[200~\0\xffbody\x1b[201~\r");
            let reply = b"\n\x1b[0n";
            let inputs: [&[u8]; 3] = [&data, reply, b"q"];
            let mut expected = Vec::new();
            let mut oracle = NewlineTranslator::new(mode);
            for input in inputs {
                q.write(input).unwrap();
                expected.extend_from_slice(&oracle.translate(input));
            }
            let mut nl = (mode != NewlineMode::Keep).then(|| NewlineTranslator::new(mode));
            let mut wire = Vec::new();
            for _ in 0..3 {
                assert!(q.transmit(&mut wire, lease(&q), &mut nl, None));
            }
            assert_eq!(wire, expected);
            q.flush().unwrap();
        }
    }

    #[test]
    fn temporary_write_stalls_keep_only_the_unsent_suffix_and_fifo_order() {
        use io::ErrorKind::{BrokenPipe, TimedOut, WouldBlock};
        struct Scripted {
            replies: VecDeque<io::Result<usize>>,
            wire: Vec<u8>,
        }
        impl Write for Scripted {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let n = self.replies.pop_front().unwrap_or(Ok(bytes.len()))?;
                self.wire.extend_from_slice(&bytes[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        for disconnect in [false, true] {
            let q = Output::default();
            q.write(b"first").unwrap();
            q.write(b"second").unwrap();
            let mut port = Scripted {
                replies: [Ok(2), Err(TimedOut.into()), Err(WouldBlock.into()), Ok(1)]
                    .into_iter().collect(),
                wire: Vec::new(),
            };
            if disconnect {
                port.replies.push_back(Err(BrokenPipe.into()));
            }
            let sent = q.transmit(&mut port, lease(&q), &mut None, None);
            if disconnect {
                assert!(!sent);
                assert!(q.input_failed());
                assert!(q.next().is_none());
                assert!(q.flush().is_err());
                assert_eq!(port.wire, b"fir", "no replay or queued tail after a real error");
            } else {
                assert!(sent);
                assert!(q.transmit(&mut port, lease(&q), &mut None, None));
                q.flush().unwrap();
                assert_eq!(port.wire, b"firstsecond");
            }
        }
    }

    struct FailAfter(Vec<u8>, usize);
    impl Write for FailAfter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.1.saturating_sub(self.0.len()));
            if n == 0 { return Err(io::Error::other("injected write failure")); }
            self.0.extend_from_slice(&bytes[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("injected drain failure"))
        }
    }

    #[test]
    fn admitted_partial_or_failed_drain_is_not_replayed_or_replaced() {
        for limit in [0, 2, 4] {
            let q = Output::default();
            let mut wire = FailAfter(vec![], limit);
            q.write(b"abcd").unwrap();
            q.write(b"later").unwrap();
            assert!(!q.transmit(&mut wire, lease(&q), &mut None, None));
            assert_eq!(wire.0, b"abcd"[..limit]);
            assert!(q.input_failed());
            assert_eq!(q.error().unwrap(), if limit == 4 { "injected drain failure" } else { "injected write failure" });
            assert!(q.next().is_none());
            assert_eq!(q.write(b"new").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
            assert!(q.flush().is_err());
            q.stop(true, None);
            assert!(q.input_failed(), "later close must not erase failure");
        }
    }

    #[test]
    fn eof_with_outstanding_input_is_uncertain_but_requested_close_is_not() {
        for (requested, outstanding) in [(true, true), (false, false), (false, true)] {
            let q = Output::default();
            if outstanding { q.write(b"pending").unwrap(); }
            q.stop(requested, None);
            assert_eq!(q.input_failed(), !requested && outstanding);
            assert!(q.next().is_none());
        }
    }

    struct Gate {
        reached: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        sent: Vec<u8>,
        wait_drain: bool,
    }

    impl Write for Gate {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.sent.push(bytes[0]);
            if !self.wait_drain {
                self.reached.send(()).unwrap();
                self.release.recv().unwrap();
            }
            Ok(1)
        }
        fn flush(&mut self) -> io::Result<()> {
            if self.wait_drain {
                self.reached.send(()).unwrap();
                self.release.recv().unwrap();
            } else {
                panic!("flush after cancel");
            }
            Ok(())
        }
    }

    #[test]
    fn close_while_driver_is_blocked_never_waits_for_it_or_emits_a_suffix() {
        for wait_drain in [false, true] {
            let q = Arc::new(Output::new(12, 3));
            q.write(b"first").unwrap();
            let (at, seen) = mpsc::channel();
            let (resume, resumed) = mpsc::channel();
            let workerq = q.clone();
            let work = std::thread::spawn(move || {
                let mut port = Gate { reached: at, release: resumed, sent: vec![], wait_drain };
                let result = workerq.transmit(&mut port, lease(&workerq), &mut None, Some(Duration::ZERO));
                assert!(!result);
                port.sent
            });
            seen.recv_timeout(Duration::from_secs(2)).unwrap();
            q.write(b"second").unwrap();
            let flushq = q.clone();
            let waiter = std::thread::spawn(move || flushq.flush());
            q.stop(true, None);
            assert!(waiter.join().unwrap().is_err());
            resume.send(()).unwrap();
            assert_eq!(work.join().unwrap(), b"f");
            assert!(!q.input_failed());
            assert!(q.next().is_none());
        }
    }

    #[test]
    fn explicit_close_wakes_a_long_pace_and_an_empty_worker() {
        let q = Arc::new(Output::default());
        let (started, seen) = mpsc::channel();
        let (done, completed) = mpsc::channel();
        for pacing in [true, false] {
            let (w, started, done) = (q.clone(), started.clone(), done.clone());
            std::thread::spawn(move || {
                started.send(()).unwrap();
                if pacing {
                    assert_eq!(w.pace(Duration::from_secs(3600)).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
                } else {
                    assert!(w.next().is_none());
                }
                done.send(()).unwrap();
            });
        }
        for _ in 0..2 { seen.recv_timeout(Duration::from_secs(2)).unwrap(); }
        q.stop(true, None);
        for _ in 0..2 { completed.recv_timeout(Duration::from_secs(2)).unwrap(); }
    }
}
