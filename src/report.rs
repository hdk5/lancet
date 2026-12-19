//! How the work reports what it's doing: as events, which the caller turns
//! into output. The console version is in `console`.

/// Something worth telling the user.
pub enum Event<'a> {
    /// A line of normal output.
    Info(&'a str),
    /// Something went wrong, but the work goes on.
    Warning(&'a str),
    /// Detail shown only with `-v`: URLs and per-file actions.
    Detail(&'a str),
    /// A download of this many files and bytes starts.
    DownloadStarted { files: usize, bytes: u64 },
    /// Bytes downloaded, or found already downloaded.
    Bytes(u64),
    /// Bytes counted by a failed attempt, taken back: the next attempt counts its own.
    BytesUndone(u64),
    /// A file is downloaded and checked, or found already in place.
    FileDone,
    /// A download attempt failed; the file is tried again.
    Retry {
        path: &'a str,
        attempt: usize,
        error: &'a str,
    },
    /// The download is over, whether it succeeded or not.
    DownloadFinished,
}

/// Receives events, possibly from several download threads at once.
pub trait Report: Sync {
    fn event(&self, event: Event<'_>);
}

impl dyn Report + '_ {
    pub fn info(&self, text: &str) {
        self.event(Event::Info(text));
    }

    pub fn warning(&self, text: &str) {
        self.event(Event::Warning(text));
    }

    pub fn detail(&self, text: &str) {
        self.event(Event::Detail(text));
    }
}

/// A size in binary units for messages, such as `3.61 GiB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.2} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(2048), "2.00 KiB");
        assert_eq!(bytes(3_879_295_689), "3.61 GiB");
    }
}
