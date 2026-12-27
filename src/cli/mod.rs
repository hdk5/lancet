//! The command-line interface, with everything between lancet and its user: `args` reads the
//! options, `text` words what `core` reports, `console` shows it, and this module turns errors
//! into exit codes.

mod args;
mod console;
mod text;

use std::io::{self, IsTerminal};
use std::panic;
use std::process::ExitCode;

use clap::Parser;

use crate::core::{self, Error, FolderSource, Options, ServerSource};
use crate::platform;
use args::{Args, Command};
use console::Console;

/// The exit code for command-line options that are wrong, which is also clap's.
const USAGE: u8 = 2;

pub fn main() -> ExitCode {
    // A panic is a bug in lancet. In a window of lancet's own, its message needs the pause too.
    let show = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        show(info);
        console::pause_if_own();
    }));
    let args = match Args::try_parse() {
        Ok(args) => args,
        // Wrong options: clap's message and its exit code (2), but in a window of lancet's own,
        // as from a shortcut, the pause first. --help and --version also land here, and exit.
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() {
                console::pause_if_own();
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
    let Err(e) = run(args.command, &options, &console) else {
        return ExitCode::SUCCESS;
    };
    console.error(&e);
    console::pause_if_own();
    match is_usage(&e) {
        true => ExitCode::from(USAGE),
        false => ExitCode::FAILURE,
    }
}

/// Runs the command given; without one, the default.
fn run(command: Option<Command>, options: &Options, console: &Console) -> Result<(), Error> {
    use core::Command as Core;
    let command = match command {
        None => Core::Play,
        Some(Command::Install) => Core::Install,
        Some(Command::Update) => Core::Update,
        Some(Command::Launch { offline }) => Core::Launch { offline },
        Some(Command::Verify) => Core::Verify,
        Some(Command::Status) => return status(options, console),
    };
    core::run(command, options, console)
}

/// Shows the status, each part as soon as it's known: what needs the server can take a while. A
/// server that can't be asked for the latest version is part of the status, not an error.
fn status(options: &Options, console: &Console) -> Result<(), Error> {
    let target = core::find_target(options, console)?;
    console.status(&text::status(&target));
    let latest = match target.latest(console) {
        Ok(latest) => latest,
        Err(e) => {
            console.status(&[text::status_no_latest(&e)]);
            return Ok(());
        }
    };
    console.status(&[text::status_latest(latest.version(), latest.up_to_date)]);
    if !latest.up_to_date {
        console.status(&[text::status_download(&latest.download_size()?)]);
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::{CommandlineError, Server};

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
