//! Clean Language WASM runner for scripts and CLI programs. The binary in
//! `main.rs` is the entry point; the library exposes the runner so tests can
//! check a compiled module's imports against the host functions it links.

pub mod command_line;
pub mod runner;
