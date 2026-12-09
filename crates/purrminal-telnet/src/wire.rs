//! Read and write one nonblocking TCP socket. Readiness and local close are
//! separate wake sources: finishing a local disconnect never needs more bytes
//! or a FIN from the peer, nor a timeout on an otherwise healthy idle session.
use async_io::Async;
use event_listener::Event;
use futures_lite::future;
use std::future::Future;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Wire {
    stream: Async<TcpStream>,
    closing: AtomicBool,
    wake: Event,
}

impl Wire {
    pub(super) fn new(stream: TcpStream) -> io::Result<Self> {
        Ok(Self { stream: Async::new(stream)?, closing: AtomicBool::new(false), wake: Event::new() })
    }

    pub(super) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    fn ensure_open(&self) -> io::Result<()> {
        if self.is_closing() { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(()) }
    }

    fn wake_waiters(&self) -> bool {
        if self.closing.swap(true, Ordering::AcqRel) { return false; }
        self.wake.notify(usize::MAX);
        true
    }

    pub(super) fn close(&self) {
        if self.wake_waiters() {
            let _ = self.stream.get_ref().shutdown(Shutdown::Both);
        }
    }

    async fn until_close<T>(&self, op: impl Future<Output = io::Result<T>>) -> io::Result<T> {
        self.ensure_open()?;
        // The common ready path needs no listener. If the I/O parks,
        // register for broadcast *before* rechecking the sticky close flag.
        future::or(op, async {
            let listener = self.wake.listen();
            if !self.is_closing() { listener.await; }
            Err(io::ErrorKind::BrokenPipe.into())
        }).await
    }

    pub(super) fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        future::block_on(self.until_close(self.stream.read_with(|mut s| {
            self.ensure_open()?;
            s.read(buf)
        })))
    }

    pub(super) fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        future::block_on(self.until_close(async {
            while !bytes.is_empty() {
                // Recheck after each short write / Interrupted / readiness wake.
                // Never replay a prefix if cancellation wins mid-frame.
                match self.stream.write_with(|mut s| {
                    self.ensure_open()?;
                    s.write(bytes)
                }).await {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => bytes = &bytes[n..],
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::pin::pin;
    use std::sync::{mpsc, Arc};
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    struct Notice(mpsc::Sender<()>);
    impl Wake for Notice {
        fn wake(self: Arc<Self>) { let _ = self.0.send(()); }
    }

    fn notice() -> (Waker, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        (Waker::from(Arc::new(Notice(tx))), rx)
    }

    #[test]
    fn local_close_wakes_registered_waiters_without_a_socket_event() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let wire = Wire::new(TcpStream::connect(listener.local_addr().unwrap()).unwrap()).unwrap();
        let (_silent_peer, _) = listener.accept().unwrap();
        let mut byte = [0; 1];
        let mut read = pin!(wire.until_close(wire.stream.read_with(|mut s| s.read(&mut byte))));
        // A second parked operation models an indefinitely backpressured write,
        // without relying on the size of either OS's TCP buffers.
        let mut stalled = pin!(wire.until_close(future::pending::<io::Result<usize>>()));
        let (read_waker, read_wakes) = notice();
        let (send_waker, send_wakes) = notice();
        let mut rcx = Context::from_waker(&read_waker);
        let mut scx = Context::from_waker(&send_waker);
        assert!(read.as_mut().poll(&mut rcx).is_pending());
        assert!(stalled.as_mut().poll(&mut scx).is_pending());

        assert!(wire.wake_waiters()); // intentionally do NOT shut down the socket
        assert!(!wire.wake_waiters());
        let wait = Duration::from_secs(3);
        read_wakes.recv_timeout(wait).expect("idle receive was not woken");
        send_wakes.recv_timeout(wait).expect("second waiter was not woken");
        for p in [read.as_mut().poll(&mut rcx), stalled.as_mut().poll(&mut scx)] {
            assert!(matches!(p, Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::BrokenPipe));
        }
        assert_eq!(wire.write_all(b"late").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }
}
