//! Runs lancet with its output closed, as when it's piped to a program that has already exited.

use std::process::{Command, Stdio};

/// A pipe's writing end whose reading end is already closed: every write to it fails.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

#[test]
fn a_closed_output_is_ignored() {
    // An unfinished install: lancet prints its first lines, then an error, without going online.
    let dir = std::env::temp_dir().join(format!("lancet-closed-output-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), r#"{"name": "Arknights_EN"}"#).unwrap();
    let lancet = |stdout: Stdio, stderr: Stdio| {
        Command::new(env!("CARGO_BIN_EXE_lancet"))
            // The command is there for Linux, where launch needs one. It never gets to running it.
            .args(["launch", "--offline", "--", "%command%"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .output()
            .unwrap()
    };

    let output = lancet(closed_pipe(), Stdio::piped());
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        errors.starts_with("error: the install is incomplete"),
        "{errors}"
    );
    assert_eq!(output.status.code(), Some(1));
    // The error itself can't be shown either, but the exit code is still right.
    let output = lancet(Stdio::null(), closed_pipe());
    assert_eq!(output.status.code(), Some(1));
    std::fs::remove_dir_all(&dir).unwrap();
}
