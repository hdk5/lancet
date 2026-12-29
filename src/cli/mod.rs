//! The command-line interface, with everything between lancet and its user: `args` reads the
//! options, `text` words what `core` reports, `console` shows it, with `file_lines`, and this
//! module turns errors into exit codes.

mod args;
mod console;
mod file_lines;
mod text;

use std::io::{self, IsTerminal};
use std::panic;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;

use crate::core::{self, Error, Install, Server};
use crate::platform;
use args::{Args, Command};
use console::Console;

/// The exit code for command-line options that are wrong, which is also clap's.
const USAGE: u8 = 2;

/// How long to watch a detached game after starting it for an immediate failure.
const LAUNCH_WAIT: Duration = Duration::from_secs(3);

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
    let Err(e) = run(args, &console) else {
        return ExitCode::SUCCESS;
    };
    console.error(&e);
    console::pause_if_own();
    match is_usage(&e) {
        true => ExitCode::from(USAGE),
        false => ExitCode::FAILURE,
    }
}

/// Runs the command given.
fn run(args: Args, console: &Console) -> Result<(), Error> {
    let dir = args.path.unwrap_or_else(|| ".".into());
    // Shows what the command works on before it starts.
    let open = || -> Result<Install, Error> {
        let install = Install::open(&dir)?;
        console.status(&text::found(&install));
        Ok(install)
    };
    match args.command {
        Command::Init { server } => init(&dir, server, console),
        Command::Update => open()?.update(console),
        Command::Launch {
            offline,
            commandline,
        } => {
            // Run from a shell, whose terminal stays open: like any program started there, the game
            // shares it, and lancet stays until it exits. Otherwise lancet's window closes when
            // lancet exits, as from a shortcut, so it only watches for an immediate failure.
            let shared = io::stdin().is_terminal() && !platform::console_is_own();
            let detach = !shared;
            let game = open()?.launch(offline, &commandline, detach, console)?;
            game.wait(detach.then_some(LAUNCH_WAIT))
        }
        Command::Verify => open()?.verify(console),
        Command::Status => status(&Install::open(&dir)?, console),
    }
}

/// The server chosen for a new install.
struct ChosenServer {
    server: &'static Server,
    source: ServerSource,
}

/// Why a server was chosen for a new install.
#[derive(PartialEq, Eq, Debug)]
enum ServerSource {
    /// It was given as an option.
    Given,
    /// It's the one for this locale of the user's.
    Locale(String),
    /// Nothing says which one.
    Default,
}

/// Chooses the server for a new install: the one `given` as an option, or else the one for the
/// user's `locale`.
fn choose_server(given: Option<&'static Server>, locale: Option<String>) -> ChosenServer {
    match (given, locale) {
        (Some(server), _) => ChosenServer {
            server,
            source: ServerSource::Given,
        },
        (None, Some(locale)) => ChosenServer {
            server: Server::for_locale(&locale),
            source: ServerSource::Locale(locale),
        },
        (None, None) => ChosenServer {
            server: Server::EN,
            source: ServerSource::Default,
        },
    }
}

/// Starts a new install in `dir`, or says that there's one already.
fn init(dir: &Path, given: Option<&'static Server>, console: &Console) -> Result<(), Error> {
    match Install::open(dir) {
        Ok(install) => {
            // Only checks that it's of the server given.
            let install = core::init(dir, given.unwrap_or(install.server))?;
            console.status(&text::already_initialized(&install));
            return Ok(());
        }
        Err(Error::NotInstalled { .. }) => {}
        Err(e) => return Err(e),
    }
    let chosen = choose_server(given, platform::user_locale());
    let new_folder = !dir.exists();
    let install = core::init(dir, chosen.server)?;
    console.status(&text::initialized(&install, &chosen.source, new_folder));
    Ok(())
}

/// Shows the status, each part as soon as it's known: what needs the server can take a while. A
/// server that can't be asked for the latest version is part of the status, not an error.
fn status(install: &Install, console: &Console) -> Result<(), Error> {
    console.status(&text::status(install));
    let latest = match install.latest(console) {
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

/// Whether the options given are to blame for `e`: a command line that is no good for the game, or
/// a `--server` that isn't the install's.
fn is_usage(e: &Error) -> bool {
    matches!(e, Error::Commandline(_) | Error::WrongServer { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::CommandlineError;

    #[test]
    fn servers_for_new_installs() {
        let choose = |given, locale: Option<&str>| {
            let chosen = choose_server(given, locale.map(Into::into));
            (chosen.server, chosen.source)
        };
        assert_eq!(choose(None, None), (Server::EN, ServerSource::Default));
        assert_eq!(
            choose(None, Some("ja-JP")),
            (Server::JP, ServerSource::Locale("ja-JP".into()))
        );
        assert_eq!(
            choose(Some(Server::KR), Some("ja-JP")),
            (Server::KR, ServerSource::Given)
        );
    }

    #[test]
    fn usage_errors() {
        assert!(is_usage(&CommandlineError::NeedsWine.into()));
        assert!(is_usage(&Error::WrongServer {
            dir: "x".into(),
            installed: Server::JP,
            wanted: Server::EN,
        }));
        assert!(!is_usage(&Error::GameRunning));
        assert!(!is_usage(&Error::NotInstalled { dir: "x".into() }));
    }
}
