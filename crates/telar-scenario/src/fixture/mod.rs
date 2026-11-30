//! Test-only trail fixtures, behind the `fixture` feature that only dev-dependencies enable.
mod lib;

pub use self::lib::{Stdio, installation, run, write_trail};
