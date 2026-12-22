//! The command-line interface, and the only part of lancet that deals with the console: it reads
//! the options, words and shows what the work reports, and turns errors into exit codes.

mod args;
mod progress;
mod text;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;

use crate::commands::{self, Options};
use crate::error::Error;
use crate::location::FolderSource;
use crate::platform;
use crate::server::ServerSource;
use args::{Args, to_command};
use progress::Console;

/// The exit code for command-line options that are wrong, which is also clap's.
const USAGE: u8 = 2;

pub fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        // Wrong options: clap's message and its exit code (2), but in a window of lancet's own,
        // as from a shortcut, the pause first. --help and --version also land here, and exit.
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() {
                pause_if_own_console();
            }
            return ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(USAGE));
        }
    };
    let console = Console::new(args.verbose);
    let options = Options {
        server: args.server,
        path: args.path,
        commandline: args.commandline,
        // Run from a shell, whose terminal stays open: like any program started there, the game
        // shares it. Otherwise lancet's window closes when it exits, as after a double-click.
        foreground: io::stdin().is_terminal() && !platform::console_is_own(),
    };
    let Err(e) = commands::run(to_command(args.command), &options, &console) else {
        return ExitCode::SUCCESS;
    };
    // A closed output is ignored, as in `progress`.
    let _ = writeln!(io::stderr(), "Error: {}", text::error(&e));
    pause_if_own_console();
    match is_usage(&e) {
        true => ExitCode::from(USAGE),
        false => ExitCode::FAILURE,
    }
}

/// Whether the options given are to blame for `e`: a bad `--commandline`, or a `--server` or
/// `--path` that doesn't fit the install.
fn is_usage(e: &Error) -> bool {
    match e {
        Error::Commandline(_) => true,
        Error::WrongServer {
            server_source,
            folder_source,
            ..
        } => *server_source == ServerSource::Given || *folder_source == FolderSource::Given,
        _ => false,
    }
}

/// After an error, when lancet's window closes as it exits (started by double-clicking it or
/// from a shortcut): keeps it open long enough to read the error.
fn pause_if_own_console() {
    if platform::console_is_own() {
        let _ = write!(io::stderr(), "Press Enter to exit");
        let _ = io::stdin().read_line(&mut String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::launch::CommandlineError;
    use crate::server::Server;

    #[test]
    fn usage_errors() {
        assert!(is_usage(&CommandlineError::UnclosedQuote.into()));
        assert!(!is_usage(&Error::GameRunning));
        // Another server's install is one only if --server or --path was given.
        let wrong_server = |server_source, folder_source| Error::WrongServer {
            dir: "x".into(),
            tag: "Arknights_JP".into(),
            server: Server::EN,
            server_source,
            folder_source,
        };
        use FolderSource as Folder;
        assert!(is_usage(&wrong_server(ServerSource::Given, Folder::Found)));
        assert!(is_usage(&wrong_server(
            ServerSource::Default,
            Folder::Given
        )));
        assert!(!is_usage(&wrong_server(
            ServerSource::Install,
            Folder::Found
        )));
        assert!(!is_usage(&wrong_server(
            ServerSource::Default,
            Folder::Default
        )));
    }
}
