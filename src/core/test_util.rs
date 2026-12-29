//! Helpers shared by several modules' tests.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::core::api::GameConfig;
use crate::core::server::Server;

pub fn test_game() -> GameConfig {
    GameConfig {
        game_latest_version: "043.0.0".into(),
        game_latest_file_path: "prod/ZIP_TEMP/Arknights_EN_TEMP/Arknights_EN-043.0.0-game.zip"
            .into(),
        game_start_exe_name: "Arknights".into(),
        game_start_params: vec![],
        game_uninstall_script: String::new(),
    }
}

/// A server like EN, but with its API at `url`, and without an update feed.
pub fn test_server(url: &str) -> &'static Server {
    Box::leak(Box::new(Server {
        api: String::from(url).leak(),
        launcher_feed: "",
        ..*Server::EN
    }))
}

pub fn crc(data: &[u8]) -> u64 {
    let mut digest = crc64fast::Digest::new();
    digest.write(data);
    digest.sum64()
}

/// A file path in a new, empty folder for one test. A folder left by an earlier run, whose
/// process ID was the same, is emptied first.
pub fn test_target(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lancet-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.join("file")
}

/// Copies a program to run the copy. On Linux, `cp` does it: a file that's open for writing can't
/// be run, and a program that another test is just starting has a copy of every file this process
/// has open until it runs.
pub fn copy_program(from: &Path, to: &Path) {
    if cfg!(windows) {
        fs::copy(from, to).unwrap();
    } else {
        assert!(
            Command::new("cp")
                .args([from, to])
                .status()
                .unwrap()
                .success()
        );
    }
}

/// Starts a stand-in for a program at `path`, waiting for input that never comes: a copy of
/// cmd.exe on Windows, of sh elsewhere.
pub fn start_stand_in(path: &Path) -> Child {
    let shell = if cfg!(windows) {
        let system = PathBuf::from(std::env::var("SystemRoot").unwrap());
        system.join("System32").join("cmd.exe")
    } else {
        PathBuf::from("/bin/sh")
    };
    copy_program(&shell, path);
    Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// Whether `check` succeeds within a few seconds. For what a program that another test is just
/// starting can get in the way of: on Linux it's a copy of this process until it runs.
pub fn eventually(mut check: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if check() {
            return true;
        }
        if started.elapsed() > Duration::from_secs(5) {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Records reported progress, the total of a finished download and retries of requests, and ignores
/// everything else.
#[derive(Default)]
pub struct Recorder {
    checked: std::sync::atomic::AtomicU64,
    left: std::sync::atomic::AtomicI64,
    received: std::sync::atomic::AtomicU64,
    request_retries: std::sync::atomic::AtomicUsize,
    steps: std::sync::Mutex<Vec<(String, crate::core::report::FileStep)>>,
}

impl Recorder {
    /// Bytes of the files checked.
    pub fn checked(&self) -> u64 {
        self.checked.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Bytes left to download, starting from 0 if no start was reported.
    pub fn left(&self) -> i64 {
        self.left.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Bytes that came from the server, as the end of a download reports them.
    pub fn received(&self) -> u64 {
        self.received.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What happened to the file at `path`.
    pub fn steps(&self, path: &str) -> Vec<crate::core::report::FileStep> {
        let steps = self.steps.lock().unwrap();
        let of_file = steps.iter().filter(|(file, _)| file == path);
        of_file.map(|&(_, step)| step).collect()
    }

    pub fn request_retries(&self) -> usize {
        self.request_retries
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl crate::core::report::Report for Recorder {
    fn event(&self, event: crate::core::report::Event<'_>) {
        use crate::core::report::Event;
        use std::sync::atomic::Ordering;
        match event {
            Event::RequestRetry { .. } => {
                self.request_retries.fetch_add(1, Ordering::Relaxed);
            }
            Event::Downloaded { bytes, .. } => {
                self.received.fetch_add(bytes, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    fn progress(&self, progress: crate::core::report::Progress<'_>) {
        use crate::core::report::Progress;
        use std::sync::atomic::Ordering;
        let more = |n: u64| self.left.fetch_add(n as i64, Ordering::Relaxed);
        match progress {
            Progress::Started { to_download, .. } => drop(more(to_download)),
            Progress::MoreToDownload(n) => drop(more(n)),
            Progress::Received(n) => drop(self.left.fetch_sub(n as i64, Ordering::Relaxed)),
            Progress::Checked(n) => drop(self.checked.fetch_add(n, Ordering::Relaxed)),
            Progress::File { path, step, .. } => {
                self.steps.lock().unwrap().push((path.into(), step));
            }
            Progress::FileDone | Progress::Finished => {}
        }
    }
}

/// A response to send: status line, extra headers and body.
pub type Response = (&'static str, &'static str, &'static [u8]);

/// Answers HTTP requests on a local port with `responses`, one each, in order. Returns the
/// URL and a handle that yields the requests it received.
pub fn serve(responses: Vec<Response>) -> (String, thread::JoinHandle<Vec<String>>) {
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

/// Serves any number of HTTP requests on a local port; each response body is the requested
/// file name. Returns the base URL.
pub fn serve_names() -> String {
    serve_with(|_, path| file_name(path).into())
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

/// A reply of the launcher API that carries `data`.
fn api_reply(data: Value) -> String {
    json!({"code": 200, "msg": "", "data": data}).to_string()
}

/// Runs a server whose API refuses every request. Returns its URL.
pub fn serve_refusals() -> String {
    serve_with(|_, _| json!({"code": 100400, "msg": "no"}).to_string())
}

/// Runs a server, API and CDN in one, for a game with these versions, each with its files; the
/// last one is the latest. Each file's content is its name. Returns the URL.
pub fn serve_game(versions: &'static [(&str, &[&str])]) -> String {
    serve_with(move |url, path| {
        // The file list of a version is found by its version and `game_latest_file_path`, which
        // here are the same.
        let list = |version: &str| versions.iter().find(|(v, _)| *v == version);
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        match path {
            "/api/launcher/game/config" => {
                let (latest, _) = versions.last().unwrap();
                api_reply(json!({
                    "game_latest_version": latest,
                    "game_latest_file_path": latest,
                    "game_start_exe_name": "Arknights",
                }))
            }
            "/api/launcher/advanced/game/download/cdn" => {
                api_reply(json!({"primary_cdn": url, "back_up_cdn": url}))
            }
            "/api/launcher/game/config/json" => {
                let known = versions
                    .iter()
                    .find(|(v, _)| query == format!("version={v}&file_path={v}"));
                let url = known.map_or(String::new(), |(v, _)| format!("{url}/lists/{v}"));
                api_reply(json!({"url": url}))
            }
            _ => match path.strip_prefix("/lists/").and_then(list) {
                Some((_, files)) => {
                    let files = files.iter().map(|path| {
                        let content = file_name(path);
                        json!({
                            "path": path,
                            "hash": crc(content.as_bytes()).to_string(),
                            "size": content.len().to_string(),
                        })
                    });
                    json!({"source": "/src", "file": files.collect::<Vec<_>>()}).to_string()
                }
                None => file_name(path).into(),
            },
        }
    })
}

/// Serves any number of HTTP requests on a local port with what `answer` gives for the base URL
/// and the requested path. Returns the base URL.
pub fn serve_with(answer: impl Fn(&str, &str) -> String + Clone + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let base = url.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (answer, base) = (answer.clone(), base.clone());
            thread::spawn(move || {
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..n]);
                let path = request.split(' ').nth(1).unwrap_or_default();
                let body = answer(&base, path);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(body.as_bytes()).unwrap();
            });
        }
    });
    url
}
