//! Reading and writing on the console. Events and errors are shown as lines of text, and a download
//! as one progress line redrawn in place, or a plain line every 5 seconds when output isn't a
//! terminal. Colors are left out there too, and when `NO_COLOR` is set.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use console::{Style, Term};
use indicatif::{ProgressBar, ProgressStyle};

use super::text::{self, Line, Message};
use crate::core::{Error, Event, Progress, Report};
use crate::platform;

/// The width that labels are aligned to the right of.
const LABEL_WIDTH: usize = 12;

/// The width of the progress bar, on a terminal with room for it.
const BAR_WIDTH: u16 = 30;

/// The most the rest of the progress line takes.
const NUMBERS_WIDTH: u16 = 84;

pub struct Console {
    verbose: bool,
    download: Mutex<Option<Download>>,
}

/// A download in progress.
struct Download {
    bar: ProgressBar,
    files: usize,
    done: AtomicUsize,
    /// Set when the download ends, to stop the plain-line thread.
    finished: Arc<AtomicBool>,
}

impl Console {
    pub fn new(verbose: bool) -> Self {
        Console {
            verbose,
            download: Mutex::new(None),
        }
    }

    /// Shows normal output.
    pub fn status(&self, lines: &[Line]) {
        let label_style = Style::new().green().bright().bold();
        let note_style = Style::new().dim();
        let lines = lines.iter().map(|line| {
            let label = label_style.apply_to(format!("{:>LABEL_WIDTH$}", line.label));
            let mut text = label.to_string();
            if !line.value.is_empty() {
                text = format!("{text} {}", line.value);
            }
            if let Some(note) = &line.note {
                text = format!("{text} {}", note_style.apply_to(format!("({note})")));
            }
            text
        });
        let lines: Vec<String> = lines.collect();
        if !lines.is_empty() {
            self.print(&lines.join("\n"), false);
        }
    }

    fn note(&self, text: &str) {
        let label = Style::new().cyan().bright().bold().apply_to("note:");
        self.print(&format!("{label} {text}"), false);
    }

    fn warning(&self, text: &str) {
        let style = Style::new().for_stderr().yellow().bright().bold();
        self.print(&format!("{} {text}", style.apply_to("warning:")), true);
    }

    /// Shows the error lancet exits with.
    pub fn error(&self, error: &Error) {
        let style = Style::new().for_stderr().red().bright().bold();
        let label = style.apply_to("error:");
        self.print(&format!("{label} {}", text::error(error)), true);
    }

    /// Prints a line without breaking the progress line. A closed output, such as a pipe whose
    /// reader has exited, is ignored, where `println!` would panic: the work goes on.
    fn print(&self, line: &str, to_stderr: bool) {
        let print = || {
            let _ = if to_stderr {
                writeln!(io::stderr(), "{line}")
            } else {
                writeln!(io::stdout(), "{line}")
            };
        };
        match &*self.download.lock().unwrap() {
            Some(d) => d.bar.suspend(print),
            None => print(),
        }
    }

    fn start(&self, files: usize, bytes: u64) {
        let bar = ProgressBar::new(bytes);
        let (_, columns) = Term::stderr().size();
        // On a narrow terminal, the bar gets the room that's left, and the label none.
        let start = match columns < BAR_WIDTH + NUMBERS_WIDTH {
            true => "{percent:>3}% {wide_bar:.cyan/dim}".into(),
            false => format!(
                "{{prefix:>{LABEL_WIDTH}.cyan.bright.bold}} {{percent:>3}}% {{bar:{BAR_WIDTH}.cyan/dim}}"
            ),
        };
        let numbers =
            "{binary_bytes}/{binary_total_bytes}  {binary_bytes_per_sec}  ETA {eta}  {msg}";
        // Characters that the usual Windows console fonts have, and that tell the two parts of the
        // bar apart without colors.
        bar.set_style(
            ProgressStyle::with_template(&format!("{start}  {numbers}"))
                .expect("valid template")
                .progress_chars("━╸─"),
        );
        bar.set_prefix(text::PROGRESS);
        bar.set_message(text::files_done(0, files));
        bar.enable_steady_tick(Duration::from_millis(200));
        let finished = Arc::new(AtomicBool::new(false));
        if bar.is_hidden() {
            let (bar, finished) = (bar.clone(), finished.clone());
            thread::spawn(move || report_periodically(&bar, &finished));
        }
        *self.download.lock().unwrap() = Some(Download {
            bar,
            files,
            done: AtomicUsize::new(0),
            finished,
        });
    }

    fn with_bar(&self, f: impl FnOnce(&Download)) {
        if let Some(d) = &*self.download.lock().unwrap() {
            f(d);
        }
    }
}

impl Report for Console {
    fn event(&self, event: Event<'_>) {
        match text::event(&event) {
            Message::Status(lines) => self.status(&lines),
            Message::Note(text) => self.note(&text),
            Message::Warning(text) => self.warning(&text),
            Message::Detail(line) if self.verbose => self.status(&[line]),
            Message::DetailWarning(text) if self.verbose => self.warning(&text),
            Message::Detail(_) | Message::DetailWarning(_) => {}
        }
    }

    fn progress(&self, progress: Progress) {
        match progress {
            Progress::Started { files, bytes } => self.start(files, bytes),
            Progress::Bytes(n) => self.with_bar(|d| d.bar.inc(n)),
            Progress::BytesUndone(n) => self.with_bar(|d| d.bar.dec(n)),
            Progress::FileDone => self.with_bar(|d| {
                let done = d.done.fetch_add(1, Ordering::Relaxed) + 1;
                d.bar.set_message(text::files_done(done, d.files));
            }),
            Progress::Finished => {
                if let Some(d) = self.download.lock().unwrap().take() {
                    d.finished.store(true, Ordering::Relaxed);
                    d.bar.finish_and_clear();
                }
            }
        }
    }
}

/// After an error, when lancet's window closes as it exits (started by double-clicking it or
/// from a shortcut): keeps it open long enough to read the error.
pub fn pause_if_own() {
    if platform::console_is_own() {
        let _ = write!(io::stderr(), "Press Enter to exit");
        let _ = io::stdin().read_line(&mut String::new());
    }
}

/// When output isn't a terminal, the bar is hidden: print a plain line every 5 seconds instead.
fn report_periodically(bar: &ProgressBar, finished: &AtomicBool) {
    let mut ticks = 0;
    while !finished.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
        ticks += 1;
        if ticks % 50 == 0 && !finished.load(Ordering::Relaxed) {
            let (done, total) = (bar.position(), bar.length().unwrap_or(0));
            let line = text::progress(done, total, bar.per_sec() as u64, &bar.message());
            let _ = writeln!(io::stderr(), "{:>LABEL_WIDTH$} {line}", text::PROGRESS);
        }
    }
}
