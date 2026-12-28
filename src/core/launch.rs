//! Starting the game.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::error::{Error, Result};
use crate::core::lock::InstallLock;
use crate::core::plan::disk_path;
use crate::core::report::{Event, Report};
use crate::platform;

/// Why a command line can't be used.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CommandlineError {
    /// A quote in it isn't closed.
    UnclosedQuote,
    /// The game's path, this one, has to go into it but isn't valid Unicode.
    NotUnicode(PathBuf),
    /// It would start the game by itself, on a system that doesn't run Windows programs without
    /// Wine or Proton.
    NeedsWine,
}

/// Starts the game: `<dir>\<exe>.exe` with `params`, in `dir`. The [`Game`] returned keeps `lock`.
/// `dir` must be absolute, since the program is started from there. `commandline` and `detach` are
/// those of [`Install::launch`](crate::core::Install::launch).
pub fn launch(
    dir: &Path,
    exe: &str,
    params: &[String],
    commandline: Option<&str>,
    detach: bool,
    lock: Option<InstallLock>,
    report: &dyn Report,
) -> Result<Game> {
    let name = exe_name(exe);
    let path = disk_path(dir, &name);
    let argv = launch_argv(&path, params, commandline.unwrap_or_default())?;
    report.event(Event::Starting(&argv));
    let (program, args) = argv.split_first().expect("at least the game's path");
    let cant_start = |error| Error::Start {
        program: program.clone(),
        error,
    };
    let mut command = std::process::Command::new(program);
    if detach {
        platform::detach(&mut command);
    }
    let started = match command.args(args).current_dir(dir).spawn() {
        Ok(child) => Some(Started::Child(child)),
        Err(e) if platform::requires_elevation(&e) => {
            report.event(Event::NeedsElevation);
            match platform::start_elevated(program, args, dir).map_err(cant_start)? {
                Some(process) => Some(Started::Elevated(process)),
                // Rare: started, but there's nothing to wait for or check its exit by.
                None => {
                    report.event(Event::StartedUnwatched { name: &name });
                    None
                }
            }
        }
        Err(e) => return Err(cant_start(e)),
    };
    Ok(Game {
        name,
        started,
        _lock: lock,
    })
}

/// The game, just started. Dropping this leaves it running.
#[derive(Debug)]
pub struct Game {
    name: String,
    /// None if there's nothing to watch it by.
    started: Option<Started>,
    /// Keeps the install locked until this is dropped.
    _lock: Option<InstallLock>,
}

impl Game {
    /// Waits for the game to exit, but not longer than `limit`. An exit with an error is an error;
    /// a game that still runs isn't.
    pub fn wait(mut self, limit: Option<Duration>) -> Result<()> {
        let Some(started) = &mut self.started else {
            return Ok(());
        };
        let since = Instant::now();
        while limit.is_none_or(|limit| since.elapsed() < limit) {
            match started.exit() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(status)) => {
                    return Err(Error::GameExited {
                        name: self.name,
                        status,
                        at_once: limit.is_some(),
                    });
                }
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(error) => {
                    return Err(Error::Watch {
                        name: self.name,
                        error,
                    });
                }
            }
        }
        Ok(())
    }
}

/// The file name of the game's executable `exe`, which may lack its `.exe`.
fn exe_name(exe: &str) -> String {
    if exe.to_lowercase().ends_with(".exe") {
        exe.to_string()
    } else {
        format!("{exe}.exe")
    }
}

/// The started program, watched for how it exits.
#[derive(Debug)]
enum Started {
    Child(std::process::Child),
    /// Started through the shell, for administrator rights.
    Elevated(platform::Process),
}

impl Started {
    /// How it exited, if it has.
    fn exit(&mut self) -> io::Result<Option<ExitStatus>> {
        match self {
            Started::Child(child) => child.try_wait(),
            Started::Elevated(process) => process.try_wait(),
        }
    }
}

/// What a command line has replaced with the game's command.
const COMMAND: &str = "%command%";

/// The program to start and its arguments: the game's executable and params,
/// put into the command line like Steam's launch options. As Steam does, `%command%` is
/// replaced as text, wherever it appears, with the game's command, each word in double quotes;
/// only then is the line split into words. So `sh -c 'gamemoderun %command%'` gives `sh` the
/// game's quoted command inside its one argument. Without `%command%`, the command line's words
/// are added after the game's.
fn launch_argv(
    exe: &Path,
    params: &[String],
    commandline: &str,
) -> Result<Vec<OsString>, CommandlineError> {
    if !commandline.contains(COMMAND) {
        return Ok(std::iter::once(exe.as_os_str().to_owned())
            .chain(params.iter().map(OsString::from))
            .chain(split_words(commandline)?.into_iter().map(OsString::from))
            .collect());
    }
    let exe = exe
        .to_str()
        .ok_or_else(|| CommandlineError::NotUnicode(exe.to_path_buf()))?;
    let game: Vec<String> = std::iter::once(exe)
        .chain(params.iter().map(String::as_str))
        .map(quote_word)
        .collect();
    let line = commandline.replace(COMMAND, &game.join(" "));
    Ok(split_words(&line)?
        .into_iter()
        .map(OsString::from)
        .collect())
}

