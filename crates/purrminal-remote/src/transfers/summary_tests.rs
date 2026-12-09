use super::{Direction, TransferQueue, TransferState};

// Previous pair of header queries. Keep the same f32 conversion order, so
// comparison here is exact rather than a tolerance around a different ratio.
fn two_pass(queue: &TransferQueue) -> (usize, Option<f32>) {
    let active = queue.active();
    let rows: Vec<_> = queue.items.iter().filter(|row| !row.state.finished()).collect();
    let (bytes, total) = rows.iter().fold((0u64, 0u64), |(bytes, total), row| {
        (bytes + row.transferred, total + row.total.max(row.transferred))
    });
    (active, (!rows.is_empty()).then(|| if total == 0 { 0.0 } else { bytes as f32 / total as f32 }))
}

fn queue_with_history(finished: usize, live: usize) -> TransferQueue {
    let mut queue = TransferQueue::default();
    for i in 0..finished + live {
        queue.push(Direction::Upload, "local".into(), "remote".into());
        let row = queue.items.last_mut().unwrap();
        row.total = ((17 * i) % 251) as u64 * 4096;
        row.transferred = row.total / 2;
        if i < finished {
            row.state = match i % 3 {
                0 => TransferState::Done { elapsed_ms: 1 },
                1 => TransferState::Cancelled,
                _ => TransferState::Failed(String::new()),
            };
        } else if i % 3 != 0 {
            row.state = TransferState::Running;
        } else {
            row.total = 0;
            row.transferred = 0;
        }
    }
    queue
}

#[test]
fn header_tracks_zero_totals_progress_finish_reorder_and_clear() {
    let mut queue = TransferQueue::default();
    let check = |q: &TransferQueue, want| {
        assert_eq!(q.summary(), want);
        assert_eq!(q.summary(), two_pass(q));
        assert_eq!(q.overall(), want.1);
    };
    check(&queue, (0, None));
    let a = queue.push(Direction::Upload, "alpha".into(), "alpha".into());
    let b = queue.push(Direction::Download, "beta".into(), "beta".into());
    check(&queue, (2, Some(0.0)));
    queue.progress(a, 0, "alpha", 0, 100, 0);
    queue.progress(a, 1000, "alpha", 25, 100, 0);
    // An unknown total with observed bytes contributes the observed bytes to
    // both sums; a simple mean of row fractions would disagree.
    queue.progress(b, 1000, "beta", 50, 0, 0);
    check(&queue, (2, Some(0.5)));
    queue.cancel(b);
    check(&queue, (1, Some(0.25)));
    queue.items.reverse();
    queue.clear_finished();
    check(&queue, (1, Some(0.25)));
    assert_eq!((queue.items[0].rate, queue.items[0].eta_secs()), (25.0, Some(3)));
    queue.finish(a, 2000, Ok(100));
    check(&queue, (0, None));
}

#[test]
fn header_includes_all_live_rows_not_just_the_six_displayed() {
    for finished in [0, 1, 6, 37, 4096] {
        for live in [0, 1, 6, 7, 64] {
            let mut q = queue_with_history(finished, live);
            let want = two_pass(&q);
            assert_eq!(want.0, live);
            assert_eq!(q.summary(), want);
            q.items.reverse();
            assert_eq!(q.summary(), want);
            q.clear_finished();
            assert_eq!(q.summary(), want);
        }
    }
}

#[test]
fn header_handles_totals_wider_than_one_transfer() {
    let mut q = queue_with_history(0, 2);
    for (i, row) in q.items.iter_mut().enumerate() {
        row.state = TransferState::Running;
        row.total = u64::MAX;
        row.transferred = if i == 0 { u64::MAX } else { 0 };
    }
    assert_eq!(q.summary(), (2, Some(0.5)));
}

#[test]
#[ignore = "explicit optimized transfer-header model benchmark"]
fn compare_transfer_header_summaries() {
    use std::{hint::black_box, time::Instant};
    for (finished, live) in [(0, 6), (4096, 0), (4096, 6), (4096, 256)] {
        let q = queue_with_history(finished, live);
        assert_eq!(q.summary(), two_pass(&q));
        let iterations = if finished == 0 { 16384 } else { 256 };
        let mut samples: [Vec<f64>; 2] = Default::default();
        for round in 0..9 {
            for mode in [round % 2, (round + 1) % 2] {
                let start = Instant::now();
                for _ in 0..iterations {
                    black_box(if mode == 0 { two_pass(black_box(&q)) } else { black_box(&q).summary() });
                }
                samples[mode].push(start.elapsed().as_nanos() as f64 / iterations as f64);
            }
        }
        for s in &mut samples { s.sort_by(f64::total_cmp); }
        eprintln!("transfer header ({finished} finished + {live} live): two-pass {:.2}, fused {:.2} ns",
            samples[0][4], samples[1][4]);
    }
}
