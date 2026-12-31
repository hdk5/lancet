//! Downloading files: several at a time, resumable, checked, retried across both CDNs.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ureq::Error::RequireHttpsOnly;
use ureq::http::header::{CONTENT_RANGE, RANGE};
use ureq::http::{Response, StatusCode};

use crate::core::api::{Cdn, Release};
use crate::core::error::{Error, FileAction, FileError, Result, file_error};
use crate::core::files::{remove_file, tmp_path, with_retries};
use crate::core::plan::{GameFile, disk_path, download_size};
use crate::core::report::{Event, FileStep, Progress, Report};

/// For each download attempt, whether to use the backup CDN: 4 tries on the primary,
/// 3 on the backup, then 3 more on the primary, like the official launcher.
const USE_BACKUP: [bool; 10] = [
    false, false, false, false, true, true, true, false, false, false,
];

/// Files downloaded at the same time, like the official launcher.
const PARALLEL: usize = 10;

/// Files checked at the same time, besides the downloads.
const CHECKERS: usize = 4;

/// After a pass over all files, how many more passes to make over the ones that failed.
const EXTRA_ROUNDS: usize = 3;

/// `<cdn>/<source>/<path>`, with only the file name encoded, like JavaScript's
/// `encodeURIComponent`, as the official launcher does. File names contain spaces, `[`, `]` and
/// `#`; folder names only `[` and `]`, which work as they are.
fn file_url(cdn: &str, source: &str, path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut url = format!("{}/{}", cdn.trim_end_matches('/'), source.trim_matches('/'));
    if !dir.is_empty() {
        url = format!("{url}/{dir}");
    }
    format!("{url}/{}", encode_uri_component(name))
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Why a file wasn't downloaded.
#[derive(Debug)]
pub enum DownloadError {
    /// The local disk failed. Unlike with a network error, retrying doesn't help: it stops every
    /// download.
    Disk(FileError),
    /// Another download stopped every download.
    Stopped,
    /// The request failed, or got an HTTP error status.
    Request { url: String, error: ureq::Error },
    /// The connection broke during the download.
    Interrupted { url: String, error: io::Error },
    /// A resumed download got other bytes than those asked for.
    ContentRange { url: String, range: String },
    /// The file has the wrong size, in bytes.
    Size {
        url: String,
        expected: u64,
        got: u64,
    },
    /// The file has the wrong CRC-64/XZ.
    Checksum {
        url: String,
        expected: u64,
        got: u64,
    },
}

impl From<FileError> for DownloadError {
    fn from(e: FileError) -> Self {
        DownloadError::Disk(e)
    }
}

/// A file that couldn't be downloaded, with the last attempt's error.
#[derive(Debug)]
pub struct FailedDownload {
    pub path: String,
    pub error: DownloadError,
}

/// Downloads the `files` of `release` into `dir`, reporting progress. Each stays a `.tmp` next to
/// its file. Returns how many were downloaded rather than found in place.
pub fn download_all(
    client: &ureq::Agent,
    release: &Release,
    files: &[&GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<usize> {
    // Before the threads start, so that of two folders whose names differ only in case, the second
    // one always finds the first.
    for file in files {
        if let Some(folder) = file.path.folder() {
            let folder = disk_path(dir, &folder);
            fs::create_dir_all(&folder).map_err(file_error(FileAction::Create, &folder))?;
        }
    }
    let downloader = Downloader::new(client, release, dir, report);
    let started = Instant::now();
    let (check, download): (Vec<&GameFile>, Vec<_>) = files
        .iter()
        .partition(|file| downloader.may_be_complete(file));
    let size = |files: &[&GameFile]| files.iter().map(|f| f.size).sum();
    report.progress(Progress::Started {
        files: files.len(),
        bytes: size(files),
        to_check: size(&check),
        to_download: download_size(dir, &download),
    });
    let result = downloader.rounds(&check, &download);
    report.progress(Progress::Finished);
    result?;
    let bytes = downloader.received.into_inner();
    if bytes > 0 {
        report.event(Event::Downloaded {
            bytes,
            time: started.elapsed(),
        });
    }
    Ok(downloader.downloaded.into_inner())
}

/// The download of one release, shared by its threads.
struct Downloader<'a> {
    client: &'a ureq::Agent,
    cdn: &'a Cdn,
    /// The folder of the release on the CDNs.
    source: &'a str,
    /// The install folder.
    dir: &'a Path,
    report: &'a dyn Report,
    /// Set after an error that retrying doesn't help with, to stop every download.
    stop: AtomicBool,
    /// How many files were downloaded, leaving out those found in place.
    downloaded: AtomicUsize,
    /// How many bytes came from the server, failed attempts included.
    received: AtomicU64,
}

impl<'a> Downloader<'a> {
    fn new(
        client: &'a ureq::Agent,
        release: &'a Release,
        dir: &'a Path,
        report: &'a dyn Report,
    ) -> Self {
        Downloader {
            client,
            cdn: &release.cdn,
            source: &release.manifest.source,
            dir,
            report,
            stop: AtomicBool::new(false),
            downloaded: AtomicUsize::new(0),
            received: AtomicU64::new(0),
        }
    }

    /// Does `work` on `file`, which starts with `start`, and reports when it's over.
    fn step<T>(&self, file: &GameFile, start: FileStep, work: impl FnOnce() -> T) -> T {
        file_step(self.report, file, start);
        let result = work();
        file_step(self.report, file, FileStep::Ended);
        result
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Checks the files in `check`, and downloads those in `download` and those that turn out to be
    /// damaged. Then retries the ones that failed for up to `EXTRA_ROUNDS` more passes.
    fn rounds(&self, check: &[&GameFile], download: &[&GameFile]) -> Result<()> {
        let mut failed = self.parallel(check, download)?;
        for round in 1..=EXTRA_ROUNDS {
            if failed.is_empty() {
                break;
            }
            self.report.event(Event::RetryingDownloads {
                files: failed.len(),
                round,
                rounds: EXTRA_ROUNDS,
            });
            let pending: Vec<&GameFile> = failed.into_iter().map(|(f, _)| f).collect();
            failed = self.parallel(&[], &pending)?;
        }
        if failed.is_empty() {
            return Ok(());
        }
        let failed = failed.into_iter().map(|(file, error)| FailedDownload {
            path: file.path.as_str().into(),
            error,
        });
        Err(Error::Downloads(failed.collect()))
    }

    /// Downloads the files in `download` on `PARALLEL` threads, while `CHECKERS` others check those
    /// in `check`, so that neither holds up the other. A file that fails its check is downloaded
    /// too. Returns the files that failed to download, with their errors.
    /// An error that retrying doesn't help with stops all of them at once and is returned instead:
    /// a disk error, or an address that isn't HTTPS, from the API or a redirect.
    fn parallel<'f>(
        &self,
        check: &[&'f GameFile],
        download: &[&'f GameFile],
    ) -> Result<Vec<(&'f GameFile, DownloadError)>> {
        let checkers = CHECKERS.min(check.len());
        let downloaders = PARALLEL.min(check.len() + download.len());
        let next = &AtomicUsize::new(0);
        let (sender, queue) = mpsc::channel();
        for &file in download {
            sender.send(file).unwrap();
        }
        let queue = Mutex::new(queue);
        let failed = Mutex::new(Vec::new());
        let fatal = Mutex::new(None);
        let stop = |e: Error| {
            self.stop.store(true, Ordering::Relaxed);
            fatal.lock().unwrap().get_or_insert(e);
        };
        thread::scope(|scope| {
            // Each checker has a sender, and none is left over: the queue ends with the last one.
            for sender in vec![sender; checkers] {
                scope.spawn(move || {
                    while let Some(&file) = check.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if self.stopped() {
                            break;
                        }
                        match self.step(file, FileStep::Checking, || self.check(file)) {
                            Ok(true) => self.report.progress(Progress::FileDone),
                            Ok(false) => {
                                let size = download_size(self.dir, &[file]);
                                self.report.progress(Progress::MoreToDownload(size));
                                sender.send(file).unwrap();
                            }
                            Err(e) => stop(e.into()),
                        }
                        self.report.progress(Progress::Checked(file.size));
                    }
                });
            }
            for _ in 0..downloaders {
                scope.spawn(|| {
                    // With the queue empty, waits until a file is added or the queue ends.
                    let next = || queue.lock().unwrap().recv();
                    while let Ok(file) = next() {
                        if self.stopped() {
                            break;
                        }
                        match self.step(file, FileStep::Downloading, || self.download(file)) {
                            Ok(()) => self.report.progress(Progress::FileDone),
                            Err(DownloadError::Disk(e)) => stop(e.into()),
                            Err(DownloadError::Request {
                                error: e @ RequireHttpsOnly(_),
                                ..
                            }) => {
                                stop(Error::Request(e.into()));
                            }
                            Err(e) => failed.lock().unwrap().push((file, e)),
                        }
                    }
                });
            }
        });
        match fatal.into_inner().unwrap() {
            Some(e) => Err(e),
            None => Ok(failed.into_inner().unwrap()),
        }
    }

    /// Whether the file, or its `.tmp`, has the right size, so that only its checksum can tell
    /// whether it needs to be downloaded. An empty `.tmp` isn't worth a check.
    fn may_be_complete(&self, file: &GameFile) -> bool {
        let target = disk_path(self.dir, &file.path);
        has_size(&target, file.size) || file.size > 0 && has_size(&tmp_path(&target), file.size)
    }

    /// Whether the file is in place, or an earlier run downloaded all of it to its `.tmp`. A `.tmp`
    /// of the right size but with the wrong checksum is deleted.
    fn check(&self, file: &GameFile) -> Result<bool, FileError> {
        let target = disk_path(self.dir, &file.path);
        let tmp = tmp_path(&target);
        let at = |bytes| file_step(self.report, file, FileStep::At(bytes));
        if already_in_place(&target, file, at) {
            self.report.event(Event::AlreadyInPlace {
                path: file.path.as_str(),
            });
            // A leftover .tmp would replace the good file at the end.
            remove_file(&tmp)?;
        } else if has_size(&tmp, file.size) {
            let digest =
                with_retries(|| hash_file(&tmp, at)).map_err(file_error(FileAction::Read, &tmp))?;
            if digest.sum64() != file.hash {
                remove_file(&tmp)?;
                return Ok(false);
            }
            self.downloaded.fetch_add(1, Ordering::Relaxed);
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Downloads one file, retrying across the CDNs until its size and checksum are right. Gives up
    /// at once on an error that stops everything, or when another download had one.
    fn download(&self, file: &GameFile) -> Result<(), DownloadError> {
        let target = disk_path(self.dir, &file.path);
        let mut last_error = None;
        for (attempt, &use_backup) in USE_BACKUP.iter().enumerate() {
            if attempt > 0 {
                file_step(self.report, file, FileStep::Retrying(attempt + 1));
                thread::sleep(Duration::from_secs(attempt.min(5) as u64));
            }
            if self.stopped() {
                return Err(DownloadError::Stopped);
            }
            let host = if use_backup {
                &self.cdn.back_up_cdn
            } else {
                &self.cdn.primary_cdn
            };
            let url = file_url(host, self.source, file.path.as_str());
            self.report.event(Event::Downloading {
                path: file.path.as_str(),
                url: &url,
            });
            match self.attempt(&url, &target, file) {
                Ok(()) => {
                    self.downloaded.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                Err(
                    e @ (DownloadError::Disk(_)
                    | DownloadError::Request {
                        error: RequireHttpsOnly(_),
                        ..
                    }),
                ) => {
                    return Err(e);
                }
                Err(e) if self.stopped() => return Err(e),
                Err(e) => {
                    self.report.event(Event::DownloadFailed {
                        path: file.path.as_str(),
                        attempt: attempt + 1,
                        error: &e,
                    });
                    last_error = Some(e);
                }
            }
        }
        Err(last_error.expect("at least one attempt"))
    }

    /// One attempt: downloads what's missing of the file to `<target>.tmp`, then checks its size
    /// and CRC-64/XZ. The `.tmp` replaces `target` later, once every file is downloaded
    /// (`commit::replace_files`).
    fn attempt(&self, url: &str, target: &Path, file: &GameFile) -> Result<(), DownloadError> {
        let mut partial = Partial::open(target, file, self.report)?;
        if partial.size < file.size {
            let response = self.request(url, &mut partial)?;
            self.receive(url, response, &mut partial)?;
        }
        partial.finish(url)
    }

    /// Asks for what's missing of the file. If the server can't go on from there, by refusing (416)
    /// or by sending the whole file (200), `partial` starts over.
    fn request(
        &self,
        url: &str,
        partial: &mut Partial,
    ) -> Result<Response<ureq::Body>, DownloadError> {
        let get = |from: u64| {
            let request = self.client.get(url);
            match from {
                0 => request.call(),
                _ => request.header(RANGE, format!("bytes={from}-")).call(),
            }
        };
        let response = match get(partial.size) {
            Err(ureq::Error::StatusCode(416)) if partial.size > 0 => {
                self.report.event(Event::CantResume {
                    path: partial.file.path.as_str(),
                });
                partial.delete()?;
                get(0)
            }
            response => response,
        };
        let response = response.map_err(|error| DownloadError::Request {
            url: url.into(),
            error,
        })?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            partial.start_over();
            return Ok(response);
        }
        let range = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !range.starts_with(&format!("bytes {}-", partial.size)) {
            partial.delete()?;
            return Err(DownloadError::ContentRange {
                url: url.into(),
                range: range.into(),
            });
        }
        Ok(response)
    }

    /// Adds the body of `response` to `partial`. On a network error, what was written so far stays
    /// in the `.tmp` for the next attempt.
    fn receive(
        &self,
        url: &str,
        response: Response<ureq::Body>,
        partial: &mut Partial,
    ) -> Result<(), DownloadError> {
        let mut out = partial.writer()?;
        let mut body = response.into_body().into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if self.stopped() {
                return Err(DownloadError::Stopped);
            }
            let n = body
                .read(&mut buf)
                .map_err(|error| DownloadError::Interrupted {
                    url: url.into(),
                    error,
                })?;
            if n == 0 {
                return Ok(());
            }
            self.received.fetch_add(n as u64, Ordering::Relaxed);
            self.report.progress(Progress::Received(n as u64));
            partial.write(&mut out, &buf[..n])?;
        }
    }
}

/// What's downloaded of a file so far: its `.tmp`, which an earlier run may have left. If it has to
/// be thrown away, its bytes are reported as more to download.
struct Partial<'a> {
    file: &'a GameFile,
    tmp: PathBuf,
    size: u64,
    /// The checksum of these `size` bytes.
    digest: crc64fast::Digest,
    report: &'a dyn Report,
}

impl<'a> Partial<'a> {
    /// Opens the `.tmp` of `target`, whose folder exists, or starts one. One that's bigger than the
    /// file is deleted unread.
    fn open(target: &Path, file: &'a GameFile, report: &'a dyn Report) -> Result<Self, FileError> {
        let mut partial = Partial {
            file,
            tmp: tmp_path(target),
            size: 0,
            digest: crc64fast::Digest::new(),
            report,
        };
        let size = fs::metadata(&partial.tmp).map_or(0, |m| m.len());
        if size > file.size {
            report.event(Event::PartialTooBig {
                path: file.path.as_str(),
            });
            // No more than the file's size counted as downloaded.
            partial.size = file.size;
            partial.delete()?;
        } else if size > 0 {
            // The checksum covers the whole file, so start with the bytes already downloaded.
            partial.digest = with_retries(|| hash_file(&partial.tmp, |bytes| partial.at(bytes)))
                .map_err(file_error(FileAction::Read, &partial.tmp))?;
            partial.size = size;
        }
        // Nothing gets downloaded for an empty file.
        if file.size == 0 {
            partial.writer()?;
        }
        Ok(partial)
    }

    /// Reports how far the file is.
    fn at(&self, bytes: u64) {
        file_step(self.report, self.file, FileStep::At(bytes));
    }

    /// Forgets the bytes so far. [`Partial::writer`] then overwrites them.
    fn start_over(&mut self) {
        self.report.progress(Progress::MoreToDownload(self.size));
        self.size = 0;
        self.digest = crc64fast::Digest::new();
        self.at(0);
    }

    /// Deletes the `.tmp` and starts over.
    fn delete(&mut self) -> Result<(), FileError> {
        remove_file(&self.tmp)?;
        self.start_over();
        Ok(())
    }

    /// The `.tmp`, to add bytes after those so far.
    fn writer(&self) -> Result<File, FileError> {
        let resume = self.size > 0;
        let mut options = OpenOptions::new();
        options
            .create(true)
            .write(true)
            .append(resume)
            .truncate(!resume);
        with_retries(|| options.open(&self.tmp)).map_err(file_error(FileAction::Write, &self.tmp))
    }

    /// Adds `bytes` through `out`, the [`Partial::writer`].
    fn write(&mut self, out: &mut File, bytes: &[u8]) -> Result<(), FileError> {
        out.write_all(bytes)
            .map_err(file_error(FileAction::Write, &self.tmp))?;
        self.digest.write(bytes);
        self.size += bytes.len() as u64;
        self.at(self.size);
        Ok(())
    }

    /// Checks the size and checksum. A `.tmp` that's too short stays, to be resumed; one that's
    /// wrong is deleted.
    fn finish(mut self, url: &str) -> Result<(), DownloadError> {
        let (size, crc) = (self.size, self.digest.sum64());
        if size != self.file.size {
            if size > self.file.size {
                self.delete()?;
            }
            return Err(DownloadError::Size {
                url: url.into(),
                expected: self.file.size,
                got: size,
            });
        }
        if crc != self.file.hash {
            self.delete()?;
            return Err(DownloadError::Checksum {
                url: url.into(),
                expected: self.file.hash,
                got: crc,
            });
        }
        Ok(())
    }
}

fn file_step(report: &dyn Report, file: &GameFile, step: FileStep) {
    report.progress(Progress::File {
        path: file.path.as_str(),
        size: file.size,
        step,
    });
}

/// The skip rule: whether `target` already exists with the right size and
/// checksum, e.g. because an earlier run was interrupted while replacing files.
/// Calls `at` with the bytes read so far.
fn already_in_place(target: &Path, file: &GameFile, at: impl Fn(u64)) -> bool {
    has_size(target, file.size)
        && hash_file(target, at).is_ok_and(|digest| digest.sum64() == file.hash)
}

fn has_size(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// The checksum of the file at `path`. Calls `at` with the bytes read so far.
fn hash_file(path: &Path, at: impl Fn(u64)) -> io::Result<crc64fast::Digest> {
    let mut digest = crc64fast::Digest::new();
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut read = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(digest);
        }
        digest.write(&buf[..n]);
        read += n as u64;
        at(read);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use crate::core::api::{Manifest, RequestError, test_client};
    use crate::core::commit::replace_files;
    use crate::core::test_util::{
        Recorder, crc, eventually, serve, serve_names, serve_with, test_target,
    };

    /// A release whose files are all on `host`, in `/src`.
    fn release_from(host: &str) -> Release {
        Release {
            cdn: Cdn {
                primary_cdn: host.into(),
                back_up_cdn: host.into(),
            },
            manifest: Manifest {
                source: "/src".into(),
                file: vec![],
            },
        }
    }

    #[test]
    fn files_already_in_place_are_skipped() {
        let dir = test_target("skip").parent().unwrap().to_path_buf();
        // Nothing listens on port 1: a download attempt would fail.
        let nowhere = release_from("http://127.0.0.1:1");
        let file = GameFile {
            path: "x.dll".parse().unwrap(),
            hash: crc(b"abc"),
            size: 3,
        };
        fs::write(dir.join("x.dll"), b"abc").unwrap();
        fs::write(dir.join("x.dll.tmp"), b"a").unwrap();
        let report = Recorder::default();
        let downloaded = download_all(&test_client(), &nowhere, &[&file], &dir, &report).unwrap();
        assert_eq!(downloaded, 0);
        assert_eq!((report.checked(), report.left()), (3, 0));
        assert!(!dir.join("x.dll.tmp").exists(), "leftover .tmp deleted");
        replace_files(&dir, &[&file]).unwrap();
        assert_eq!(fs::read(dir.join("x.dll")).unwrap(), b"abc");

        // Same size, different content: not skipped.
        let other = GameFile {
            hash: crc(b"xyz"),
            ..file
        };
        assert!(!already_in_place(&dir.join("x.dll"), &other, |_| {}));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `count` files named `<name><number>`, whose content is their name, as `serve_names` sends it.
    fn named_files(name: &str, count: usize) -> Vec<GameFile> {
        let file = |i| {
            let path = format!("{name}{i}");
            GameFile {
                hash: crc(path.as_bytes()),
                size: path.len() as u64,
                path: path.parse().unwrap(),
            }
        };
        (0..count).map(file).collect()
    }

    #[test]
    fn checks_go_on_while_downloads_stall() {
        let dir = test_target("stall").parent().unwrap().to_path_buf();
        // The server answers only once the gate is open.
        let gate = Arc::new(Mutex::new(()));
        let closed = gate.lock().unwrap();
        let release = release_from(&serve_with({
            let gate = gate.clone();
            move |_, path| {
                drop(gate.lock().unwrap());
                path.rsplit('/').next().unwrap().into()
            }
        }));
        let missing = named_files("missing", 2 * PARALLEL);
        let good = named_files("good", 2 * CHECKERS);
        let damaged = named_files("damaged", 2);
        for file in &good {
            fs::write(disk_path(&dir, &file.path), file.path.as_str()).unwrap();
        }
        for file in &damaged {
            fs::write(disk_path(&dir, &file.path), "DAMAGED!").unwrap();
        }
        // The missing files come first, and are more than can be downloaded at once.
        let files: Vec<&GameFile> = missing.iter().chain(&damaged).chain(&good).collect();
        let report = Recorder::default();
        let to_check: u64 = good.iter().chain(&damaged).map(|f| f.size).sum();
        let downloaded = thread::scope(|scope| {
            let download =
                scope.spawn(|| download_all(&test_client(), &release, &files, &dir, &report));
            let checked = eventually(|| report.checked() == to_check);
            drop(closed);
            assert!(checked, "bytes checked: {}", report.checked());
            download.join().unwrap().unwrap()
        });
        assert_eq!(downloaded, missing.len() + damaged.len());
        assert_eq!(report.left(), 0);
        replace_files(&dir, &files).unwrap();
        for file in files {
            let content = fs::read_to_string(disk_path(&dir, &file.path)).unwrap();
            assert_eq!(content, file.path.as_str());
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_complete_tmp_is_checked_without_a_request() {
        let dir = test_target("complete-tmp").parent().unwrap().to_path_buf();
        let files = named_files("file", 1);
        let files: Vec<&GameFile> = files.iter().collect();
        let tmp = tmp_path(&dir.join("file0"));
        let download = |host: &str| {
            let report = Recorder::default();
            let release = release_from(host);
            let downloaded = download_all(&test_client(), &release, &files, &dir, &report).unwrap();
            assert_eq!(downloaded, 1);
            assert_eq!((report.checked(), report.left()), (5, 0));
            assert_eq!(fs::read(&tmp).unwrap(), b"file0");
            report.received()
        };
        fs::write(&tmp, "file0").unwrap();
        // Nothing listens on port 1: a download attempt would fail.
        assert_eq!(download("http://127.0.0.1:1"), 0);
        // One with the wrong content is downloaded again.
        fs::write(&tmp, "wrong").unwrap();
        assert_eq!(download(&serve_names()), 5);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn steps_of_a_file() {
        use FileStep::*;

        let dir = test_target("steps").parent().unwrap().to_path_buf();
        let files = named_files("file", 1);
        let steps = |host: &str| {
            let report = Recorder::default();
            let release = release_from(host);
            let files: Vec<&GameFile> = files.iter().collect();
            download_all(&test_client(), &release, &files, &dir, &report).unwrap();
            report.steps("file0")
        };
        // What an earlier run downloaded is read first. This server can't go on from there.
        fs::write(dir.join("file0.tmp"), "fi").unwrap();
        assert_eq!(
            steps(&serve_names()),
            [Downloading, At(2), At(0), At(5), Ended]
        );
        // Nothing listens on port 1: only the check is left to do.
        assert_eq!(steps("http://127.0.0.1:1"), [Checking, At(5), Ended]);
        fs::write(dir.join("file0.tmp"), "wrong").unwrap();
        assert_eq!(
            steps(&serve_names()),
            [Checking, At(5), Ended, Downloading, At(0), At(5), Ended]
        );
        // A bad download is deleted before the next attempt.
        fs::remove_file(dir.join("file0.tmp")).unwrap();
        let (url, _) = serve(vec![("200 OK", "", b"wrong"), ("200 OK", "", b"file0")]);
        let twice = [
            [Downloading, At(0), At(5), At(0)],
            [Retrying(2), At(0), At(5), Ended],
        ];
        assert_eq!(steps(&url), twice.concat());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Answers one HTTP request; the handle yields the request.
    fn serve_once(
        status: &'static str,
        headers: &'static str,
        body: &'static [u8],
    ) -> (String, thread::JoinHandle<String>) {
        let (url, server) = serve(vec![(status, headers, body)]);
        (url, thread::spawn(move || server.join().unwrap().remove(0)))
    }

    /// One download attempt. Checks that its progress matches what's left to download afterwards,
    /// whether it fails or not.
    fn fetch(url: &str, target: &Path, file: &GameFile) -> Result<(), DownloadError> {
        let (client, report) = (test_client(), Recorder::default());
        let release = release_from("http://127.0.0.1:1");
        let dir = target.parent().unwrap();
        let left = || {
            let tmp = fs::metadata(tmp_path(target)).map_or(0, |m| m.len());
            (file.size - tmp.min(file.size)) as i64
        };
        let before = left();
        let result = Downloader::new(&client, &release, dir, &report).attempt(url, target, file);
        assert_eq!(before + report.left(), left(), "{result:?}");
        result
    }

    #[test]
    fn download_checks_size_and_checksum() {
        let target = test_target("check");
        let good = GameFile {
            path: "f".parse().unwrap(),
            hash: crc(b"abc"),
            size: 3,
        };

        let (url, _) = serve_once("200 OK", "", b"abc");
        fetch(&url, &target, &good).unwrap();
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abc");
        assert!(!target.exists(), "replaced only at the end");
        // A complete .tmp is checked without a request (there's no server now).
        fetch("http://127.0.0.1:1/", &target, &good).unwrap();
        fs::remove_file(tmp_path(&target)).unwrap();

        let (url, _) = serve_once("200 OK", "", b"abc");
        let err = fetch(&url, &target, &GameFile { hash: 1, ..good }).unwrap_err();
        assert!(
            matches!(err, DownloadError::Checksum { expected: 1, .. }),
            "{err:?}"
        );
        assert!(!tmp_path(&target).exists(), "a bad download is deleted");

        let (url, _) = serve_once("200 OK", "", b"abc");
        let err = fetch(
            &url,
            &target,
            &GameFile {
                path: "f".parse().unwrap(),
                hash: 1,
                size: 4,
            },
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                DownloadError::Size {
                    expected: 4,
                    got: 3,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(
            tmp_path(&target).exists(),
            "a short download is kept for resuming"
        );
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn a_tmp_held_open_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = test_target("held-tmp").parent().unwrap().to_path_buf();
        // The test server sends each file's name as its content.
        let files = ["in-place", "partial", "too-big", "empty"].map(|name| GameFile {
            path: name.parse().unwrap(),
            hash: crc(name.as_bytes()),
            size: name.len() as u64,
        });
        fs::write(dir.join("in-place"), "in-place").unwrap();
        let held = [
            ("in-place", "in"),
            ("partial", "par"),
            ("too-big", "too-big-by-far"),
            ("empty", ""),
        ]
        .map(|(name, content)| {
            let tmp = tmp_path(&dir.join(name));
            fs::write(&tmp, content).unwrap();
            let mut options = OpenOptions::new();
            options.read(true).share_mode(0).open(&tmp).unwrap()
        });
        let closer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let files: Vec<&GameFile> = files.iter().collect();
        let release = release_from(&serve_names());
        let report = Recorder::default();
        let downloaded = download_all(&test_client(), &release, &files, &dir, &report).unwrap();
        closer.join().unwrap();
        assert_eq!(downloaded, 3);
        replace_files(&dir, &files).unwrap();
        for file in files {
            let content = fs::read_to_string(disk_path(&dir, &file.path)).unwrap();
            assert_eq!(content, file.path.as_str());
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_resumes_partial_file() {
        let target = test_target("resume");
        fs::write(tmp_path(&target), b"ab").unwrap();
        let (url, server) = serve_once(
            "206 Partial Content",
            "Content-Range: bytes 2-2/3\r\n",
            b"c",
        );
        fetch(
            &url,
            &target,
            &GameFile {
                path: "f".parse().unwrap(),
                hash: crc(b"abc"),
                size: 3,
            },
        )
        .unwrap();
        assert!(server.join().unwrap().contains("range: bytes=2-"));
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abc");
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    fn download_restarts_when_range_is_ignored() {
        let target = test_target("restart");
        fs::write(tmp_path(&target), b"xy").unwrap();
        let (url, _) = serve_once("200 OK", "", b"abc");
        fetch(
            &url,
            &target,
            &GameFile {
                path: "f".parse().unwrap(),
                hash: crc(b"abc"),
                size: 3,
            },
        )
        .unwrap();
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abc");
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    fn download_restarts_after_a_bigger_tmp_or_416() {
        let target = test_target("tmp-rules");
        let file = GameFile {
            path: "f".parse().unwrap(),
            hash: crc(b"abc"),
            size: 3,
        };
        // Bigger than the file: deleted, and the whole file is asked for.
        fs::write(tmp_path(&target), b"abcd").unwrap();
        let (url, server) = serve_once("200 OK", "", b"abc");
        fetch(&url, &target, &file).unwrap();
        assert!(!server.join().unwrap().contains("range:"));
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abc");

        // 416 to a resume: deleted, and asked for again from the start in the same attempt.
        fs::write(tmp_path(&target), b"x").unwrap();
        let (url, server) = serve(vec![
            ("416 Range Not Satisfiable", "", b""),
            ("200 OK", "", b"abc"),
        ]);
        fetch(&url, &target, &file).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[0].contains("range: bytes=1-"));
        assert!(!requests[1].contains("range:"));
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abc");
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    fn download_refuses_other_bytes_than_asked_for() {
        let target = test_target("content-range");
        let file = GameFile {
            path: "f".parse().unwrap(),
            hash: crc(b"abc"),
            size: 3,
        };
        fs::write(tmp_path(&target), b"ab").unwrap();
        let (url, _) = serve_once(
            "206 Partial Content",
            "Content-Range: bytes 1-2/3\r\n",
            b"bc",
        );
        let err = fetch(&url, &target, &file).unwrap_err();
        assert!(
            matches!(&err, DownloadError::ContentRange { range, .. } if range == "bytes 1-2/3"),
            "{err:?}"
        );
        assert!(!tmp_path(&target).exists(), "the next attempt starts over");
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    fn download_keeps_what_came_before_the_connection_broke() {
        let target = test_target("broken");
        let file = GameFile {
            path: "f".parse().unwrap(),
            hash: crc(b"abcdef"),
            size: 6,
        };
        // Promises 6 bytes, but closes the connection after 3.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/f", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabc")
                .unwrap();
        });
        let err = fetch(&url, &target, &file).unwrap_err();
        server.join().unwrap();
        assert!(matches!(err, DownloadError::Interrupted { .. }), "{err:?}");
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abc");
        // The next attempt goes on from there.
        let (url, server) = serve_once(
            "206 Partial Content",
            "Content-Range: bytes 3-5/6\r\n",
            b"def",
        );
        fetch(&url, &target, &file).unwrap();
        assert!(server.join().unwrap().contains("range: bytes=3-"));
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"abcdef");
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_empty_file_needs_no_request() {
        let target = test_target("empty");
        let file = GameFile {
            path: "f".parse().unwrap(),
            hash: crc(b""),
            size: 0,
        };
        fetch("http://127.0.0.1:1/", &target, &file).unwrap();
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"");
        // Also over a leftover .tmp.
        fs::write(tmp_path(&target), b"x").unwrap();
        fetch("http://127.0.0.1:1/", &target, &file).unwrap();
        assert_eq!(fs::read(tmp_path(&target)).unwrap(), b"");
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }

    #[test]
    fn disk_errors_stop_everything() {
        let dir = test_target("disk-error").parent().unwrap().to_path_buf();
        // The names are as long as a system allows, so with `.tmp` they're too long, and the files
        // can't be written. Retrying wouldn't help, so there's no retry (that would take a minute).
        // The files are empty, so nothing is requested either. The other files are being checked
        // meanwhile.
        let nowhere = release_from("http://127.0.0.1:1");
        let files: Vec<GameFile> = (0..3)
            .map(|i| GameFile {
                path: format!("{i}{}", "x".repeat(254)).parse().unwrap(),
                hash: 0,
                size: 0,
            })
            .collect();
        let good = named_files("good", 100);
        for file in &good {
            fs::write(disk_path(&dir, &file.path), file.path.as_str()).unwrap();
        }
        let all: Vec<&GameFile> = good.iter().chain(&files).collect();
        let started = std::time::Instant::now();
        let err =
            download_all(&test_client(), &nowhere, &all, &dir, &Recorder::default()).unwrap_err();
        assert!(matches!(err, Error::File(_)), "{err:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cdn_without_https_stops_everything() {
        let dir = test_target("plain-http").parent().unwrap().to_path_buf();
        let client = ureq::Agent::config_builder().https_only(true).build();
        let file = GameFile {
            path: "x".parse().unwrap(),
            hash: 0,
            size: 1,
        };
        let release = release_from("http://127.0.0.1:1");
        let started = std::time::Instant::now();
        let report = Recorder::default();
        let err = download_all(&client.into(), &release, &[&file], &dir, &report).unwrap_err();
        assert!(
            matches!(&err, Error::Request(RequestError::Http(RequireHttpsOnly(url)))
                if url == "http://127.0.0.1:1/src/x"),
            "{err:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(1), "no retries");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn downloads_many_files_in_parallel() {
        let dir = test_target("parallel").parent().unwrap().to_path_buf();
        let release = release_from(&serve_names());
        let files: Vec<GameFile> = (0..25)
            .map(|i| {
                let name = format!("file{i}.bin");
                GameFile {
                    path: format!("sub/{name}").parse().unwrap(),
                    hash: crc(name.as_bytes()),
                    size: name.len() as u64,
                }
            })
            .collect();
        let all: Vec<&GameFile> = files.iter().collect();
        // One is in place already, and one partly downloaded.
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(disk_path(&dir, &files[0].path), "file0.bin").unwrap();
        fs::write(tmp_path(&disk_path(&dir, &files[1].path)), "file").unwrap();
        let report = Recorder::default();
        let downloaded = download_all(&test_client(), &release, &all, &dir, &report).unwrap();
        assert_eq!(downloaded, 24);
        let total: u64 = files.iter().map(|f| f.size).sum();
        assert_eq!((report.checked(), report.left()), (files[0].size, 0));
        assert_eq!(report.received(), total - files[0].size);
        replace_files(&dir, &all).unwrap();
        for f in &files {
            assert_eq!(
                fs::read(disk_path(&dir, &f.path)).unwrap(),
                f.path.as_str().trim_start_matches("sub/").as_bytes()
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Calls the real API of each server and downloads its smallest file.
    /// Runs only when `LANCET_LIVE_TESTS` is set, since it needs the network.
    #[test]
    fn live_download() {
        use crate::core::api::Api;
        use crate::core::plan::game_files;
        use crate::core::server::Server;

        if std::env::var_os("LANCET_LIVE_TESTS").is_none() {
            return;
        }
        for server in Server::ALL {
            let report = Recorder::default();
            let api = Api::connect(server, &report);
            let release = api.release(&api.game_config().unwrap()).unwrap();
            let files = game_files(&release.manifest.file).unwrap();
            let file = files
                .iter()
                .filter(|f| f.size > 0)
                .min_by_key(|f| f.size)
                .unwrap();
            let dir = test_target(&format!("live-{}", server.name))
                .parent()
                .unwrap()
                .to_path_buf();
            download_all(&api.client, &release, &[file], &dir, &report).unwrap();
            assert_eq!(report.left(), 0, "{} {:?}", server.name, file.path);
            assert_eq!(report.received(), file.size);
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn crc64_is_xz_variant() {
        let mut digest = crc64fast::Digest::new();
        digest.write(b"123456789");
        assert_eq!(digest.sum64(), 0x995D_C9BB_DF19_39FA);
    }

    #[test]
    fn urls() {
        assert_eq!(
            file_url(
                "https://cdn.example/",
                "/Arknights_EN-043.0.0-game",
                "Arknights.exe"
            ),
            "https://cdn.example/Arknights_EN-043.0.0-game/Arknights.exe"
        );
        assert_eq!(
            file_url("https://cdn.example", "src", "Arknights_Data/a b#.dat"),
            "https://cdn.example/src/Arknights_Data/a%20b%23.dat"
        );
        assert_eq!(
            file_url(
                "https://cdn.example",
                "/src",
                "dir/sub/char_003_kalts_sale#14.ab"
            ),
            "https://cdn.example/src/dir/sub/char_003_kalts_sale%2314.ab"
        );
        assert_eq!(
            file_url("https://c", "/s", "a/[uc]x y.ab"),
            "https://c/s/a/%5Buc%5Dx%20y.ab"
        );
    }
}
