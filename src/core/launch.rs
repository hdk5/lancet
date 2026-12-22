//! Starting the game.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::core::metadata;
use crate::core::platform;
use crate::core::report::{Event, Report};
use crate::core::server::Server;

/// How long to watch the game after starting it for an immediate failure.
const LAUNCH_WAIT: Duration = Duration::from_secs(3);

/// Why a command line can't be used.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CommandlineError {
    /// A quote in it isn't closed.
    UnclosedQuote,
    /// The game's path, this one, has to go into it but isn't valid Unicode.
    NotUnicode(PathBuf),
}

/// How to start the game.
#[derive(Clone, Copy)]
pub struct Launch<'a> {
    /// A command line for it, like Steam's launch options.
    pub commandline: Option<&'a str>,
    /// Share lancet's terminal and wait for the game to exit, instead of detaching it.
    pub foreground: bool,
}

/// Starts the game of the complete install of `server` in `dir`.
pub fn launch_installed(
    dir: &Path,
    server: Server,
    how: Launch,
    report: &dyn Report,
) -> Result<()> {
    let installed = metadata::installed(dir, server.tag()).ok_or_else(|| Error::NotComplete {
        server,
        dir: dir.to_path_buf(),
    })?;
    launch(dir, &installed.exe, &installed.params, how, report)
}

/// Starts the game: `<dir>\<exe>.exe` with `params`, in `dir`. In the foreground it shares
/// lancet's terminal, and an exit with an error is reported whenever it comes. Otherwise it's
/// detached from the console, and watched for a few seconds for an exit with an error.
fn launch(
    dir: &Path,
    exe: &str,
    params: &[String],
    how: Launch,
    report: &dyn Report,
) -> Result<()> {
    let name = if exe.to_lowercase().ends_with(".exe") {
        exe.to_string()
    } else {
        format!("{exe}.exe")
    };
    let path = dir.join(&name);
    let path = std::path::absolute(&path).map_err(file_error(FileAction::Resolve, &path))?;
    let argv = launch_argv(&path, params, how.commandline.unwrap_or_default())?;
    report.event(Event::Starting(&argv));
    let (program, args) = argv.split_first().expect("at least the game's path");
    let cant_start = |error| Error::Start {
        program: program.clone(),
        commandline: how.commandline.is_some(),
        error,
    };
    let mut command = std::process::Command::new(program);
    if !how.foreground {
        platform::detach(&mut command);
    }
    let mut started = match command.args(args).current_dir(dir).spawn() {
        Ok(child) => Started::Child(child),
        #[cfg(windows)]
        Err(e) if platform::requires_elevation(&e) => {
            report.event(Event::NeedsElevation);
            match platform::start_elevated(program, args, dir).map_err(cant_start)? {
                Some(process) => Started::Elevated(process),
                // Rare: started, but there's nothing to wait for or check its exit by.
                None => {
                    report.event(Event::StartedUnwatched { name: &name });
                    return Ok(());
                }
            }
        }
        Err(e) => return Err(cant_start(e)),
    };
    let since = Instant::now();
    while how.foreground || since.elapsed() < LAUNCH_WAIT {
        let exit = started.exit().map_err(|error| Error::Watch {
            name: name.clone(),
            error,
        })?;
        match exit {
            Some(status) if status.success() => break,
            Some(status) => {
                return Err(Error::GameExited {
                    name,
                    status,
                    at_once: !how.foreground,
                });
            }
            None => thread::sleep(Duration::from_millis(100)),
        }
    }
    Ok(())
}

/// The started program, watched for how it exits.
enum Started {
    Child(std::process::Child),
    /// Started through the shell, for administrator rights.
    #[cfg(windows)]
    Elevated(platform::Process),
}

