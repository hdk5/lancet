//! Starting the game.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::error::{Error, Result};
use crate::core::lock::InstallLock;
use crate::core::report::{Event, Report};
use crate::platform;

/// Why a command line can't be used.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CommandlineError {
    /// There's none, on a system that doesn't run Windows programs without Wine or Proton.
    NeedsWine,
    /// It has no `%command%`, so the game isn't in it.
    NoCommand,
}

/// Starts the game: `<dir>\<exe>.exe` with `params`, in `dir`. The [`Game`] returned keeps `lock`.
/// `dir` must be absolute, since the program is started from there. `commandline` and `detach` are
/// those of [`Install::launch`](crate::core::Install::launch).
pub fn launch(
    dir: &Path,
    exe: &str,
    params: &[String],
    commandline: &[OsString],
    detach: bool,
    lock: Option<InstallLock>,
    report: &dyn Report,
) -> Result<Game> {
    let name = exe_name(exe);
    let path = platform::join_name(dir.to_path_buf(), &name);
    let argv = launch_argv(&path, params, commandline);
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

/// The word of a command line that stands for the game's executable and params.
const COMMAND: &str = "%command%";

/// The program to start and its arguments: the command line, with the game's executable and params
/// in place of each `%command%`. An empty one starts the game by itself.
fn launch_argv(exe: &Path, params: &[String], commandline: &[OsString]) -> Vec<OsString> {
    let mut game = vec![exe.as_os_str().to_owned()];
    game.extend(params.iter().map(OsString::from));
    if commandline.is_empty() {
        return game;
    }
    let mut argv = Vec::new();
    for word in commandline {
        if word == COMMAND {
            argv.extend_from_slice(&game);
        } else {
            argv.push(word.clone());
        }
    }
    argv
}

/// Checks that a command line has the game in it, and that there's one where the game needs Wine or
/// Proton, so a mistake shows before an install or update rather than after.
pub fn check_commandline(commandline: &[OsString]) -> Result<(), CommandlineError> {
    if commandline.is_empty() {
        return match platform::RUNS_WINDOWS_PROGRAMS {
            true => Ok(()),
            false => Err(CommandlineError::NeedsWine),
        };
    }
    if !commandline.iter().any(|word| word == COMMAND) {
        return Err(CommandlineError::NoCommand);
    }
    Ok(())
}

/// Whether the game runs from `dir`, by its executable `exe`. The official launcher kills it;
/// lancet leaves that to the user.
pub fn game_running(dir: &Path, exe: &str) -> bool {
    platform::is_running(&platform::join_name(dir.to_path_buf(), &exe_name(exe)))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    use crate::core::test_util::{Recorder, copy_program, start_stand_in, test_target};

    const LIMIT: Duration = Duration::from_secs(3);

    /// Starts the game detached and watches it for a few seconds.
    #[cfg(windows)]
    fn launch_detached(dir: &Path, exe: &str, params: &[&str], commandline: &[&str]) -> Result<()> {
        let params: Vec<String> = params.iter().map(|p| p.to_string()).collect();
        let commandline: Vec<OsString> = commandline.iter().map(OsString::from).collect();
        launch(
            dir,
            exe,
            &params,
            &commandline,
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
        launch_detached(&dir, "Game", &["/c", "echo ok>started.txt"], &[]).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            fs::read_to_string(dir.join("started.txt")).unwrap().trim(),
            "ok"
        );
        launch_detached(&dir, "Game.exe", &["/c", "exit 0"], &[]).unwrap();

        let err = launch_detached(&dir, "Game", &["/c", "exit 3"], &[]).unwrap_err();
        assert!(
            matches!(&err, Error::GameExited { status, at_once: true, .. } if status.code() == Some(3)),
            "{err:?}"
        );
        let err = launch_detached(&dir, "Missing", &[], &[]).unwrap_err();
        assert!(matches!(err, Error::Start { .. }), "{err:?}");

        // Through a command line: words after the game's, or a wrapper before them.
        launch_detached(
            &dir,
            "Game",
            &["/c", "echo"],
            &["%command%", "one>out1.txt"],
        )
        .unwrap();
        // The wrapper runs instead of the game, which needn't exist; it gets the game's path and
        // params. (Nesting console programs doesn't work here: the detached wrapper has no console.)
        let wrapper = dir.join("Game.exe");
        let wrapped = [
            wrapper.to_str().unwrap(),
            "/c",
            "echo",
            "%command%",
            ">out2.txt",
        ];
        launch_detached(&dir, "Missing", &["x"], &wrapped).unwrap();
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
                &[],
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
    fn command_lines() {
        // Words with spaces, quotes or nothing in them come through whole.
        let exe = Path::new(r#"/my games/it's "x".exe"#);
        let game = [exe.to_str().unwrap(), "-p", "", "a 'b'"];
        let params = ["-p", "", "a 'b'"].map(String::from);
        let argv = |words: &[&str]| {
            let commandline: Vec<OsString> = words.iter().map(OsString::from).collect();
            launch_argv(exe, &params, &commandline)
        };
        assert_eq!(argv(&[]), game);
        assert_eq!(
            argv(&["env", "A=1 2", "umu-run", "%command%", "-x"]),
            [&["env", "A=1 2", "umu-run"], &game[..], &["-x"]].concat()
        );
        assert_eq!(argv(&["%command%", "%command%"]), [game, game].concat());
    }

    #[test]
    fn command_line_mistakes() {
        let check = |words: &[&str]| {
            let commandline: Vec<OsString> = words.iter().map(OsString::from).collect();
            check_commandline(&commandline)
        };
        assert_eq!(check(&["umu-run", "%command%"]), Ok(()));
        assert_eq!(check(&["%command%", "-popupwindow"]), Ok(()));
        // It counts only as a word of its own: inside one, the game would need quotes for whatever
        // reads that.
        for words in [&["-popupwindow"][..], &["umu-run %command%"], &[""]] {
            assert_eq!(check(words), Err(CommandlineError::NoCommand));
        }
        let alone = match cfg!(windows) {
            true => Ok(()),
            false => Err(CommandlineError::NeedsWine),
        };
        assert_eq!(check(&[]), alone);
    }
}
