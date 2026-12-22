//! Helpers shared by several modules' tests.

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::thread;

use crate::core::api::GameConfig;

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

/// Records reported bytes and retries of requests, and ignores everything else.
#[derive(Default)]
pub struct Recorder {
    bytes: std::sync::atomic::AtomicI64,
    request_retries: std::sync::atomic::AtomicUsize,
}

impl Recorder {
    /// Bytes counted as downloaded.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(std::sync::atomic::Ordering::Relaxed) as u64
    }

    pub fn request_retries(&self) -> usize {
        self.request_retries
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl crate::core::report::Report for Recorder {
    fn event(&self, event: crate::core::report::Event<'_>) {
        if let crate::core::report::Event::RequestRetry { .. } = event {
            self.request_retries
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn progress(&self, progress: crate::core::report::Progress) {
        use crate::core::report::Progress;
        use std::sync::atomic::Ordering;
        match progress {
            Progress::Bytes(n) => self.bytes.fetch_add(n as i64, Ordering::Relaxed),
            Progress::BytesUndone(n) => self.bytes.fetch_sub(n as i64, Ordering::Relaxed),
            _ => 0,
        };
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
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            thread::spawn(move || {
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..n]);
                let path = request.split(' ').nth(1).unwrap_or_default();
                let name = path.rsplit('/').next().unwrap_or_default().to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    name.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(name.as_bytes()).unwrap();
            });
        }
    });
    url
}
