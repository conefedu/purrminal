//! SFTP transfer queue model: progress rows with smoothed rate and ETA.

use std::path::PathBuf;

pub type TransferId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransferState {
    Queued,
    Running,
    Done { elapsed_ms: u64 },
    Failed(String),
    Cancelled,
}

impl TransferState {
    pub fn finished(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Failed(_) | Self::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transfer {
    pub id: TransferId,
    pub direction: Direction,
    pub local: PathBuf,
    pub remote: String,
    /// File currently moving (for recursive transfers).
    pub current: String,
    pub files_done: usize,
    pub transferred: u64,
    pub total: u64,
    pub state: TransferState,
    started_ms: Option<u64>,
    last: Option<(u64, u64)>,
    /// Exponentially smoothed bytes/second.
    pub rate: f64,
    done_bytes: u64,
    done_total: u64,
    file_bytes: u64,
    file_total: u64,
}

impl Transfer {
    /// The name shown on the row.
    pub fn name(&self) -> String {
        let p = match self.direction {
            Direction::Upload => self.local.file_name().map(|n| n.to_string_lossy().into_owned()),
            Direction::Download => self.remote.rsplit('/').find(|s| !s.is_empty()).map(Into::into),
        };
        p.unwrap_or_else(|| self.remote.clone())
    }

    /// 0.0 ..= 1.0 (unknown size counts as 0 until done).
    pub fn fraction(&self) -> f32 {
        match self.state {
            TransferState::Done { .. } => 1.0,
            _ if self.total == 0 => 0.0,
            _ => (self.transferred as f64 / self.total as f64).clamp(0.0, 1.0) as f32,
        }
    }

    pub fn eta_secs(&self) -> Option<u64> {
        if self.state != TransferState::Running || self.rate < 1.0 || self.total < self.transferred {
            return None;
        }
        Some(((self.total - self.transferred) as f64 / self.rate).ceil() as u64)
    }
}

#[derive(Clone, Debug, Default)]
pub struct TransferQueue {
    pub items: Vec<Transfer>,
    next: TransferId,
}

const SMOOTHING: f64 = 0.3;

impl TransferQueue {
    pub fn push(&mut self, direction: Direction, local: PathBuf, remote: String) -> TransferId {
        self.next += 1;
        let id = self.next;
        self.items.push(Transfer {
            id,
            direction,
            current: remote.clone(),
            local,
            remote,
            files_done: 0,
            transferred: 0,
            total: 0,
            state: TransferState::Queued,
            started_ms: None,
            last: None,
            rate: 0.0,
            done_bytes: 0,
            done_total: 0,
            file_bytes: 0,
            file_total: 0,
        });
        id
    }

    pub fn get(&self, id: TransferId) -> Option<&Transfer> {
        self.items.iter().find(|t| t.id == id)
    }

    fn get_mut(&mut self, id: TransferId) -> Option<&mut Transfer> {
        self.items.iter_mut().find(|t| t.id == id)
    }

    /// Progress for the file currently moving. For recursive transfers the
    /// per-file numbers restart; totals accumulate across files.
    pub fn progress(&mut self, id: TransferId, now_ms: u64, file: &str, transferred: u64, total: u64, files_done: usize) {
        let Some(t) = self.get_mut(id) else { return };
        if t.state.finished() {
            return;
        }
        if t.state == TransferState::Queued {
            t.state = TransferState::Running;
            t.started_ms = Some(now_ms);
        }
        if t.current != file {
            t.done_bytes += t.file_bytes;
            t.done_total += t.file_total.max(t.file_bytes);
            t.current = file.to_string();
        }
        t.file_bytes = transferred;
        t.file_total = total;
        let abs = t.done_bytes + transferred;
        if let Some((lt, lb)) = t.last {
            let dt = now_ms.saturating_sub(lt);
            if dt >= 50 {
                let inst = abs.saturating_sub(lb) as f64 * 1000.0 / dt as f64;
                t.rate = if t.rate == 0.0 { inst } else { t.rate * (1.0 - SMOOTHING) + inst * SMOOTHING };
                t.last = Some((now_ms, abs));
            }
        } else {
            t.last = Some((now_ms, abs));
        }
        t.transferred = abs;
        t.total = t.done_total + total;
        t.files_done = files_done;
    }

    pub fn finish(&mut self, id: TransferId, now_ms: u64, result: Result<u64, String>) {
        let Some(t) = self.get_mut(id) else { return };
        t.state = match result {
            Ok(bytes) => {
                t.transferred = bytes.max(t.transferred);
                t.total = t.total.max(t.transferred);
                TransferState::Done { elapsed_ms: now_ms.saturating_sub(t.started_ms.unwrap_or(now_ms)) }
            }
            Err(e) if e.contains("cancelled") => TransferState::Cancelled,
            Err(e) => TransferState::Failed(e),
        };
    }

    pub fn cancel(&mut self, id: TransferId) {
        if let Some(t) = self.get_mut(id) {
            if !t.state.finished() {
                t.state = TransferState::Cancelled;
            }
        }
    }

    pub fn clear_finished(&mut self) {
        self.items.retain(|t| !t.state.finished());
    }

    pub fn active(&self) -> usize {
        self.items.iter().filter(|t| !t.state.finished()).count()
    }

    /// Number of unfinished transfers and their byte-weighted fraction, for
    /// the queue header. Count queued rows even when no size is known yet.
    pub fn summary(&self) -> (usize, Option<f32>) {
        // Two individually valid u64 counters need not sum to a u64.
        let (mut active, mut done, mut total) = (0, 0u128, 0u128);
        for row in &self.items {
            if !row.state.finished() {
                active += 1;
                done += u128::from(row.transferred);
                total += u128::from(row.total.max(row.transferred));
            }
        }
        let overall = (active != 0).then(|| if total == 0 { 0.0 } else { done as f32 / total as f32 });
        (active, overall)
    }

    /// Aggregate fraction across unfinished transfers (for the header meter).
    pub fn overall(&self) -> Option<f32> {
        self.summary().1
    }
}

#[cfg(test)]
mod summary_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_file_rate_eta_and_done() {
        let mut q = TransferQueue::default();
        let id = q.push(Direction::Upload, "/tmp/a.bin".into(), "/srv/a.bin".into());
        assert_eq!(q.get(id).unwrap().name(), "a.bin");
        assert_eq!(q.get(id).unwrap().state, TransferState::Queued);
        q.progress(id, 0, "/srv/a.bin", 0, 10_000, 0);
        q.progress(id, 1000, "/srv/a.bin", 1000, 10_000, 0);
        let t = q.get(id).unwrap();
        assert_eq!(t.state, TransferState::Running);
        assert_eq!(t.rate, 1000.0);
        assert_eq!(t.eta_secs(), Some(9));
        assert!((t.fraction() - 0.1).abs() < 1e-6);
        q.progress(id, 2000, "/srv/a.bin", 3000, 10_000, 0);
        let t = q.get(id).unwrap();
        assert!((t.rate - (1000.0 * 0.7 + 2000.0 * 0.3)).abs() < 1e-6);
        assert_eq!(q.overall(), Some(0.3));
        q.finish(id, 5000, Ok(10_000));
        let t = q.get(id).unwrap();
        assert_eq!(t.state, TransferState::Done { elapsed_ms: 5000 });
        assert_eq!(t.fraction(), 1.0);
        assert_eq!(t.eta_secs(), None);
        assert_eq!(q.overall(), None);
        q.clear_finished();
        assert!(q.items.is_empty());
    }

    #[test]
    fn recursive_accumulates_across_files() {
        let mut q = TransferQueue::default();
        let id = q.push(Direction::Download, "/home/me/site".into(), "/var/www/site/".into());
        assert_eq!(q.get(id).unwrap().name(), "site");
        q.progress(id, 0, "/var/www/site/a", 0, 100, 0);
        q.progress(id, 100, "/var/www/site/a", 100, 100, 0);
        q.progress(id, 200, "/var/www/site/b", 0, 50, 1);
        q.progress(id, 300, "/var/www/site/b", 25, 50, 1);
        let t = q.get(id).unwrap();
        assert_eq!((t.transferred, t.total, t.files_done), (125, 150, 1));
        assert_eq!(t.current, "/var/www/site/b");
    }

    #[test]
    fn failure_and_cancel() {
        let mut q = TransferQueue::default();
        let a = q.push(Direction::Upload, "/x".into(), "/y".into());
        let b = q.push(Direction::Upload, "/x2".into(), "/y2".into());
        let c = q.push(Direction::Upload, "/x3".into(), "/y3".into());
        q.finish(a, 1, Err("sftp: permission denied".into()));
        q.finish(b, 1, Err("transfer cancelled".into()));
        q.cancel(c);
        assert_eq!(q.get(a).unwrap().state, TransferState::Failed("sftp: permission denied".into()));
        assert_eq!(q.get(b).unwrap().state, TransferState::Cancelled);
        assert_eq!(q.get(c).unwrap().state, TransferState::Cancelled);
        // Late progress after cancel is ignored.
        q.progress(c, 5, "/y3", 10, 10, 0);
        assert_eq!(q.get(c).unwrap().state, TransferState::Cancelled);
        assert_eq!(q.active(), 0);
    }
}