impl Started {
    /// How it exited, if it has.
    fn exit(&mut self) -> io::Result<Option<ExitStatus>> {
        match self {
            Started::Child(child) => child.try_wait(),
            #[cfg(windows)]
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

/// Checks that a command line can be split into words, so a mistake in it shows before an install
/// or update rather than after. It's checked with the install folder `dir` in it, since a quote in
/// the folder's name can matter too; the executable's name may not be known yet.
pub fn check_commandline(dir: &Path, commandline: &str) -> Result<(), CommandlineError> {
    launch_argv(&dir.join("game.exe"), &[], commandline).map(drop)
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

/// Whether a running program other than this one has its executable inside `dir`,
/// so lancet.exe may sit in the install folder. The official launcher kills such
/// programs; lancet leaves that to the user.
pub fn game_running(dir: &Path) -> bool {
    let Ok(dir) = std::path::absolute(dir) else {
        return false;
    };
    // On Linux, processes' executables are listed with links resolved, so the folder counts by
    // its resolved path too.
    let resolved = (!cfg!(windows))
        .then(|| std::fs::canonicalize(&dir).ok())
        .flatten();
    let dirs: Vec<PathBuf> = std::iter::once(dir).chain(resolved).collect();
    let me = std::process::id();
    platform::running_exes()
        .iter()
        .any(|(pid, exe)| *pid != me && dirs.iter().any(|dir| is_inside(exe, dir)))
}

/// Whether `path` is inside `dir`, compared by whole path segments, ignoring case on Windows.
fn is_inside(path: &Path, dir: &Path) -> bool {
    if cfg!(windows) {
        let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        lower(path).starts_with(lower(dir))
    } else {
        path.starts_with(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::process::{Child, Command, Stdio};

    use crate::core::test_util::{Recorder, test_target};

    #[cfg(windows)]
    fn detached(commandline: Option<&str>) -> Launch<'_> {
        Launch {
            commandline,
            foreground: false,
        }
    }

    #[test]
    #[cfg(windows)]
    fn launching() {
        let dir = test_target("launch").parent().unwrap().to_path_buf();
        // A stand-in for the game; cmd.exe runs from any folder.
        let cmd = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32\\cmd.exe");
        fs::copy(cmd, dir.join("Game.exe")).unwrap();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // Runs in the install folder, with the params; ".exe" added only when missing.
        launch(
            &dir,
            "Game",
            &args(&["/c", "echo ok>started.txt"]),
            detached(None),
            &Recorder::default(),
        )
        .unwrap();
        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            fs::read_to_string(dir.join("started.txt")).unwrap().trim(),
            "ok"
        );
        launch(
            &dir,
            "Game.exe",
            &args(&["/c", "exit 0"]),
            detached(None),
            &Recorder::default(),
        )
        .unwrap();

        let err = launch(
            &dir,
            "Game",
            &args(&["/c", "exit 3"]),
            detached(None),
            &Recorder::default(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, Error::GameExited { status, at_once: true, .. } if status.code() == Some(3)),
            "{err:?}"
        );
        let err = launch(&dir, "Missing", &[], detached(None), &Recorder::default()).unwrap_err();
        assert!(
            matches!(
                err,
                Error::Start {
                    commandline: false,
                    ..
                }
            ),
            "{err:?}"
        );

        // Through a command line: words after the params, or around %command%.
        launch(
            &dir,
            "Game",
            &args(&["/c", "echo"]),
            detached(Some("one>out1.txt")),
            &Recorder::default(),
        )
        .unwrap();
        // The wrapper runs instead of the game, which needn't exist; it gets the game's path and
        // params. (Nesting console programs doesn't work here: the detached wrapper has no console.)
        let wrapper = dir.join("Game.exe");
        let wrapped = format!("\"{}\" /c echo %command% >out2.txt", wrapper.display());
        launch(
            &dir,
            "Missing",
            &args(&["x"]),
            detached(Some(&wrapped)),
            &Recorder::default(),
        )
        .unwrap();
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
    #[cfg(any(windows, target_os = "linux"))]
    fn launching_in_the_foreground() {
        let dir = test_target("foreground").parent().unwrap().to_path_buf();
        // A stand-in for the game: a copy of cmd.exe on Windows, of sh elsewhere.
        let (shell, name, flag) = if cfg!(windows) {
            let system = PathBuf::from(std::env::var("SystemRoot").unwrap());
            (system.join("System32").join("cmd.exe"), "Game.exe", "/c")
        } else {
            (PathBuf::from("/bin/sh"), "Game.exe", "-c")
        };
        fs::copy(shell, dir.join(name)).unwrap();
        let foreground = Launch {
            commandline: None,
            foreground: true,
        };
        let run = |script: &str| {
            let params = [flag.to_string(), script.to_string()];
            launch(&dir, "Game", &params, foreground, &Recorder::default())
        };

        // lancet waits for it: what it did is done when launch returns.
        run("echo ok>started.txt").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("started.txt")).unwrap().trim(),
            "ok"
        );
        // An exit with an error is reported even after the few seconds a detached start waits.
        let late = match cfg!(windows) {
            true => "ping -n 5 127.0.0.1 >nul & exit 4",
            false => "sleep 4; exit 4",
        };
        let since = Instant::now();
        let err = run(late).unwrap_err();
        assert!(since.elapsed() > LAUNCH_WAIT);
        assert!(
            matches!(&err, Error::GameExited { name, status, at_once: false }
                if name == "Game.exe" && status.code() == Some(4)),
            "{err:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Starts a stand-in for the game from `dir`, waiting for input that never comes: a copy of
    /// cmd.exe on Windows, of sh elsewhere.
    fn start_stand_in(dir: &Path) -> Child {
        let (shell, name) = if cfg!(windows) {
            let system = PathBuf::from(std::env::var("SystemRoot").unwrap());
            (system.join("System32").join("cmd.exe"), "Game.exe")
        } else {
            (PathBuf::from("/bin/sh"), "game")
        };
        fs::copy(shell, dir.join(name)).unwrap();
        Command::new(dir.join(name))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn running_game_detected() {
        // This process doesn't count, though its exe is in this folder.
        let me = std::env::current_exe().unwrap();
        assert!(!game_running(me.parent().unwrap()));

        let dir = test_target("running").parent().unwrap().to_path_buf();
        let game_dir = dir.join("sub");
        fs::create_dir(&game_dir).unwrap();
        let mut game = start_stand_in(&game_dir);
        let found = (game_running(&game_dir), game_running(&dir));
        // Same name prefix, but a different folder.
        let sibling = format!("{}x", game_dir.display());
        let sibling_found = game_running(Path::new(&sibling));
        game.kill().unwrap();
        game.wait().unwrap();
        assert_eq!(
            found,
            (true, true),
            "in the folder, and in a subfolder of it"
        );
        assert!(!sibling_found);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn inside_a_folder() {
        let base = std::env::temp_dir();
        let dir = base.join("Games").join("Arknights_EN");
        assert!(is_inside(&dir.join("Arknights.exe"), &dir));
        assert!(is_inside(&dir.join("a").join("b.exe"), &dir));
        assert!(!is_inside(
            &base.join("Games").join("Arknights_ENx").join("a.exe"),
            &dir
        ));
        let other_case = base.join("games").join("ARKNIGHTS_EN").join("a.exe");
        assert_eq!(is_inside(&other_case, &dir), cfg!(windows));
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
    }
}
