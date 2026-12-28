//! The command-line interface, with everything between lancet and its user: `args` reads the
//! options, `text` words what `core` reports, `console` shows it, and this module turns errors
//! into exit codes.

mod args;
mod console;
mod text;

use std::io::{self, IsTerminal};
use std::panic;
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;

use crate::core::{self, Error, Launch};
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
        // as from a shortcut, the pause first. So does the help shown without a command, as after
        // a double-click. --help and --version also land here, and exit.
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() {
                console::pause_if_own();
            }
            return ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(USAGE));
        }
    };
    let console = Console::new(args.verbose);
    let Err(e) = run(&args.command, args.path.as_deref(), &console) else {
        return ExitCode::SUCCESS;
    };
    console.error(&e);
    console::pause_if_own();
    match is_usage(&e) {
        true => ExitCode::from(USAGE),
        false => ExitCode::FAILURE,
    }
}

/// Runs a command in the folder `path`, or in the current directory.
fn run(command: &Command, path: Option<&Path>, console: &Console) -> Result<(), Error> {
    use core::Command as Core;
    let command = match command {
        Command::Init { server } => return core::init(path, *server, console),
        Command::Update => Core::Update,
        Command::Launch {
            offline,
            commandline,
        } => Core::Launch {
            offline: *offline,
            how: Launch {
                commandline: commandline.as_deref(),
                // Run from a shell, whose terminal stays open: like any program started there, the
                // game shares it. Otherwise lancet's window closes when it exits, as from a
                // shortcut.
                foreground: io::stdin().is_terminal() && !platform::console_is_own(),
            },
        },
        Command::Verify => Core::Verify,
        Command::Status => return status(path, console),
    };
    core::run(command, path, console)
}

/// Shows the status, each part as soon as it's known: what needs the server can take a while. A
/// server that can't be asked for the latest version is part of the status, not an error.
fn status(path: Option<&Path>, console: &Console) -> Result<(), Error> {
    let target = core::find_target(path)?;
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

/// Whether the options given are to blame for `e`: a bad or missing `--commandline`, or a
/// `--server` that isn't the install's.
fn is_usage(e: &Error) -> bool {
    matches!(e, Error::Commandline(_) | Error::WrongServer { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::{CommandlineError, Server};

    #[test]
    fn usage_errors() {
        assert!(is_usage(&CommandlineError::UnclosedQuote.into()));
        assert!(is_usage(&Error::WrongServer {
            dir: "x".into(),
            installed: Server::JP,
            given: Server::EN,
        }));
        assert!(!is_usage(&Error::GameRunning));
        assert!(!is_usage(&Error::NotInstalled { dir: "x".into() }));
    }
}
