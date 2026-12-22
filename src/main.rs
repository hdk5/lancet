//! lancet: minimal launcher and updater for the Arknights PC client.
//!
//! `console` is everything between lancet and its user: the command line, all wording, the
//! progress line and the exit code. The other modules do the work. They know nothing of the
//! console, and tell it what happens as `report` events and `error` types, which carry facts
//! rather than text.

mod api;
mod commands;
mod commit;
mod console;
mod download;
mod error;
mod launch;
mod location;
mod lock;
mod metadata;
mod plan;
mod platform;
mod report;
mod server;
#[cfg(test)]
mod test_util;

fn main() -> std::process::ExitCode {
    console::main()
}
