//! hogwatch-core: pure, deterministic rules that turn raw process facts into "who is this and is it
//! misbehaving". No OS calls live here; `hogwatch-engine` collects the live facts.

#![forbid(unsafe_code)]

mod classify;
mod flags;
pub mod types;
mod wrappers;

pub use classify::{classify, join_cmdline};
pub use flags::{dynamic_process_flags, group_flags, process_flags, static_process_flags};
pub use types::*;
