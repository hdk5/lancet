//! lancet: minimal launcher and updater for the Arknights PC client.
//!
//! This file reads the command line and `console` shows progress; the work itself is in the
//! other modules, which know nothing of either.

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

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::commands::Options;
use crate::console::Console;
use crate::error::UsageError;
use crate::server::Server;
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    version,
    about = "Minimal launcher and updater for the Arknights PC client",
    after_help = "Without a command: install or update as needed, then start the game."
)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Server to use [default: the server of an install found, else from the locale]
    #[arg(
        long,
        global = true,
        ignore_case = true,
        value_parser = PossibleValuesParser::new(Server::ALL.map(Server::name))
            .map(|code| Server::from_code(&code).expect("a listed code")),
    )]
    server: Option<Server>,
    /// The install folder itself [default: an install found in the current folder or in its
    /// Arknights_EN, _JP or _KR folder, else a new Arknights_<server> folder there]
    #[arg(long, global = true)]
    path: Option<PathBuf>,
    /// How to start the game, like Steam's launch options: %command% stands for the game and its
    /// params, as in "umu-run %command%"; without it, the words go after the game's params
    #[arg(
        long,
        global = true,
        value_name = "COMMAND",
        allow_hyphen_values = true
    )]
    commandline: Option<String>,
    /// Print URLs, per-file actions and retries
    #[arg(short, long, global = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Install, update, or finish or repair an incomplete install; don't start the game
    Install,
    /// Update an install if needed; don't start the game
    Update,
    /// Update if needed, then start the game; never installs
    Launch {
        /// Don't contact the server: only check that the files have the right sizes, then start
        /// the game
        #[arg(long)]
        offline: bool,
    },
    /// Check every file's checksum and re-download damaged ones, updating an outdated install
    Verify,
    /// Show the server, folder, and installed and latest versions
    Status,
}

/// What to run for the command given; without one, the default.
fn to_command(command: Option<Command>) -> commands::Command {
    use commands::Command as Core;
    match command {
        None => Core::Default,
        Some(Command::Install) => Core::Install,
        Some(Command::Update) => Core::Update,
        Some(Command::Launch { offline }) => Core::Launch { offline },
        Some(Command::Verify) => Core::Verify,
        Some(Command::Status) => Core::Status,
    }
}

fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        // Wrong options: clap's message and its exit code (2), but in a window of lancet's own,
        // as from a shortcut, the pause first. --help and --version also land here, and exit.
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() {
                pause_if_own_console();
            }
            return ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(2));
        }
    };
    let console = Console::new(args.verbose);
    let options = Options {
        server: args.server,
        path: args.path,
        commandline: args.commandline,
    };
    let Err(e) = commands::run(to_command(args.command), &options, &console) else {
        return ExitCode::SUCCESS;
    };
    // A closed output is ignored, as in `console`.
    let _ = writeln!(std::io::stderr(), "Error: {e:#}");
    // Options that don't fit the folder, as for clap's own errors.
    let code = match e.is::<UsageError>() {
        true => ExitCode::from(2),
        false => ExitCode::FAILURE,
    };
    pause_if_own_console();
    code
}

/// After an error, when lancet's window closes as it exits (started by double-clicking it or
/// from a shortcut): keeps it open long enough to read the error.
fn pause_if_own_console() {
    if platform::console_is_own() {
        let _ = write!(std::io::stderr(), "Press Enter to exit");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_flag() {
        let server = |argv: &[&str]| Args::try_parse_from(argv).map(|a| a.server);
        assert_eq!(
            server(&["lancet", "status", "--server", "jp"]).unwrap(),
            Some(Server::JP)
        );
        assert_eq!(server(&["lancet"]).unwrap(), None);
        assert_eq!(
            server(&["lancet", "--server", "kr"]).unwrap(),
            Some(Server::KR)
        );
        assert_eq!(
            server(&["lancet", "--server", "EN"]).unwrap(),
            Some(Server::EN)
        );
        assert_eq!(
            server(&["lancet", "--server=Jp"]).unwrap(),
            Some(Server::JP)
        );
        assert!(server(&["lancet", "--server", "cn"]).is_err());
    }

    #[test]
    fn commands() {
        let parse = |argv: &[&str]| Args::try_parse_from(argv).map(|a| a.command);
        assert!(parse(&["lancet"]).unwrap().is_none());
        assert!(matches!(
            parse(&["lancet", "install"]).unwrap(),
            Some(Command::Install)
        ));
        assert!(matches!(
            parse(&["lancet", "launch", "--offline"]).unwrap(),
            Some(Command::Launch { offline: true })
        ));
        assert!(parse(&["lancet", "default"]).is_err());
        assert!(parse(&["lancet", "--offline"]).is_err());
        assert!(Args::try_parse_from(["lancet", "--commandline", "-popupwindow"]).is_ok());
    }
}
