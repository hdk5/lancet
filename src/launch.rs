//! Starting the game.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::metadata;
use crate::platform;
use crate::report::Report;

/// How long to watch the game after starting it for an immediate failure.
const LAUNCH_WAIT: Duration = Duration::from_secs(3);

pub fn launch_installed(
    dir: &Path,
    tag: &str,
    commandline: Option<&str>,
    report: &dyn Report,
) -> Result<()> {
    let installed = metadata::installed(dir, tag)
        .with_context(|| format!("{} has no complete {tag} install", dir.display()))?;
    launch(dir, &installed.exe, &installed.params, commandline, report)
}

/// Starts the game: `<dir>\<exe>.exe` with `params`, in `dir`, detached from
/// the console. Waits a few seconds to report a game that exits with an error right away.
fn launch(
    dir: &Path,
    exe: &str,
    params: &[String],
    commandline: Option<&str>,
    report: &dyn Report,
) -> Result<()> {
    let name = if exe.to_lowercase().ends_with(".exe") {
        exe.to_string()
    } else {
        format!("{exe}.exe")
    };
    let path = std::path::absolute(dir.join(&name))?;
    let argv = launch_argv(&path, params, commandline.unwrap_or_default())?;
    let shown: Vec<String> = argv
        .iter()
        .map(|w| show_word(&w.to_string_lossy()))
        .collect();
    report.info(&format!("Starting {}", shown.join(" ")));
    let program = argv.first().context("--commandline is empty")?;
    let cant_start = || {
        let hint = if cfg!(windows) || commandline.is_some() {
            ""
        } else {
            "; to start it through Wine or Proton, use --commandline"
        };
        format!("can't start {}{hint}", program.to_string_lossy())
    };
    let spawned = platform::detach(&mut std::process::Command::new(program))
        .args(&argv[1..])
        .current_dir(dir)
        .spawn();
    let mut started = match spawned {
        Ok(child) => Started::Child(child),
        #[cfg(windows)]
        Err(e) if platform::requires_elevation(&e) => {
            report.info("It needs administrator rights: Windows will ask for them.");
            let process = platform::start_elevated(program, &argv[1..], dir);
            Started::Elevated(process.with_context(cant_start)?)
        }
        Err(e) => return Err(e).with_context(cant_start),
    };
    let since = Instant::now();
    while since.elapsed() < LAUNCH_WAIT {
        match started.exit()? {
            Some(Err(status)) => bail!("{name} exited right away with {status}"),
            Some(Ok(())) => break,
            None => thread::sleep(Duration::from_millis(100)),
        }
    }
    Ok(())
}

/// The started program, watched for an exit right away.
enum Started {
    Child(std::process::Child),
    /// Started through the shell, for administrator rights.
    #[cfg(windows)]
    Elevated(platform::Process),
}

impl Started {
    /// How it exited, if it has: fine, or with an error, described.
    fn exit(&mut self) -> io::Result<Option<Result<(), String>>> {
        Ok(match self {
            Started::Child(child) => child
                .try_wait()?
                .map(|status| status.success().then_some(()).ok_or(status.to_string())),
            #[cfg(windows)]
            Started::Elevated(process) => process.try_wait()?.map(|code| {
                (code == 0)
                    .then_some(())
                    .ok_or(format!("exit code: {code}"))
            }),
        })
    }
}

/// The program to start and its arguments: the game's executable and params,
/// put into the command line like Steam's launch options. `%command%` there stands for them;
/// without it, the command line's words are added after them.
fn launch_argv(exe: &Path, params: &[String], commandline: &str) -> Result<Vec<OsString>> {
    let game: Vec<OsString> = std::iter::once(exe.as_os_str().to_owned())
        .chain(params.iter().map(OsString::from))
        .collect();
    let words = split_words(commandline)?;
    if !words.iter().any(|w| w == "%command%") {
        return Ok(game
            .into_iter()
            .chain(words.into_iter().map(OsString::from))
            .collect());
    }
    Ok(words
        .into_iter()
        .flat_map(|w| {
            if w == "%command%" {
                game.clone()
            } else {
                vec![w.into()]
            }
        })
        .collect())
}

/// Splits a command line into words at spaces. Double or single quotes keep spaces in a word
/// and are removed. Backslashes are plain characters, so Windows paths need no escaping.
fn split_words(s: &str) -> Result<Vec<String>> {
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
        bail!("--commandline has an unclosed quote");
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// A word as it could be typed back into a command line.
fn show_word(word: &str) -> String {
    if word.is_empty() || word.contains(char::is_whitespace) {
        format!("\"{word}\"")
    } else {
        word.to_string()
    }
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

    #[cfg(windows)]
    use crate::test_util::Recorder;
    use crate::test_util::test_target;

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
            None,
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
            None,
            &Recorder::default(),
        )
        .unwrap();

        let err = launch(
            &dir,
            "Game",
            &args(&["/c", "exit 3"]),
            None,
            &Recorder::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("exit code: 3"), "{err:#}");
        assert!(launch(&dir, "Missing", &[], None, &Recorder::default()).is_err());

        // Through a command line: words after the params, or around %command%.
        launch(
            &dir,
            "Game",
            &args(&["/c", "echo"]),
            Some("one>out1.txt"),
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
            Some(&wrapped),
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
        assert!(split_words("proton \"run").is_err());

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
    }
}
