//! Reading and writing on the console. Events and errors are shown as lines of text, and a download
//! as one progress line redrawn in place, or a plain line every 5 seconds when output isn't a
//! terminal. Colors are left out there too, and when `NO_COLOR` is set.

use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use console::{Style, Term};
use indicatif::{
    BinaryBytes, HumanDuration, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle,
};

use super::file_lines::FileLines;
use super::text::{self, Kind, Line, Message};
use crate::core::{Error, Event, Progress, Report};
use crate::platform;

/// The width that labels are aligned to the right of.
pub const LABEL_WIDTH: usize = 12;

/// The width of the progress bar, on a terminal with room for it.
const BAR_WIDTH: u16 = 30;

/// The most the rest of the progress line takes.
// With all parts at their longest, for less than 100 GiB and 100,000 files:
//  Downloading 100%   1023.99 MiB/99.99 GiB  1023.99 KiB/s  ETA 89m  99999/99999
const NUMBERS_WIDTH: u16 = 78;

pub struct Console {
    verbose: bool,
    download: Mutex<Option<Download>>,
}

/// A download in progress.
struct Download {
    bar: ProgressBar,
    /// Drawn along with the bar. Only with `-v`, on a terminal.
    file_lines: Option<FileLines>,
    work: Work,
    /// Set when the download ends, to stop the plain-line thread.
    finished: Arc<AtomicBool>,
}

/// What there is to check and to download. Both go on at once at very different speeds, so each is
/// a hidden bar of its own, for its speed and time left. Neither ever goes back.
#[derive(Clone)]
struct Work {
    /// The size of all files, also what was found downloaded.
    total: u64,
    /// Only counts, but as a bar too, so that clones share the count.
    files: ProgressBar,
    check: ProgressBar,
    download: ProgressBar,
}

impl Work {
    fn new(files: usize, total: u64, to_check: u64, to_download: u64) -> Self {
        let hidden =
            |length| ProgressBar::with_draw_target(Some(length), ProgressDrawTarget::hidden());
        Work {
            total,
            files: hidden(files as u64),
            check: hidden(to_check),
            download: hidden(to_download),
        }
    }

    fn more_to_download(&self, bytes: u64) {
        // The time without anything to download doesn't count for the speed.
        if left(&self.download) == 0 {
            self.download.reset_eta();
        }
        self.download.inc_length(bytes);
    }

    /// The bytes that are neither left to check nor to download.
    fn done(&self) -> u64 {
        self.total
            .saturating_sub(left(&self.check) + left(&self.download))
    }

    /// Whether to show the download rather than the check: until only the check goes on.
    fn downloading(&self) -> bool {
        left(&self.download) > 0 || left(&self.check) == 0
    }

    fn label(&self) -> &'static str {
        match self.downloading() {
            true => text::DOWNLOADING,
            false => text::CHECKING,
        }
    }

    /// The bytes per second of what the label says.
    fn speed(&self) -> u64 {
        match self.downloading() {
            true => self.download.per_sec() as u64,
            false => self.check.per_sec() as u64,
        }
    }

    /// The time until both are finished, once their speeds are known.
    fn time_left(&self) -> Option<Duration> {
        let mut longest = Duration::ZERO;
        for bar in [&self.check, &self.download] {
            if left(bar) > 0 {
                longest = match bar.per_sec() > 0.0 {
                    true => longest.max(bar.eta()),
                    false => return None,
                };
            }
        }
        Some(longest)
    }

    fn files_done(&self) -> String {
        text::files_done(self.files.position(), self.files.length().unwrap_or(0))
    }
}

