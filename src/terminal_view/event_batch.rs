//! Keep a continuously ready pane from monopolizing the foreground executor.

use crate::session::SessionEvent;
use std::{future::poll_fn, task::Poll, time::Instant};

// Budget counts raw notifications, not bytes, time, or rendered frames.
const TURN_LIMIT: usize = 256;

async fn give_up_turn() {
    let mut yielded = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }).await
}

/// Output has already reached the terminal grid. Deliver controls in FIFO order;
/// announce activity once and the latest bell at the end of each captured snapshot.
/// `recv_async` can be immediately ready even after many *small* refills, so the
/// foreground budget spans snapshots, not just one burst.
pub(super) async fn dispatch(
    rx: &flume::Receiver<SessionEvent>,
    mut deliver: impl FnMut(std::vec::Drain<'_, SessionEvent>, bool, Option<Instant>) -> bool,
) {
    let mut scratch = Vec::new();
    let mut remaining = TURN_LIMIT;
    while let Ok(first) = rx.recv_async().await {
        // Interactive traffic usually consists of just one event. Don't detach
        // the channel's empty deque (and throw away its reusable capacity).
        if rx.is_empty() {
            let output = matches!(first, SessionEvent::Wakeup);
            let ended = matches!(first, SessionEvent::Exited);
            let bell = match first {
                SessionEvent::Bell(at) => Some(at),
                ev => { scratch.push(ev); None }
            };
            if !deliver(scratch.drain(..), output, bell) || ended {
                return;
            }
            remaining -= 1;
            if remaining == 0 {
                give_up_turn().await;
                remaining = TURN_LIMIT;
            }
            continue;
        }
        // Swap out the current queue under one lock: new arrivals cannot extend it.
        let mut tail = rx.drain();
        let mut next = Some(first);
        let mut announced = false;
        let mut last_bell: Option<Instant> = None;
        let mut ended = false;
        loop {
            let mut output = false;
            while let Some(ev) = next.take() {
                remaining -= 1;
                match ev {
                    SessionEvent::Bell(at) => last_bell = Some(last_bell.map_or(at, |old| old.max(at))),
                    ev => {
                        output |= matches!(ev, SessionEvent::Wakeup);
                        ended |= matches!(ev, SessionEvent::Exited);
                        scratch.push(ev);
                    }
                }
                next = tail.next();
                if remaining == 0 { break; }
            }
            let done = next.is_none();
            if !deliver(scratch.drain(..), output && !announced, if done { last_bell } else { None }) {
                return;
            }
            announced |= output;
            // Still deliver the rest of the already captured controls if Exited
            // landed just before a slice boundary. Do not wait for another sender.
            if done && ended {
                return;
            }
            if remaining == 0 {
                give_up_turn().await;
                remaining = TURN_LIMIT;
            }
            if done {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{GridSize, test_output_grid};
    use std::{cell::{Cell, RefCell}, future::Future, pin::Pin, task::{Context, Waker}, time::Duration};
    use SessionEvent::*;

    fn poll<F: Future>(f: Pin<&mut F>) -> Poll<F::Output> {
        f.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn ready_queue_yields_even_when_refilled_in_small_snapshots() {
        let (tx, rx) = flume::unbounded();
        tx.send(Wakeup).unwrap();
        let seen = Cell::new(0);
        let mut f = std::pin::pin!(dispatch(&rx, |events, output, bell| {
            assert!(output && bell.is_none());
            assert_eq!(events.count(), 1);
            seen.set(seen.get() + 1);
            if seen.get() == TURN_LIMIT * 2 + 1 { return false; }
            tx.send(Wakeup).unwrap();
            true
        }));
        assert!(poll(f.as_mut()).is_pending());
        assert_eq!(seen.get(), TURN_LIMIT);
        assert!(poll(f.as_mut()).is_pending());
        assert_eq!(seen.get(), TURN_LIMIT * 2);
        assert!(poll(f.as_mut()).is_ready());
    }

    #[test]
    fn ordered_controls_exit_and_latest_bell_survive_slice_boundaries() {
        let (tx, rx) = flume::unbounded();
        let at = Instant::now();
        let latest = at + Duration::from_millis(2);
        for _ in 0..TURN_LIMIT - 3 { tx.send(Wakeup).unwrap(); }
        for ev in [Title("start".into()), Bell(latest), PtyWrite("response".into()), ResetTitle,
            ClipboardStore("selection".into()), RemoteStart(crate::session::RemoteStart::Connected),
            ReadlineDraftChanged, Bell(at), InputFailed, Exited, Title("already queued".into())] {
            tx.send(ev).unwrap();
        }
        let controls = RefCell::new(Vec::new());
        let activity = Cell::new(0);
        let bells = RefCell::new(Vec::new());
        let mut f = std::pin::pin!(dispatch(&rx, |events, output, bell| {
            if output { activity.set(activity.get() + 1); }
            if let Some(at) = bell { bells.borrow_mut().push(at); }
            controls.borrow_mut().extend(events.filter_map(|ev| match ev {
                Wakeup => None, ev => Some(format!("{ev:?}")),
            }));
            true
        }));
        assert!(poll(f.as_mut()).is_pending());
        assert_eq!(controls.borrow().as_slice(), ["Title(\"start\")", "PtyWrite(\"response\")"]);
        assert!(bells.borrow().is_empty());
        assert!(poll(f.as_mut()).is_ready());
        assert_eq!(controls.borrow().as_slice(), [
            "Title(\"start\")", "PtyWrite(\"response\")", "ResetTitle", "ClipboardStore(\"selection\")",
            "RemoteStart(Connected)", "ReadlineDraftChanged", "InputFailed", "Exited", "Title(\"already queued\")",
        ]);
        assert_eq!(activity.get(), 1);
        assert_eq!(*bells.borrow(), [latest]);
    }

    #[test]
    fn exit_on_boundary_drains_snapshot_not_later_refills() {
        let (tx, rx) = flume::unbounded();
        for _ in 1..TURN_LIMIT { tx.send(Wakeup).unwrap(); }
        tx.send(Exited).unwrap();
        tx.send(Title("queued".into())).unwrap();
        let slices = Cell::new(0);
        let mut f = std::pin::pin!(dispatch(&rx, |mut events, output, bell| {
            assert!(bell.is_none());
            if slices.get() == 0 {
                assert!(output);
                assert!(matches!(events.next_back(), Some(Exited)));
                assert_eq!(events.count(), TURN_LIMIT - 1);
                tx.send(Title("after snapshot".into())).unwrap();
            } else {
                assert!(!output);
                assert!(matches!(events.next(), Some(Title(s)) if s == "queued"));
                assert!(events.next().is_none());
            }
            slices.set(slices.get() + 1);
            true
        }));
        assert!(poll(f.as_mut()).is_pending());
        assert!(poll(f.as_mut()).is_ready());
        assert_eq!(slices.get(), 2);
        assert!(matches!(rx.try_recv(), Ok(Title(s)) if s == "after snapshot"));
    }

    #[test]
    fn no_sleep_on_single_events_and_view_drop_stops_the_drain() {
        let (tx, rx) = flume::unbounded();
        tx.send(Title("before".into())).unwrap();
        let calls = Cell::new(0);
        let mut f = std::pin::pin!(dispatch(&rx, |events, output, bell| {
            calls.set(calls.get() + 1);
            assert!(!output && bell.is_none());
            assert_eq!(events.count(), if calls.get() == 1 { 1 } else { TURN_LIMIT - 1 });
            calls.get() < 2
        }));
        assert!(poll(f.as_mut()).is_pending());
        assert_eq!(calls.get(), 1);
        for _ in 0..TURN_LIMIT * 2 { tx.send(ResetTitle).unwrap(); }
        assert!(poll(f.as_mut()).is_ready());
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn one_byte_ansi_unicode_and_protocol_replies_survive_busy_views() {
        use alacritty_terminal::{index::{Column, Line}, term::cell::Flags, vte::ansi::{Color, NamedColor}};
        let (grid, mut write, rx) = test_output_grid(GridSize { cols: 32, rows: 4 });
        let tail = "\x1b]2;done\x07\x1b[31m界e\u{301}\x1b[5n".as_bytes();
        let len = TURN_LIMIT * 2 + tail.len();
        for _ in 0..TURN_LIMIT { write(b"."); write(b"\r"); }
        for byte in tail { write(std::slice::from_ref(byte)); }
        let wakeups = Cell::new(0);
        let replies = RefCell::new(Vec::new());
        let titles = RefCell::new(Vec::new());
        let mut f = std::pin::pin!(dispatch(&rx, |events, _, _| {
            for ev in events {
                match ev {
                    Wakeup => wakeups.set(wakeups.get() + 1),
                    Title(text) => titles.borrow_mut().push(text),
                    PtyWrite(text) => replies.borrow_mut().push(text),
                    other => panic!("unexpected: {other:?}"),
                }
            }
            wakeups.get() < len
        }));
        let mut polls = 1;
        while poll(f.as_mut()).is_pending() { polls += 1; assert!(polls <= 4); }
        assert_eq!(polls, 3);
        assert_eq!(wakeups.get(), len);
        assert_eq!(&*titles.borrow(), &["done"]);
        assert_eq!(&*replies.borrow(), &["\x1b[0n"]);
        let pane = grid.lock().unwrap();
        let row = &pane.grid()[Line(0)];
        assert_eq!(row[Column(0)].c, '界');
        assert_eq!(row[Column(0)].fg, Color::Named(NamedColor::Red));
        assert!(row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(row[Column(2)].c, 'e');
        assert_eq!(row[Column(2)].zerowidth(), Some(&['\u{301}'][..]));
        assert_eq!(pane.content_revision(), len as u64);
    }

    // A real parser queues a notification per byte. Time only dispatch (not
    // parsing, rendering, window events or wall-clock input latency). The old
    // receiver loop here is a pre-change reference for this opt-in CPU probe.
    #[test]
    #[ignore = "manual CPU timing; run optimized with --ignored --nocapture"]
    fn dispatch_cpu_probe() {
        use std::hint::black_box;
        fn run(bounded: bool) -> (usize, Duration, Duration) {
            let (_grid, mut write, rx) = test_output_grid(GridSize { cols: 80, rows: 24 });
            let line = b"\x1b[31mwarn\x1b[0m: cache miss\r\n";
            for _ in 0..1024 { for b in line { write(std::slice::from_ref(b)); } }
            let expected = rx.len();
            assert_eq!(expected, 1024 * line.len());
            let n = Cell::new(0usize);
            let consume = |ev: SessionEvent| {
                assert!(matches!(black_box(ev), Wakeup));
                n.set(n.get() + 1);
            };
            let t = Instant::now();
            if !bounded {
                let mut batch = vec![rx.try_recv().unwrap()];
                batch.extend(rx.try_iter());
                black_box(batch.iter().any(|ev| matches!(ev, Exited)));
                black_box(batch.iter().any(|ev| matches!(ev, Wakeup)));
                for ev in batch { consume(ev); }
                let d = t.elapsed();
                assert_eq!(n.get(), expected);
                return (n.get(), d, d);
            }
            let mut f = std::pin::pin!(dispatch(&rx, |events, output, bell| {
                black_box((output, bell));
                for ev in events { consume(ev); }
                n.get() < expected
            }));
            assert!(poll(f.as_mut()).is_pending());
            let first = t.elapsed();
            let first_n = n.get();
            while poll(f.as_mut()).is_pending() {}
            let total = t.elapsed();
            assert_eq!(n.get(), expected);
            assert_eq!(first_n, TURN_LIMIT);
            (first_n, first, total)
        }
        let mut first = [Vec::new(), Vec::new()];
        let mut total = [Vec::new(), Vec::new()];
        let mut work = [0; 2];
        for i in 0..11 {
            for b in [i % 2, 1 - i % 2] {
                let (count, f, t) = run(b != 0);
                work[b] = count;
                if i > 1 { first[b].push(f); total[b].push(t); }
            }
        }
        for samples in first.iter_mut().chain(total.iter_mut()) { samples.sort_unstable(); }
        eprintln!("dispatch (old -> bounded), median first poll: {:?} -> {:?} ({work:?} raw events); total {:?} -> {:?}",
            first[0][4], first[1][4], total[0][4], total[1][4]);
    }
}
