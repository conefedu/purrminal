//! Headless (no GPUI) models behind Purrminal's remote workflows UI.
//!
//! Everything here is plain data plus pure functions or small state
//! machines, so the connection manager, connect flow, SFTP panel and
//! profile editor can be tested without a window.

pub mod catalog;
pub mod editor;
pub mod fileops;
pub mod flow;
pub mod forwards;
pub mod humanize;
pub mod paths;
pub mod quick;
pub mod recents;
pub mod sshconfig;
pub mod transfers;

pub use catalog::{Catalog, CatalogRow, Filter};
pub use flow::{ConnectFlow, ErrorClass, FlowError, FlowEvent, FlowState, ReconnectPolicy, Stage};
pub use quick::{parse_quick, QuickTarget};
pub use recents::{Outcome, Recents};
pub use transfers::{Direction, TransferId, TransferQueue, TransferState};
