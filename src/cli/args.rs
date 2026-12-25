//! The command line: its options, commands and help.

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
    about = "Minimal launcher and updater for the Arknights PC client",
    after_help = format!(
        "{HEADING}Without a command:{HEADING:#} install or update as needed, then start the game."
    )
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,
    /// Server to use [default: the server of an install found, else from the locale]
    #[arg(
        long,
        global = true,
        ignore_case = true,
        value_parser = PossibleValuesParser::new(Server::ALL.map(|server| server.name))
            .map(|code| Server::from_code(&code).expect("a listed code")),
    )]
    pub server: Option<&'static Server>,
    /// The install folder itself [default: an install found in the current folder or in its
    /// Arknights_EN, _JP or _KR folder, else a new Arknights_<server> folder there]
    #[arg(long, global = true)]
    pub path: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        value_name = "COMMAND",
        allow_hyphen_values = true,
        help = format!(
            "How to start the game, like Steam's launch options: {LITERAL}%command%{LITERAL:#} \
             stands for the game and its params, as in \"{LITERAL}umu-run %command%{LITERAL:#}\"; \
             without it, the words go after the game's params"
        )
    )]
    pub commandline: Option<String>,
    /// Print URLs, per-file actions and retries
    #[arg(short, long, global = true)]
    pub verbose: bool,
}

#[derive(Subcommand)]
pub enum Command {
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
