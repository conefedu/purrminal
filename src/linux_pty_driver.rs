//! Local Linux PTY transport. Both directions share one nonblocking master,
//! and a separate doorbell interrupts poll when input or cancellation arrives.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, BorrowedFd, RawFd},
        unix::net::UnixStream,
    },
};

use crate::pty_admission::{Drain, Work};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    Eof,
    Cancelled,
}

pub(crate) struct Driver {
    master: File,
    wake: UnixStream,
}

impl Driver {
    /// Prepare the I/O descriptor before starting its local PTY child. The
    /// caller retains the original descriptor for resize. Do not also take a
    /// portable-pty writer: its Unix destructor may send newline plus VEOF.
    pub(crate) fn new(
        master: &dyn portable_pty::MasterPty,
        wake: UnixStream,
    ) -> io::Result<Self> {
        wake.set_nonblocking(true)?;
        let raw = master.as_raw_fd().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Unsupported, "local Linux master has no file descriptor")
        })?;
        // SAFETY: the borrowed MasterPty keeps raw alive through duplication.
        let io = unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned()?;
        let fd = io.as_raw_fd();
        // SAFETY: the owned descriptor is valid throughout both calls.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { master: File::from(io), wake })
    }

    /// Run on a worker, not on the UI. Poll reads and writes fairly, and do not
    /// hold an admission lock across a syscall or the output callback. Keep the
    /// FIFO lease charged until the last byte has been accepted by the kernel.
    pub(crate) fn run(
        mut self,
        drain: &mut Drain,
        cancelled: impl Fn() -> bool,
        mut on_output: impl FnMut(&[u8]),
        mut on_input_failed: impl FnMut(),
    ) -> io::Result<Exit> {
        let mut buffer = [0; 32 * 1024];
        let mut doorbell = [0; 128];
        let mut work = None;
        let mut offset = 0usize;

        loop {
            if cancelled() {
                return Ok(Exit::Cancelled);
            }
            if work.is_none() {
                work = drain.try_next();
                offset = 0;
            }
            let Some((pty_events, wake_events)) = poll_pair(
                self.master.as_raw_fd(),
                self.wake.as_raw_fd(),
                work.is_some(),
            )? else {
                // An interrupt must recheck cancellation/admission before repolling.
                continue;
            };
            if cancelled() {
                return Ok(Exit::Cancelled);
            }
            if (pty_events | wake_events) & libc::POLLNVAL != 0 {
                return Err(io::Error::other("invalid local PTY poll descriptor"));
            }
            if wake_events & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                match self.wake.read(&mut doorbell) {
                    Ok(0) => return Ok(Exit::Cancelled),
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock
                        && wake_events & (libc::POLLHUP | libc::POLLERR) == 0 => {}
                    Err(e) => return Err(e),
                }
            }

            let hanging_up = pty_events & libc::POLLHUP != 0;
            let errored = pty_events & libc::POLLERR != 0;
            if pty_events & libc::POLLIN != 0 || hanging_up || errored {
                // Do not report EOF simply because poll signaled HUP: Linux can
                // report readable child output and HUP together. Consume data
                // first, then return when the read actually runs dry.
                match self.master.read(&mut buffer) {
                    Ok(0) => {
                        if abandon_input(drain, &mut work) { on_input_failed(); }
                        return Ok(Exit::Eof);
                    },
                    Ok(n) => on_output(&buffer[..n]),
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                        if abandon_input(drain, &mut work) { on_input_failed(); }
                        return Ok(Exit::Eof);
                    },
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock && hanging_up => {
                        if abandon_input(drain, &mut work) { on_input_failed(); }
                        return Ok(Exit::Eof);
                    },
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock && !errored => {}
                    Err(e) => return Err(e),
                }
            }
            // On hang-up/error, finish reading any remaining output before
            // retiring. Do not let a failing write interrupt that drain.
            if hanging_up || errored || pty_events & libc::POLLOUT == 0 {
                continue;
            }
            let Some(front) = work.as_ref() else { continue; };
            if cancelled() { return Ok(Exit::Cancelled); }
            if front.cancelled() {
                abandon_input(drain, &mut work);
                continue;
            }
            // Admission never leases an empty packet. Short successful writes
            // advance the offset; EAGAIN merely returns to waiting. A close
            // racing this nonblocking syscall cannot unsend accepted bytes.
            let bytes = front.bytes();
            let end = bytes.len().min(offset.saturating_add(32 * 1024));
            match self.master.write(&bytes[offset..end]) {
                Ok(0) => {
                    abandon_input(drain, &mut work);
                    on_input_failed();
                },
                Ok(n) => {
                    offset += n;
                    if offset == bytes.len() {
                        work.take().expect("current lease").complete();
                    }
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => {}
                Err(e) => {
                    // A write can fail after poll signaled writability, for
                    // example as the slave exits. Stop input but still drain
                    // the final output before signaling EOF.
                    log::warn!("local PTY input write failed: {e}");
                    abandon_input(drain, &mut work);
                    on_input_failed();
                }
            }
        }
    }
}

fn abandon_input(drain: &Drain, work: &mut Option<Work>) -> bool {
    let report = drain.close();
    drop(work.take());
    report.discarded_bytes != 0 || report.in_flight_request_bytes != 0
}

/// Positive readiness or an interrupted poll. The caller keeps both owners
/// live until after this call and uses level-triggered readiness.
fn poll_pair(
    master: RawFd,
    wake: RawFd,
    writable: bool,
) -> io::Result<Option<(libc::c_short, libc::c_short)>> {
    let mut fds = [
        libc::pollfd {
            fd: master,
            events: libc::POLLIN | if writable { libc::POLLOUT } else { 0 },
            revents: 0,
        },
        libc::pollfd { fd: wake, events: libc::POLLIN, revents: 0 },
    ];
    // SAFETY: two initialized pollfd entries, kept alive across the syscall.
    let status = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
    if status >= 0 {
        return Ok(Some((fds[0].revents, fds[1].revents)));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        Ok(None)
    } else {
        Err(error)
    }
}
