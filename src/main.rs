//! lancet: minimal launcher and updater for the Arknights PC client.
//!
//! `core` does the work: it finds, installs, updates and starts the game. It knows nothing of who
//! uses it, and tells them what happens as typed events and errors. `cli` is the command line on
//! top of it. It uses only what `core` lists as its interface, and `core` uses nothing of `cli`.

mod cli;
mod core;

fn main() -> std::process::ExitCode {
    cli::main()
}
