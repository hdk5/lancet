//! Shows events in the console: messages as lines, a download as one
//! progress line redrawn in place, or a plain line every 5 seconds when output isn't a terminal.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use indicatif::{BinaryBytes, ProgressBar, ProgressStyle};

use crate::report::{Event, Report};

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
        bar.set_style(
            ProgressStyle::with_template(
                "{percent:>3}% [{wide_bar}] {binary_bytes}/{binary_total_bytes} {binary_bytes_per_sec} ETA {eta} {msg}",
            )
            .expect("valid template")
            .progress_chars("=> "),
        );
        bar.set_message(format!("files 0/{files}"));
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
        match event {
            Event::Info(text) => self.print(text, false),
            Event::Warning(text) => self.print(text, true),
            Event::Detail(text) if self.verbose => self.print(text, false),
            Event::Detail(_) => {}
            Event::Retry {
                path,
                attempt,
                error,
            } if self.verbose => self.print(&format!("{path} (attempt {attempt}): {error}"), true),
            Event::Retry { .. } => {}
            Event::DownloadStarted { files, bytes } => self.start(files, bytes),
            Event::Bytes(n) => self.with_bar(|d| d.bar.inc(n)),
            Event::BytesUndone(n) => self.with_bar(|d| d.bar.dec(n)),
            Event::FileDone => self.with_bar(|d| {
                let done = d.done.fetch_add(1, Ordering::Relaxed) + 1;
                d.bar.set_message(format!("files {done}/{}", d.files));
            }),
            Event::DownloadFinished => {
                if let Some(d) = self.download.lock().unwrap().take() {
                    d.finished.store(true, Ordering::Relaxed);
                    d.bar.finish_and_clear();
                }
            }
        }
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
            let _ = writeln!(
                io::stderr(),
                "{}% {} / {}, {}/s, {}",
                (done * 100).checked_div(total).unwrap_or(100),
                BinaryBytes(done),
                BinaryBytes(total),
                BinaryBytes(bar.per_sec() as u64),
                bar.message()
            );
        }
    }
}