fn left(bar: &ProgressBar) -> u64 {
    bar.length().unwrap_or(0).saturating_sub(bar.position())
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
        let lines = lines.iter().map(|line| {
            let label_style = match line.kind {
                Kind::Fact | Kind::Problem => Style::new().bold(),
                Kind::Step => Style::new().cyan().bright().bold(),
                Kind::Done => Style::new().green().bright().bold(),
            };
            let value_style = match line.kind {
                Kind::Problem => Style::new().yellow().bright(),
                Kind::Fact | Kind::Step | Kind::Done => Style::new(),
            };
            let note_style = match line.note_kind {
                Kind::Fact => Style::new().dim(),
                Kind::Step => Style::new().cyan().bright().dim(),
                Kind::Done => Style::new().green().bright().dim(),
                Kind::Problem => Style::new().yellow().bright().dim(),
            };
            let label = label_style.apply_to(format!("{:>LABEL_WIDTH$}", line.label));
            let mut text = label.to_string();
            if !line.value.is_empty() {
                text = format!("{text} {}", value_style.apply_to(&line.value));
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

    fn start(&self, work: Work) {
        let bar = ProgressBar::new(work.total).with_position(work.done());
        let file_lines = (self.verbose && !bar.is_hidden()).then(FileLines::default);
        let (_, columns) = Term::stderr().size();
        let mut template = format!("{{label:>{LABEL_WIDTH}.cyan.bright.bold}} {{percent:>3}}%");
        // On a narrow terminal, the bar gets the room that's left. If that could be none, there's no
        // bar at all.
        if columns >= NUMBERS_WIDTH + BAR_WIDTH {
            template += &format!(" {{bar:{BAR_WIDTH}.cyan/dim}}");
        } else if columns >= NUMBERS_WIDTH {
            template += " {wide_bar:.cyan/dim}";
        }
        template += "  {binary_bytes}/{binary_total_bytes}  {speed}  ETA {time_left}  {files_done}";
        if file_lines.is_some() {
            template += "\n{file_lines}";
        }
        // The bar's own speed and time left would mix those of the check and the download.
        let key = |write: fn(&Work, &mut dyn fmt::Write) -> fmt::Result| {
            let work = work.clone();
            move |_: &ProgressState, out: &mut dyn fmt::Write| {
                let _ = write(&work, out);
            }
        };
        let file_lines_key = file_lines.clone();
        // Characters that the usual Windows console fonts have, and that tell the two parts of the
        // bar apart without colors.
        bar.set_style(
            ProgressStyle::with_template(&template)
                .expect("valid template")
                .with_key("label", key(|work, out| out.write_str(work.label())))
                .with_key(
                    "speed",
                    key(|work, out| write!(out, "{}/s", BinaryBytes(work.speed()))),
                )
                .with_key(
                    "time_left",
                    key(|work, out| match work.time_left() {
                        Some(time) => write!(out, "{:#}", HumanDuration(time)),
                        None => out.write_str("-"),
                    }),
                )
                .with_key(
                    "files_done",
                    key(|work, out| out.write_str(&work.files_done())),
                )
                .with_key(
                    "file_lines",
                    move |_: &ProgressState, out: &mut dyn fmt::Write| {
                        let file_lines = file_lines_key
                            .as_ref()
                            .expect("only in the template with -v");
                        let _ = out.write_str(&file_lines.text());
                    },
                )
                .progress_chars("━╸─"),
        );
        bar.enable_steady_tick(Duration::from_millis(200));
        let finished = Arc::new(AtomicBool::new(false));
        if bar.is_hidden() {
            let (work, finished) = (work.clone(), finished.clone());
            thread::spawn(move || report_periodically(&work, &finished));
        }
        *self.download.lock().unwrap() = Some(Download {
            bar,
            file_lines,
            work,
            finished,
        });
    }

    /// Whether the files being worked on have lines of their own.
    fn shows_files(&self) -> bool {
        let download = self.download.lock().unwrap();
        download.as_ref().is_some_and(|d| d.file_lines.is_some())
    }

    fn with_bar(&self, f: impl FnOnce(&Download)) {
        if let Some(d) = &*self.download.lock().unwrap() {
            f(d);
            d.bar.set_position(d.work.done());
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
            Message::FileDetail(line) if self.verbose => {
                // Normal output may go elsewhere than those lines.
                if !(self.shows_files() && io::stdout().is_terminal()) {
                    self.status(&[line]);
                }
            }
            Message::FileWarning(text) if self.verbose && !self.shows_files() => {
                self.warning(&text);
            }
            Message::Detail(_) | Message::FileDetail(_) | Message::FileWarning(_) => {}
        }
    }

    fn progress(&self, progress: Progress<'_>) {
        match progress {
            Progress::Started {
                files,
                bytes,
                to_check,
                to_download,
            } => self.start(Work::new(files, bytes, to_check, to_download)),
            Progress::Checked(n) => self.with_bar(|d| d.work.check.inc(n)),
            Progress::Received(n) => self.with_bar(|d| d.work.download.inc(n)),
            Progress::MoreToDownload(n) => self.with_bar(|d| d.work.more_to_download(n)),
            Progress::FileDone => self.with_bar(|d| d.work.files.inc(1)),
            Progress::File { path, size, step } => {
                if let Some(d) = &*self.download.lock().unwrap()
                    && let Some(file_lines) = &d.file_lines
                {
                    file_lines.step(path, size, step);
                }
            }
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
fn report_periodically(work: &Work, finished: &AtomicBool) {
    let mut ticks = 0;
    while !finished.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
        ticks += 1;
        if ticks % 50 == 0 && !finished.load(Ordering::Relaxed) {
            let line = text::progress(work.done(), work.total, work.speed(), &work.files_done());
            let _ = writeln!(io::stderr(), "{:>LABEL_WIDTH$} {line}", work.label());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Instant;

    #[test]
    fn work_done_and_left() {
        // 10 of 100 bytes are in a .tmp.
        let work = Work::new(3, 100, 40, 50);
        assert_eq!((work.done(), work.label()), (10, "Downloading"));
        // A damaged file moves from one to the other.
        work.more_to_download(15);
        work.check.inc(15);
        assert_eq!(work.done(), 10);
        work.download.inc(65);
        assert_eq!((work.done(), work.label()), (75, "Checking"));
        work.check.inc(25);
        assert_eq!((work.done(), work.label()), (100, "Downloading"));
        assert_eq!(work.time_left(), Some(Duration::ZERO));
    }

    #[test]
    fn clones_share_the_file_count() {
        let work = Work::new(3, 100, 40, 50);
        let clone = work.clone();
        work.files.inc(1);
        assert_eq!(clone.files_done(), "1/3");
    }

    #[test]
    fn speed_and_time_left() {
        let started = Instant::now();
        let work = Work::new(1, 1_000_000, 1_000_000, 0);
        assert_eq!(work.time_left(), None);
        thread::sleep(Duration::from_millis(300));
        work.check.inc(900_000);
        assert!(work.speed() > 0);
        assert!(work.time_left().is_some());

        // The speed of the check doesn't count for the download, nor the time before it.
        work.more_to_download(1000);
        assert_eq!(work.time_left(), None);
        thread::sleep(Duration::from_millis(50));
        work.download.inc(500);
        let speed = work.speed() as f64;
        let since_start = 500.0 / started.elapsed().as_secs_f64();
        assert!(speed > 1.5 * since_start, "{speed} {since_start}");
        assert!(speed < 500.0 / 0.05 * 1.1, "{speed}");
        assert!(work.time_left().is_some());
    }
}
