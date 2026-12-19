//! The page copies through egui, which asks the browser.
use std::io;

pub fn copy(_: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
