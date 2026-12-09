//! Test harness for desktop models that require only the Rust standard library.
//! Use `tools/check-desktop-models.sh`. Include production modules, never
//! test-only reimplementations; their colocated tests are the normal app tests.
//! These tests don't start GPUI, open a window or spawn a terminal.
#![allow(dead_code)] // The GUI normally consumes the rest of each module's API.

#[path = "../src/fuzzy.rs"]
mod fuzzy;
#[path = "../src/links.rs"]
mod links;
#[path = "../src/palette.rs"]
mod palette;
#[path = "../src/panes.rs"]
mod panes;
#[path = "../src/smooth_scroll.rs"]
mod smooth_scroll;
#[path = "../src/tabs.rs"]
mod tabs;
#[path = "../src/tab_indicators.rs"]
mod tab_indicators;
#[path = "../src/tearoff.rs"]
mod tearoff;
#[path = "../src/terminal_ime.rs"]
mod terminal_ime;
#[path = "../src/remote/text_field.rs"]
mod text_field;