/// Checks that a command line can be split into words, and has the game's command in it for Wine or
/// Proton where they're needed, so a mistake in it shows before an install or update rather than
/// after. It's checked with the install folder `dir` in it, since a quote in the folder's name can
/// matter too; the executable's name may not be known yet.
pub fn check_commandline(dir: &Path, commandline: &str) -> Result<(), CommandlineError> {
    launch_argv(&dir.join("game.exe"), &[], commandline)?;
    if !platform::RUNS_WINDOWS_PROGRAMS && !commandline.contains(COMMAND) {
        return Err(CommandlineError::NeedsWine);
    }
    Ok(())
}

/// `word` in double quotes, so [`split_words`] gives it back whole. A double quote in it is
/// written as `'"'`, since quoted parts of one word join up.
pub fn quote_word(word: &str) -> String {
    format!("\"{}\"", word.replace('"', "\"'\"'\""))
}

/// Splits a command line into words at spaces. Double or single quotes keep spaces in a word
/// and are removed. Backslashes are plain characters, so Windows paths need no escaping.
pub fn split_words(s: &str) -> Result<Vec<String>, CommandlineError> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote = None;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                in_word = true;
            }
            None if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            None => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err(CommandlineError::UnclosedQuote);
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// Whether the game runs from `dir`, by its executable `exe`. The official launcher kills it;
/// lancet leaves that to the user.
pub fn game_running(dir: &Path, exe: &str) -> bool {
    platform::is_running(&disk_path(dir, &exe_name(exe)))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::process::Command;

    use crate::core::test_util::{Recorder, copy_program, start_stand_in, test_target};

    const LIMIT: Duration = Duration::from_secs(3);

    /// Starts the game detached and watches it for a few seconds.
    #[cfg(windows)]
    fn launch_detached(
        dir: &Path,
        exe: &str,
        params: &[&str],
        commandline: Option<&str>,
    ) -> Result<()> {
        let params: Vec<String> = params.iter().map(|p| p.to_string()).collect();
        launch(
            dir,
            exe,
            &params,
            commandline,
            true,
            None,
            &Recorder::default(),
        )?
        .wait(Some(LIMIT))
    }

    #[test]
    #[cfg(windows)]
    fn launching() {
        let dir = test_target("launch").parent().unwrap().to_path_buf();
        // A stand-in for the game; cmd.exe runs from any folder.
        let cmd = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32\\cmd.exe");
        copy_program(&cmd, &dir.join("Game.exe"));

        // Runs in the install folder, with the params; ".exe" added only when missing.
        launch_detached(&dir, "Game", &["/c", "echo ok>started.txt"], None).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            fs::read_to_string(dir.join("started.txt")).unwrap().trim(),
            "ok"
        );
        launch_detached(&dir, "Game.exe", &["/c", "exit 0"], None).unwrap();

        let err = launch_detached(&dir, "Game", &["/c", "exit 3"], None).unwrap_err();
        assert!(
            matches!(&err, Error::GameExited { status, at_once: true, .. } if status.code() == Some(3)),
            "{err:?}"
        );
        let err = launch_detached(&dir, "Missing", &[], None).unwrap_err();
        assert!(matches!(err, Error::Start { .. }), "{err:?}");

        // Through a command line: words after the params, or around %command%.
        launch_detached(&dir, "Game", &["/c", "echo"], Some("one>out1.txt")).unwrap();
        // The wrapper runs instead of the game, which needn't exist; it gets the game's path and
        // params. (Nesting console programs doesn't work here: the detached wrapper has no console.)
        let wrapper = dir.join("Game.exe");
        let wrapped = format!("\"{}\" /c echo %command% >out2.txt", wrapper.display());
        launch_detached(&dir, "Missing", &["x"], Some(&wrapped)).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            fs::read_to_string(dir.join("out1.txt")).unwrap().trim(),
            "one"
        );
        let out2 = fs::read_to_string(dir.join("out2.txt")).unwrap();
        assert_eq!(
            out2.trim(),
            format!("{} x", dir.join("Missing.exe").display())
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn waiting_for_the_exit() {
        let dir = test_target("waiting").parent().unwrap().to_path_buf();
        // A stand-in for the game: a copy of cmd.exe on Windows, of sh elsewhere.
        let (shell, name, flag) = if cfg!(windows) {
            let system = PathBuf::from(std::env::var("SystemRoot").unwrap());
            (system.join("System32").join("cmd.exe"), "Game.exe", "/c")
        } else {
            (PathBuf::from("/bin/sh"), "Game.exe", "-c")
        };
        copy_program(&shell, &dir.join(name));
        let run = |script: &str| {
            let params = [flag.to_string(), script.to_string()];
            launch(
                &dir,
                "Game",
                &params,
                None,
                false,
                None,
                &Recorder::default(),
            )?
            .wait(None)
        };

        // What it did is done after the wait.
        run("echo ok>started.txt").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("started.txt")).unwrap().trim(),
            "ok"
        );
        // An exit with an error is reported however late it is.
        let late = match cfg!(windows) {
            true => "ping -n 5 127.0.0.1 >nul & exit 4",
            false => "sleep 4; exit 4",
        };
        let since = Instant::now();
        let err = run(late).unwrap_err();
        assert!(since.elapsed() > LIMIT);
        assert!(
            matches!(&err, Error::GameExited { name, status, at_once: false }
                if name == "Game.exe" && status.code() == Some(4)),
            "{err:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Makes `link` a link to the folder `dir`: a junction on Windows, which needs no special
    /// rights there.
    fn link_folder(dir: &Path, link: &Path) {
        let mut command = if cfg!(windows) {
            let mut mklink = Command::new("cmd");
            mklink.args(["/c", "mklink", "/J"]).args([link, dir]);
            mklink
        } else {
            let mut ln = Command::new("ln");
            ln.arg("-s").args([dir, link]);
            ln
        };
        assert!(command.output().unwrap().status.success());
    }

    #[test]
    fn running_game_detected() {
        let dir = test_target("running").parent().unwrap().to_path_buf();
        let game_dir = dir.join("game");
        fs::create_dir(&game_dir).unwrap();
        let link = dir.join("link");
        link_folder(&game_dir, &link);
        let mut game = start_stand_in(&game_dir.join("Game.exe"));
        // With or without `.exe` in its name, but not another program or another folder.
        let names = ["Game", "Game.exe", "Other"].map(|exe| game_running(&game_dir, exe));
        let other_case = game_running(&game_dir, "GAME.exe");
        let linked = game_running(&link, "Game");
        let elsewhere = game_running(&dir, "Game");
        game.kill().unwrap();
        game.wait().unwrap();
        assert_eq!(names, [true, true, false]);
        assert!(other_case);
        assert!(linked, "through a link to its folder");
        assert!(!elsewhere);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn commandline_words() {
        assert_eq!(split_words("").unwrap(), Vec::<String>::new());
        assert_eq!(
            split_words(r#"  "C:\Program Files\x.exe"  -a 'b c' d""e "" "#).unwrap(),
            [r"C:\Program Files\x.exe", "-a", "b c", "de", ""]
        );
        assert_eq!(
            split_words("proton \"run"),
            Err(CommandlineError::UnclosedQuote)
        );

        let exe = Path::new("/games/Arknights.exe");
        let params = ["-p".to_string()];
        let argv = |cmd| {
            launch_argv(exe, &params, cmd)
                .unwrap()
                .into_iter()
                .map(|w| w.into_string().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(argv(""), ["/games/Arknights.exe", "-p"]);
        assert_eq!(
            argv("-popupwindow"),
            ["/games/Arknights.exe", "-p", "-popupwindow"]
        );
        assert_eq!(
            argv("env A=1 'my proton' run %command% -x"),
            [
                "env",
                "A=1",
                "my proton",
                "run",
                "/games/Arknights.exe",
                "-p",
                "-x"
            ]
        );
        // Replaced as text, also inside a word, before splitting: a wrapper that takes a whole
        // command as one argument gets the game's quoted command in it.
        assert_eq!(
            argv("sh -c 'gamemoderun %command%'"),
            ["sh", "-c", r#"gamemoderun "/games/Arknights.exe" "-p""#]
        );
        assert_eq!(argv("x%command%y"), ["x/games/Arknights.exe", "-py"]);
        assert_eq!(
            argv("%command% %command%"),
            ["/games/Arknights.exe", "-p", "/games/Arknights.exe", "-p"]
        );
        // Spaces and both kinds of quotes in the path and params come through whole.
        let odd = Path::new(r#"/my games/it's "x".exe"#);
        let params = [String::new(), "a 'b' \"c\"".to_string()];
        let argv = launch_argv(odd, &params, "run %command%").unwrap();
        let odd = odd.as_os_str().to_owned();
        assert_eq!(argv, ["run".into(), odd, "".into(), "a 'b' \"c\"".into()]);

        // The early check finds the same mistakes. A quote in the folder's name
        // counts where it ends a quoted argument.
        let check = |dir: &str, cmd| check_commandline(Path::new(dir), cmd);
        check("/games", "sh -c 'gamemoderun %command%'").unwrap();
        check("/it's", "umu-run %command%").unwrap();
        for (dir, bad) in [
            ("/games", "\"umu-run %command%"),
            ("/games", "-a 'b"),
            ("/it's", "sh -c 'gamemoderun %command%'"),
        ] {
            assert_eq!(check(dir, bad), Err(CommandlineError::UnclosedQuote));
        }
        // Without %command%, the game is started by itself, which only Windows can do.
        let alone = match cfg!(windows) {
            true => Ok(()),
            false => Err(CommandlineError::NeedsWine),
        };
        for cmd in ["", "-popupwindow"] {
            assert_eq!(check("/games", cmd), alone);
        }
    }
}
