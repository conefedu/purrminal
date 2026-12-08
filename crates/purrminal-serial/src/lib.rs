//! Serial port sessions for purrminal, in the shared
//! reader/writer/control shape of `purrminal-session`.
//!
//! Maps Tabby's serial profile options: baud rate, data/stop bits, parity,
//! RTS/CTS or XON/XOFF flow control, input/output newline translation and
//! "slow send" (one byte at a time, for devices without flow control).

mod discovery;
pub use discovery::{scan_devices, ScanError};
mod output;
pub use output::SERIAL_INPUT_BYTES;
use output::Output;

use serialport::{DataBits, FlowControl, SerialPort, StopBits};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use purrminal_config::stop_bits::StopBits as CfgStopBits;
use purrminal_config::{Newlines, Parity as CfgParity, SerialOptions};
use purrminal_session::{
    ChunkReader, NewlineMode, NewlineTranslator, SessionControl, SessionParts, SessionState,
};

#[derive(Debug, thiserror::Error)]
pub enum SerialError {
    #[error("no serial port configured")]
    NoPort,
    #[error("unsupported setting: {0}")]
    Unsupported(String),
    #[error("serial port error: {0}")]
    Port(#[from] serialport::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug)]
pub struct SerialConfig {
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: DataBits,
    pub stop_bits: StopBits,
    pub parity: serialport::Parity,
    pub flow_control: FlowControl,
    pub input_newlines: NewlineMode,
    pub output_newlines: NewlineMode,
    pub slow_send: bool,
    /// Delay between bytes when `slow_send` is on.
    pub slow_send_delay: Duration,
}

impl SerialConfig {
    pub fn new(port: impl Into<String>, baud_rate: u32) -> Self {
        Self {
            port: port.into(),
            baud_rate,
            data_bits: DataBits::Eight,
            stop_bits: StopBits::One,
            parity: serialport::Parity::None,
            flow_control: FlowControl::None,
            input_newlines: NewlineMode::Keep,
            output_newlines: NewlineMode::Keep,
            slow_send: false,
            slow_send_delay: Duration::from_millis(2),
        }
    }

    pub fn from_profile(o: &SerialOptions) -> Result<Self, SerialError> {
        if o.port.is_empty() {
            return Err(SerialError::NoPort);
        }
        let mut c = Self::new(o.port.clone(), o.baudrate);
        c.data_bits = match o.databits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            8 => DataBits::Eight,
            n => return Err(SerialError::Unsupported(format!("{n} data bits"))),
        };
        c.stop_bits = match o.stopbits {
            CfgStopBits::One => StopBits::One,
            CfgStopBits::Two => StopBits::Two,
            CfgStopBits::OnePointFive => {
                return Err(SerialError::Unsupported("1.5 stop bits".into()))
            }
        };
        c.parity = match o.parity {
            CfgParity::None => serialport::Parity::None,
            CfgParity::Even => serialport::Parity::Even,
            CfgParity::Odd => serialport::Parity::Odd,
            p => return Err(SerialError::Unsupported(format!("{p:?} parity"))),
        };
        c.flow_control = if o.rtscts {
            FlowControl::Hardware
        } else if o.xon || o.xoff {
            FlowControl::Software
        } else {
            FlowControl::None
        };
        c.input_newlines = newline_mode(o.input_newlines);
        c.output_newlines = newline_mode(o.output_newlines);
        c.slow_send = o.slow_send;
        Ok(c)
    }
}

fn newline_mode(n: Newlines) -> NewlineMode {
    match n {
        Newlines::Cr => NewlineMode::Cr,
        Newlines::Lf => NewlineMode::Lf,
        Newlines::Crlf => NewlineMode::CrLf,
        Newlines::Strip => NewlineMode::Strip,
        Newlines::ImplicitCr => NewlineMode::ImplicitCr,
        Newlines::ImplicitLf => NewlineMode::ImplicitLf,
        Newlines::Keep | Newlines::Implicit => NewlineMode::Keep,
    }
}

/// Compatibility helper: unlike [`scan_devices`], this cannot distinguish an
/// empty list from an unavailable OS enumerator.
pub fn available_ports() -> Vec<String> {
    scan_devices().unwrap_or_default()
}

struct Shared {
    output: Output,
    workers: AtomicU8,
    state: SessionState,
}

impl Shared {
    fn worker_done(&self) {
        if self.workers.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.state.mark_closed();
        }
    }
}

