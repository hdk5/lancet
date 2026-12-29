//! A line below the progress line for each file that's being checked or downloaded, with `-v`.
//!
//! They're part of the progress bar's text, rather than a bar for each file in a `MultiProgress`, for
//! performance: that redraws at once whenever a bar is finished, while the work waits. With hundreds
//! of small files a second, it made `verify` take almost three times as long.

use std::sync::{Arc, Mutex};

use indicatif::BinaryBytes;

use super::console::LABEL_WIDTH;
use super::text;
use crate::core::FileStep;

/// A line for each file being worked on, in the order they were started.
#[derive(Clone, Default)]
pub struct FileLines(Arc<Mutex<Vec<FileLine>>>);

struct FileLine {
    path: String,
    state: FileState,
    /// How many of its `size` bytes are done.
    done: u64,
    size: u64,
}

pub enum FileState {
    Checking,
    /// The number of the attempt at its download, from 1.
    Downloading(usize),
}

impl FileLines {
    pub fn step(&self, path: &str, size: u64, step: FileStep) {
        let mut lines = self.0.lock().unwrap();
        let new_line = |state| FileLine {
            path: path.into(),
            state,
            done: 0,
            size,
        };
        let line_index = || {
            lines
                .iter()
                .position(|line| line.path == path)
                .expect("a file's steps come between its start and its end")
        };
        match step {
            FileStep::Checking => lines.push(new_line(FileState::Checking)),
            FileStep::Downloading => lines.push(new_line(FileState::Downloading(1))),
            FileStep::Retrying(attempt) => {
                let i = line_index();
                lines[i].state = FileState::Downloading(attempt);
            }
            FileStep::At(bytes) => {
                let i = line_index();
                lines[i].done = bytes;
            }
            FileStep::Ended => {
                let i = line_index();
                lines.remove(i);
            }
        }
    }

    /// The lines, for the progress bar's text.
    pub fn text(&self) -> String {
        let lines = self.0.lock().unwrap();
        let lines: Vec<String> = lines
            .iter()
            .map(|line| {
                let percent = (line.done * 100).checked_div(line.size).unwrap_or(100);
                let [done, size] =
                    [line.done, line.size].map(|bytes| BinaryBytes(bytes).to_string());
                format!(
                    "{:>LABEL_WIDTH$} {percent:>3}% {done:>11}/{size:<11}  {}",
                    text::file_label(&line.state),
                    text::short_path(&line.path)
                )
            })
            .collect();
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_while_a_file_is_worked_on() {
        let lines = FileLines::default();
        lines.step("checked.ab", 2048, FileStep::Checking);
        lines.step("a/b/long_name.ab", 4096, FileStep::Downloading);
        lines.step("a/b/long_name.ab", 4096, FileStep::At(1024));
        assert_eq!(
            lines.text(),
            [
                "    checking   0%         0 B/2.00 KiB     checked.ab",
                "              25%    1.00 KiB/4.00 KiB     .../b/long_name.ab",
            ]
            .join("\n")
        );
        lines.step("a/b/long_name.ab", 4096, FileStep::Retrying(2));
        lines.step("checked.ab", 2048, FileStep::Ended);
        assert_eq!(
            lines.text(),
            "   attempt 2  25%    1.00 KiB/4.00 KiB     .../b/long_name.ab"
        );
        lines.step("a/b/long_name.ab", 4096, FileStep::Ended);
        assert_eq!(lines.text(), "");
    }
}
