//! The command line: its options, commands and help.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::builder::styling::{AnsiColor, Style, Styles};
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, Subcommand};

use crate::core::Server;

/// For headings.
const HEADING: Style = AnsiColor::BrightGreen.on_default().bold();

/// For what can be typed as it is.
const LITERAL: Style = AnsiColor::BrightCyan.on_default().bold();

/// The colors of the help and of errors in the options, to go with those of `console`.
const STYLES: Styles = Styles::styled()
    .header(HEADING)
    .usage(HEADING)
    .literal(LITERAL)
    .placeholder(AnsiColor::Cyan.on_default())
    .context_value(LITERAL)
    .error(AnsiColor::BrightRed.on_default().bold())
    .valid(LITERAL)
    .invalid(AnsiColor::BrightYellow.on_default().bold());

#[derive(Parser)]
#[command(
    version,
    styles = STYLES,
    about = "Minimal launcher and updater for the Arknights PC client"
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,
    /// The install folder [default: the current folder]
    #[arg(long, global = true)]
    pub path: Option<PathBuf>,
    /// Show the files in progress and other details
    #[arg(short, long, global = true)]
    pub verbose: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start a new install in the folder; download nothing yet
    Init {
        /// The game's server [default: from the system's language]
        #[arg(
            long,
            ignore_case = true,
            value_parser = PossibleValuesParser::new(Server::ALL.map(|server| server.name))
                .map(|code| Server::from_code(&code).expect("a listed code")),
        )]
        server: Option<&'static Server>,
    },
    /// Download the game, update it, or finish or repair it, as needed; don't start it
    Update,
    /// Do what `update` does, then start the game
    Launch {
        /// Don't contact the server: only check that the files have the right sizes, then start
        /// the game
        #[arg(long)]
        offline: bool,
        #[arg(
            last = true,
            value_name = "COMMAND",
            help = format!(
                "The command to start the game with, for a wrapper or more params: \
                 {LITERAL}%command%{LITERAL:#} in it stands for the game and its params, as in \
                 {LITERAL}lancet launch -- umu-run %command%{LITERAL:#}. On Linux, it's required, \
                 for Wine or Proton"
            )
        )]
        commandline: Vec<OsString>,
    },
    /// Check every file's checksum and re-download damaged ones, updating an outdated install
    Verify,
    /// Show the server, folder, and installed and latest versions
    Status,
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::error::ErrorKind;

    fn parse(argv: &[&str]) -> Result<Command, ErrorKind> {
        match Args::try_parse_from([&["lancet"], argv].concat()) {
            Ok(args) => Ok(args.command),
            Err(e) => Err(e.kind()),
        }
    }

    #[test]
    fn server_flag() {
        let server = |argv: &[&str]| match parse(&[&["init"], argv].concat()) {
            Ok(Command::Init { server }) => Ok(server),
            Ok(_) => unreachable!("another command"),
            Err(e) => Err(e),
        };
        assert_eq!(server(&[]), Ok(None));
        assert_eq!(server(&["--server", "kr"]), Ok(Some(Server::KR)));
        assert_eq!(server(&["--server", "EN"]), Ok(Some(Server::EN)));
        assert_eq!(server(&["--server=Jp"]), Ok(Some(Server::JP)));
        assert_eq!(server(&["--server", "cn"]), Err(ErrorKind::InvalidValue));
        // Any other command takes the server of the install.
        let launch = parse(&["launch", "--server", "jp"]);
        assert_eq!(launch.err(), Some(ErrorKind::UnknownArgument));
    }

    #[test]
    fn commands() {
        // Without a command, only the help, and a failure: nothing was done.
        assert_eq!(
            parse(&[]).err(),
            Some(ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand)
        );
        assert!(parse(&["--path", "x"]).is_err());
        assert!(matches!(
            parse(&["launch", "--offline"]),
            Ok(Command::Launch { offline: true, .. })
        ));
        // Everything after `--` is for the game, even what looks like lancet's options.
        let words = ["--", "umu-run", "%command%", "--offline", "-v"];
        assert!(matches!(
            parse(&[&["launch"], &words[..]].concat()),
            Ok(Command::Launch { offline: false, commandline }) if commandline == words[1..]
        ));
        assert!(parse(&["launch", "umu-run", "%command%"]).is_err());
        for argv in [["--path", "x", "status"], ["status", "--path", "x"]] {
            assert!(matches!(parse(&argv), Ok(Command::Status)));
        }
    }
}
