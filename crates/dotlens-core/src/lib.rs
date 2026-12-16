//! The dotlens engine. No UI code: the CLI, TUI and desktop app all call into this crate.

pub mod env;
pub mod error;

pub use env::{Clock, Env, FixedClock, SystemClock};
pub use error::{Error, Result};