// Worker threads retain Shared, never Owner. Dropping both public handles
// interrupts an idle or paced connection, even when no more data arrives.
struct Owner(Arc<Shared>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.output.stop(true, None);
    }
}

pub struct SerialSession {
    reader: Option<ChunkReader>,
    writer: SerialWriter,
    control: SerialControl,
}

impl SerialSession {
    pub fn open(cfg: SerialConfig) -> Result<Self, SerialError> {
        let port = serialport::new(&cfg.port, cfg.baud_rate)
            .data_bits(cfg.data_bits)
            .stop_bits(cfg.stop_bits)
            .parity(cfg.parity)
            .flow_control(cfg.flow_control)
            .timeout(Duration::from_millis(100))
            .open()?;
        let read_port = port.try_clone()?;
        let shared = Arc::new(Shared {
            output: Output::default(),
            workers: AtomicU8::new(2),
            state: SessionState::new(),
        });
        let owner = Arc::new(Owner(shared.clone()));
        let output = shared.clone();
        let slow = cfg.slow_send.then_some(cfg.slow_send_delay);
        std::thread::Builder::new()
            .name("serial-write".into())
            .spawn(move || {
                output.output.run(port, cfg.output_newlines, slow);
                output.worker_done();
            })?;
        let (tx, reader) = ChunkReader::new();
        let input_nl = NewlineTranslator::new(cfg.input_newlines);
        // If spawning fails, the local Owner drops and wakes the output thread.
        std::thread::Builder::new()
            .name("serial-read".into())
            .spawn(move || read_loop(read_port, shared, tx, input_nl))?;
        Ok(Self {
            reader: Some(reader),
            writer: SerialWriter { owner: owner.clone() },
            control: SerialControl { owner },
        })
    }

    pub fn take_reader(&mut self) -> Option<ChunkReader> {
        self.reader.take()
    }
    pub fn writer(&self) -> SerialWriter {
        self.writer.clone()
    }
    pub fn control(&self) -> SerialControl {
        self.control.clone()
    }
    pub fn into_parts(mut self) -> SessionParts {
        SessionParts {
            reader: Box::new(self.reader.take().expect("reader taken")),
            writer: Box::new(self.writer),
            control: Arc::new(self.control),
        }
    }
}

fn read_loop(
    mut port: Box<dyn SerialPort>,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
    mut nl: NewlineTranslator,
) {
    let mut buf = [0u8; 4096];
    let mut read_error = None;
    while !shared.output.stopped() {
        match port.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let data = nl.translate(&buf[..n]);
                if !data.is_empty() && tx.send(data).is_err() {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => {
                // e.g. EIO when the device (or the other pty end) goes away.
                read_error = Some(e);
                break;
            }
        }
    }
    // Publish failure/uncertain outstanding input *before* the sender drops:
    // the pane checks this status immediately upon reader EOF.
    shared.output.stop(false, read_error);
    drop(port);
    shared.worker_done();
}

/// The nonblocking write accepts one entire FIFO packet, or refuses it
/// without sending any of that packet. Success is **not** a device receipt.
/// Use `flush` off the UI thread to wait for preceding accepted packets.
#[derive(Clone)]
pub struct SerialWriter {
    owner: Arc<Owner>,
}

impl Write for SerialWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.owner.0.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.owner.0.output.flush()
    }
}

#[derive(Clone)]
pub struct SerialControl {
    owner: Arc<Owner>,
}

impl SerialControl {
    /// Queue a break at a packet boundary and wait for completion. This
    /// synchronous control (like explicit flush) belongs off the UI thread.
    pub fn send_break(&self, dur: Duration) -> Result<(), SerialError> {
        Ok(self.owner.0.output.send_break(dur)?)
    }
    pub fn error(&self) -> Option<String> {
        self.owner.0.output.error()
    }
}

impl SessionControl for SerialControl {
    fn resize(&self, _cols: u16, _rows: u16) {}
    fn close(&self) {
        self.owner.0.output.stop(true, None);
    }
    fn is_closed(&self) -> bool {
        self.owner.0.state.is_closed()
    }
    fn wait_closed(&self, timeout: Duration) -> bool {
        self.owner.0.state.wait_closed(timeout)
    }
    fn input_limit(&self) -> Option<usize> {
        Some(SERIAL_INPUT_BYTES)
    }
    fn input_failed(&self) -> bool {
        self.owner.0.output.input_failed()
    }
}
