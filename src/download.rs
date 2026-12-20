//! Downloading files: several at a time, resumable, checked, retried across both CDNs.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ureq::http::StatusCode;
use ureq::http::header::{CONTENT_RANGE, RANGE};

use crate::api::Cdn;
use crate::plan::GameFile;
use crate::report::{Event, Report};

/// For each download attempt, whether to use the backup CDN: 4 tries on the primary,
/// 3 on the backup, then 3 more on the primary, like the official launcher.
const USE_BACKUP: [bool; 10] = [
    false, false, false, false, true, true, true, false, false, false,
];

/// Files downloaded at the same time, like the official launcher.
const PARALLEL: usize = 10;

/// After a pass over all files, how many more passes to make over the ones that failed.
const EXTRA_ROUNDS: usize = 3;

/// `<cdn>/<source>/<path>`, with the file name encoded like JavaScript's `encodeURIComponent`
/// (file names contain spaces, `[`, `]` and `#`; folder names don't). `path` is normalized, with
/// the system's separator, which no segment contains.
fn file_url(cdn: &str, source: &str, path: &str) -> String {
    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
    let (dir, name) = path
        .rsplit_once('/')
        .map_or(("", path.as_str()), |(d, n)| (d, n));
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

/// A failure on the local disk, such as a full disk or a file that can't be written. Unlike a
/// network error, retrying doesn't help: it stops every download.
#[derive(Debug)]
struct DiskError(String);

impl fmt::Display for DiskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `result`, with an error marked as a [`DiskError`] described by `what`.
fn disk<T>(result: io::Result<T>, what: impl FnOnce() -> String) -> Result<T> {
    result.map_err(|e| anyhow::Error::new(e).context(DiskError(what())))
}

/// Downloads all files, reporting progress as events.
pub fn download_all(
    client: &ureq::Agent,
    cdn: &Cdn,
    source: &str,
    files: &[&GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<()> {
    let bytes = files.iter().map(|f| f.size).sum();
    report.event(Event::DownloadStarted {
        files: files.len(),
        bytes,
    });
    let result = download_rounds(client, cdn, source, files, dir, report);
    report.event(Event::DownloadFinished);
    result
}

/// Downloads all files, then retries the ones that failed for up to `EXTRA_ROUNDS` more passes.
fn download_rounds(
    client: &ureq::Agent,
    cdn: &Cdn,
    source: &str,
    files: &[&GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<()> {
    let mut failed = download_parallel(client, cdn, source, files, dir, report)?;
    for round in 1..=EXTRA_ROUNDS {
        if failed.is_empty() {
            break;
        }
        report.warning(&format!(
            "{} files failed; retrying (round {round} of {EXTRA_ROUNDS})",
            failed.len()
        ));
        let pending: Vec<&GameFile> = failed.into_iter().map(|(f, _)| f).collect();
        failed = download_parallel(client, cdn, source, &pending, dir, report)?;
    }
    if !failed.is_empty() {
        let list: Vec<String> = failed
            .iter()
            .take(10)
            .map(|(f, e)| format!("  {}: {e:#}", f.path))
            .collect();
        bail!(
            "{} files couldn't be downloaded; run lancet again to retry:\n{}",
            failed.len(),
            list.join("\n")
        );
    }
    Ok(())
}

/// Downloads `files` on `PARALLEL` threads. Returns the files that failed, with their errors.
/// A disk error stops all of them at once and is returned instead.
fn download_parallel<'a>(
    client: &ureq::Agent,
    cdn: &Cdn,
    source: &str,
    files: &[&'a GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<Vec<(&'a GameFile, anyhow::Error)>> {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failed = Mutex::new(Vec::new());
    let fatal = Mutex::new(None);
    thread::scope(|scope| {
        for _ in 0..PARALLEL.min(files.len()) {
            scope.spawn(|| {
                while let Some(&file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match download(client, cdn, source, file, dir, &stop, report) {
                        Ok(()) => report.event(Event::FileDone),
                        Err(e) if e.is::<DiskError>() => {
                            stop.store(true, Ordering::Relaxed);
                            fatal.lock().unwrap().get_or_insert(e);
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

/// Downloads one file, retrying across the CDNs until its size and checksum are right. Gives up
/// at once on a disk error, or when `stop` is set because another download had one.
fn download(
    client: &ureq::Agent,
    cdn: &Cdn,
    source: &str,
    file: &GameFile,
    dir: &Path,
    stop: &AtomicBool,
    report: &dyn Report,
) -> Result<()> {
    let target = dir.join(&file.path);
    if already_in_place(&target, file) {
        report.detail(&format!("{}: already in place", file.path));
        // A leftover .tmp would replace the good file at the end.
        let tmp = tmp_path(&target);
        if tmp.exists() {
            disk(fs::remove_file(&tmp), || {
                format!("can't delete {}", tmp.display())
            })?;
        }
        report.event(Event::Bytes(file.size));
        return Ok(());
    }
    let mut last_error = None;
    for (attempt, &use_backup) in USE_BACKUP.iter().enumerate() {
        if attempt > 0 {
            thread::sleep(Duration::from_secs(attempt.min(5) as u64));
        }
        if stop.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        let host = if use_backup {
            &cdn.back_up_cdn
        } else {
            &cdn.primary_cdn
        };
        let url = file_url(host, source, &file.path);
        report.detail(&format!("{}: downloading {url}", file.path));
        match download_once(client, &url, &target, file, stop, report) {
            Ok(()) => return Ok(()),
            Err(e) if e.is::<DiskError>() || stop.load(Ordering::Relaxed) => return Err(e),
            Err(e) => {
                report.event(Event::Retry {
                    path: &file.path,
                    attempt: attempt + 1,
                    error: &format!("{e:#}"),
                });
                last_error = Some(e);
            }
        }
    }
    Err(last_error
        .expect("at least one attempt")
        .context(format!("couldn't download {}", file.path)))
}

/// One attempt: stream the file to `<target>.tmp` and check its size and
/// CRC-64/XZ. An existing `.tmp` that's smaller than the file is resumed with a `Range` request;
/// one of the right size is only checked; a bigger one is deleted unread and the file starts
/// over. So does a `.tmp` the server refuses to resume (416) or resumes from the start (200).
/// The `.tmp` replaces `target` later, once every file is downloaded (`commit::replace_files`).
fn download_once(
    client: &ureq::Agent,
    url: &str,
    target: &Path,
    file: &GameFile,
    stop: &AtomicBool,
    report: &dyn Report,
) -> Result<()> {
    if let Some(dir) = target.parent() {
        disk(fs::create_dir_all(dir), || {
            format!("can't create {}", dir.display())
        })?;
    }
    let tmp = tmp_path(target);
    let delete_tmp = || {
        disk(fs::remove_file(&tmp), || {
            format!("can't delete {}", tmp.display())
        })
    };
    let mut size = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if size > file.size {
        report.detail(&format!(
            "{}: the .tmp is too big; starting over",
            file.path
        ));
        delete_tmp()?;
        size = 0;
    }
    // The checksum covers the whole file, so start with the bytes already downloaded.
    let mut digest = crc64fast::Digest::new();
    if size > 0 {
        disk(hash_file_into(&mut digest, &tmp), || {
            format!("can't read {}", tmp.display())
        })?;
    }
    let mut counted = Counted { report, bytes: 0 };
    counted.add(size);
    if file.size == 0 {
        disk(File::create(&tmp), || {
            format!("can't write {}", tmp.display())
        })?;
    }

    if size < file.size {
        let response = loop {
            let mut request = client.get(url);
            if size > 0 {
                request = request.header(RANGE, format!("bytes={size}-"));
            }
            match request.call() {
                Err(ureq::Error::StatusCode(416)) if size > 0 => {
                    report.detail(&format!("{}: can't resume; starting over", file.path));
                    delete_tmp()?;
                    size = 0;
                    digest = crc64fast::Digest::new();
                    counted.reset();
                }
                response => break response?,
            }
        };
        let resumed = response.status() == StatusCode::PARTIAL_CONTENT;
        if resumed {
            let range = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            if !range.starts_with(&format!("bytes {size}-")) {
                delete_tmp()?;
                bail!("unexpected Content-Range {range:?} from {url}");
            }
        } else if size > 0 {
            // The server sent the whole file instead: start over.
            size = 0;
            digest = crc64fast::Digest::new();
            counted.reset();
        }
        let opened = OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&tmp);
        let mut out = disk(opened, || format!("can't write {}", tmp.display()))?;
        let mut body = response.into_body().into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                bail!("stopped");
            }
            // On a network error, what was written so far stays in the .tmp file for the next attempt.
            let n = body
                .read(&mut buf)
                .with_context(|| format!("download of {url} failed"))?;
            if n == 0 {
                break;
            }
            digest.write(&buf[..n]);
            disk(out.write_all(&buf[..n]), || {
                format!("can't write {}", tmp.display())
            })?;
            size += n as u64;
            counted.add(n as u64);
        }
    }

    if size != file.size {
        if size > file.size {
            delete_tmp()?;
        }
        bail!("got {size} bytes from {url}, expected {}", file.size);
    }
    let crc = digest.sum64();
    if crc != file.hash {
        delete_tmp()?;
        bail!(
            "checksum mismatch for {url}: expected {}, got {crc}",
            file.hash
        );
    }
    counted.keep();
    Ok(())
}

/// The skip rule: whether `target` already exists with the right size and
/// checksum, e.g. because an earlier run was interrupted while replacing files.
fn already_in_place(target: &Path, file: &GameFile) -> bool {
    if !fs::metadata(target).is_ok_and(|m| m.is_file() && m.len() == file.size) {
        return false;
    }
    let mut digest = crc64fast::Digest::new();
    hash_file_into(&mut digest, target).is_ok() && digest.sum64() == file.hash
}

/// The bytes of one download attempt reported as progress. If the attempt fails, they're
/// taken back: the next attempt counts the bytes it starts from itself.
struct Counted<'a> {
    report: &'a dyn Report,
    bytes: u64,
}

impl Counted<'_> {
    fn add(&mut self, n: u64) {
        self.report.event(Event::Bytes(n));
        self.bytes += n;
    }

    fn reset(&mut self) {
        self.report.event(Event::BytesUndone(self.bytes));
        self.bytes = 0;
    }

    /// The file is done: leave its bytes counted.
    fn keep(mut self) {
        self.bytes = 0;
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.report.event(Event::BytesUndone(self.bytes));
        }
    }
}

pub fn tmp_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

fn hash_file_into(digest: &mut crc64fast::Digest, path: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        digest.write(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::commit::replace_files;
    use crate::test_util::{Recorder, crc, serve_names, test_target};

    #[test]
    fn files_already_in_place_are_skipped() {
        let dir = test_target("skip").parent().unwrap().to_path_buf();
        // Nothing listens on port 1: a download attempt would fail.
        let nowhere = Cdn {
            primary_cdn: "http://127.0.0.1:1".into(),
            back_up_cdn: "http://127.0.0.1:1".into(),
        };
        let file = GameFile {
            path: "x.dll".into(),
            hash: crc(b"abc"),
            size: 3,
        };
        fs::write(dir.join("x.dll"), b"abc").unwrap();
        fs::write(dir.join("x.dll.tmp"), b"a").unwrap();
        let client = crate::api::test_client();
        let report = Recorder::default();
        let go = AtomicBool::new(false);
        download(&client, &nowhere, "/s", &file, &dir, &go, &report).unwrap();
        assert_eq!(report.bytes(), 3);
        assert!(!dir.join("x.dll.tmp").exists(), "leftover .tmp deleted");
        replace_files(&dir, &[&file]).unwrap();
        assert_eq!(fs::read(dir.join("x.dll")).unwrap(), b"abc");

        // Same size, different content: not skipped.
        let other = GameFile {
            hash: crc(b"xyz"),
            ..file
        };
        assert!(!already_in_place(&dir.join("x.dll"), &other));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A response to send: status line, extra headers and body.
    type Response = (&'static str, &'static str, &'static [u8]);

    /// Answers HTTP requests on a local port with `responses`, one each, in order. Returns the
    /// URL and a handle that yields the requests it received.
    fn serve(responses: Vec<Response>) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, headers, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).unwrap();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
                requests.push(String::from_utf8_lossy(&request[..n]).to_lowercase());
            }
            requests
        });
        (url, server)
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

    /// One download attempt, with progress recorded and ignored.
    fn fetch(url: &str, target: &Path, file: &GameFile) -> Result<()> {
        let go = AtomicBool::new(false);
        let client = crate::api::test_client();
        download_once(&client, url, target, file, &go, &Recorder::default())
    }

    #[test]
    fn download_checks_size_and_checksum() {
        let target = test_target("check");
        let good = GameFile {
            path: "f".into(),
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
        assert!(err.to_string().contains("checksum mismatch"), "{err:#}");
        assert!(!tmp_path(&target).exists(), "a bad download is deleted");

        let (url, _) = serve_once("200 OK", "", b"abc");
        let err = fetch(
            &url,
            &target,
            &GameFile {
                path: "f".into(),
                hash: 1,
                size: 4,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("expected 4"), "{err:#}");
        assert!(
            tmp_path(&target).exists(),
            "a short download is kept for resuming"
        );
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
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
                path: "f".into(),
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
                path: "f".into(),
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
            path: "f".into(),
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
    fn disk_errors_stop_everything() {
        let dir = test_target("disk-error").parent().unwrap().to_path_buf();
        // A file where a folder should be: the .tmp can't be created. Retrying wouldn't help,
        // so there's no retry (that would take a minute), and no request (nothing listens).
        fs::write(dir.join("blocker"), "").unwrap();
        let nowhere = Cdn {
            primary_cdn: "http://127.0.0.1:1".into(),
            back_up_cdn: "http://127.0.0.1:1".into(),
        };
        let files: Vec<GameFile> = (0..3)
            .map(|i| GameFile {
                path: format!("blocker/{i}"),
                hash: 0,
                size: 1,
            })
            .collect();
        let all: Vec<&GameFile> = files.iter().collect();
        let started = std::time::Instant::now();
        let err = download_all(
            &crate::api::test_client(),
            &nowhere,
            "/s",
            &all,
            &dir,
            &Recorder::default(),
        )
        .unwrap_err();
        assert!(err.is::<DiskError>(), "{err:#}");
        assert!(started.elapsed() < Duration::from_secs(5));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn downloads_many_files_in_parallel() {
        let client = crate::api::test_client();
        let dir = test_target("parallel").parent().unwrap().to_path_buf();
        let host = serve_names();
        let cdn = Cdn {
            primary_cdn: host.clone(),
            back_up_cdn: host,
        };
        let files: Vec<GameFile> = (0..25)
            .map(|i| {
                let name = format!("file{i}.bin");
                GameFile {
                    path: format!("sub/{name}"),
                    hash: crc(name.as_bytes()),
                    size: name.len() as u64,
                }
            })
            .collect();
        let all: Vec<&GameFile> = files.iter().collect();
        let report = Recorder::default();
        download_all(&client, &cdn, "/src", &all, &dir, &report).unwrap();
        assert_eq!(report.bytes(), files.iter().map(|f| f.size).sum::<u64>());
        replace_files(&dir, &all).unwrap();
        for f in &files {
            assert_eq!(
                fs::read(dir.join(&f.path)).unwrap(),
                f.path.trim_start_matches("sub/").as_bytes()
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Calls the real API of each server and downloads its smallest file.
    /// Runs only when `LANCET_LIVE_TESTS` is set, since it needs the network.
    #[test]
    fn live_download() {
        use crate::api::{GameConfig, api_get, fetch_manifest};
        use crate::plan::game_files;
        use crate::server::Server;

        if std::env::var_os("LANCET_LIVE_TESTS").is_none() {
            return;
        }
        let client = crate::api::test_client();
        for server in Server::ALL {
            let game: GameConfig = api_get(&client, server, "/api/launcher/game/config").unwrap();
            let release = fetch_manifest(&client, server, &game).unwrap();
            let files = game_files(&release.manifest.file).unwrap();
            let file = files
                .iter()
                .filter(|f| f.size > 0)
                .min_by_key(|f| f.size)
                .unwrap();
            let dir = test_target(&format!("live-{}", server.name()))
                .parent()
                .unwrap()
                .to_path_buf();
            let source = &release.manifest.source;
            let report = Recorder::default();
            let go = AtomicBool::new(false);
            download(&client, &release.cdn, source, file, &dir, &go, &report).unwrap();
            assert_eq!(report.bytes(), file.size, "{} {}", server.name(), file.path);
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
        let nested = ["Arknights_Data", "a b#.dat"].join(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(
            file_url("https://cdn.example", "src", &nested),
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
