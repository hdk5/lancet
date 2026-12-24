//! The launcher API: signed requests and what they return.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use rustls::crypto::aws_lc_rs;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::http::StatusCode;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::core::error::{Error, Result};
use crate::core::report::{Event, Report};
use crate::core::server::Server;

/// The salt the official launcher signs API requests with.
const SALT: &str = "DE7108E9B2842FD460F4777702727869";

/// The official launcher's version sent in signed requests when its update feed can't be read.
const FALLBACK_LAUNCHER_VERSION: &str = "1.8.1";

/// How long reading the update feed may take in all. It's only for the version above, so a slow
/// connection shouldn't hold everything else up.
const FEED_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait before each further attempt at a request that failed.
const RETRY_WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

/// No further attempt starts this long after the first one: when connecting takes until its
/// timeout, one more attempt is enough.
const RETRY_FOR: Duration = Duration::from_secs(20);

/// What the official launcher sends: its requests go through axios 1.5.0 in Node.
const USER_AGENT: &str = "axios/1.5.0";

/// The API's `{code, msg, data}` envelope. `data` is read as plain JSON first: an error reply's
/// `data` (often `{}`) doesn't fit what a success carries, and its `msg` must not get lost.
#[derive(Deserialize)]
struct ApiResponse {
    code: i64,
    #[serde(default)]
    msg: String,
    #[serde(default)]
    data: serde_json::Value,
}

/// Why a request failed.
#[derive(Debug)]
pub enum RequestError {
    /// No answer that could be read, or for a file list, an HTTP error status.
    Http(ureq::Error),
    /// The API answered, but not with what was asked for.
    Reply {
        url: String,
        status: StatusCode,
        problem: ReplyProblem,
    },
}

/// What's wrong with a reply of the API.
#[derive(Debug)]
pub enum ReplyProblem {
    /// It isn't the API's envelope.
    Unreadable(ureq::Error),
    /// The server's own error.
    Refused { code: i64, msg: String },
    /// A success that carries nothing.
    NoData,
    /// A success that carries something else.
    Unexpected(serde_json::Error),
}

impl From<ureq::Error> for RequestError {
    fn from(e: ureq::Error) -> Self {
        RequestError::Http(e)
    }
}

/// Why the official launcher's update feed gave no version.
#[derive(Debug)]
pub enum FeedError {
    Request(ureq::Error),
    NoVersion,
}

/// What an address the API gave is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Address {
    Cdn,
    BackupCdn,
    FileList,
}

#[derive(Deserialize)]
pub struct GameConfig {
    pub game_latest_version: String,
    pub game_latest_file_path: String,
    pub game_start_exe_name: String,
    #[serde(default)]
    pub game_start_params: Vec<String>,
    #[serde(default)]
    pub game_uninstall_script: String,
}

#[derive(Deserialize)]
pub struct Cdn {
    pub primary_cdn: String,
    pub back_up_cdn: String,
}

#[derive(Deserialize)]
struct ManifestUrl {
    url: String,
}

#[derive(Deserialize)]
pub struct Manifest {
    pub source: String,
    pub file: Vec<FileEntry>,
}

/// What's needed to download a version: the CDN hosts and its file list.
pub struct Release {
    pub cdn: Cdn,
    pub manifest: Manifest,
}

#[derive(Deserialize, Clone)]
pub struct FileEntry {
    pub path: String,
    pub hash: String,
    pub size: String,
}

/// The launcher API of one server.
pub struct Api<'a> {
    /// Also downloads files from the CDNs.
    pub client: ureq::Agent,
    pub server: &'static Server,
    /// The official launcher's version, sent in signed requests as the official launcher does.
    launcher_version: String,
    report: &'a dyn Report,
}

impl<'a> Api<'a> {
    /// Gets ready for requests to `server`: reads the official launcher's current version from its
    /// update feed. If the feed can't be read, requests carry `FALLBACK_LAUNCHER_VERSION`.
    pub fn connect(server: &'static Server, report: &'a dyn Report) -> Self {
        let client = agent(true);
        let url = server.launcher_feed;
        let version = read_feed(&client, url)
            .map_err(FeedError::Request)
            .and_then(|feed| feed_version(&feed).ok_or(FeedError::NoVersion));
        match &version {
            Ok(version) => report.event(Event::LauncherVersion { version, url }),
            Err(error) => report.event(Event::NoLauncherVersion {
                url,
                fallback: FALLBACK_LAUNCHER_VERSION,
                error,
            }),
        }
        Api {
            client,
            server,
            launcher_version: version.unwrap_or_else(|_| FALLBACK_LAUNCHER_VERSION.into()),
            report,
        }
    }

    /// An API that reads no feed, with a client that can also use the plain-HTTP servers tests run
    /// on this computer.
    #[cfg(test)]
    pub fn for_tests(server: &'static Server, report: &'a dyn Report) -> Self {
        Api {
            client: test_client(),
            server,
            launcher_version: FALLBACK_LAUNCHER_VERSION.into(),
            report,
        }
    }

    /// The latest version, and how to start it.
    pub fn game_config(&self) -> Result<GameConfig> {
        self.get("/api/launcher/game/config", &[])
    }

    /// What's needed to download the version in `game`.
    pub fn release(&self, game: &GameConfig) -> Result<Release> {
        let cdn: Cdn = self.get("/api/launcher/advanced/game/download/cdn", &[])?;
        require_https(Address::Cdn, &cdn.primary_cdn)?;
        require_https(Address::BackupCdn, &cdn.back_up_cdn)?;
        let manifest = self.file_list(&game.game_latest_version, &game.game_latest_file_path)?;
        Ok(Release { cdn, manifest })
    }

    /// The file list of a version, given by its version and `basis` (`game_latest_file_path`).
    pub fn file_list(&self, version: &str, basis: &str) -> Result<Manifest> {
        // Both may come from the local manifest.json, so ureq encodes them: a `&`, `#` or space
        // must stay part of the value.
        let query = [("version", version), ("file_path", basis)];
        let manifest_url: ManifestUrl = self.get("/api/launcher/game/config/json", &query)?;
        // A version the server doesn't know gets a reply without a URL, not an error.
        if manifest_url.url.is_empty() {
            return Err(Error::NoFileList {
                version: version.into(),
            });
        }
        require_https(Address::FileList, &manifest_url.url)?;
        let manifest = with_retries(self.report, || {
            let mut response = self.client.get(&manifest_url.url).call()?;
            Ok(response.body_mut().read_json()?)
        })?;
        Ok(manifest)
    }

    /// GET an API endpoint and unwrap its `{code, msg, data}` envelope. ureq encodes the `query`.
    fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let url = format!("{}{path}", self.server.api);
        let data = with_retries(self.report, || self.request(&url, query))?;
        Ok(data)
    }

    /// One attempt at an API request.
    fn request<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<T, RequestError> {
        // An HTTP error status may still carry the envelope, with the server's message.
        let mut response = self
            .client
            .get(url)
            .query_pairs(query.iter().copied())
            .config()
            .http_status_as_error(false)
            .build()
            .header(
                "Authorization",
                auth_header(self.server.tag, &self.launcher_version, unix_time()),
            )
            .call()?;
        let status = response.status();
        let problem = match response.body_mut().read_json() {
            Ok(reply) => match unwrap_reply(reply) {
                Ok(data) => return Ok(data),
                Err(problem) => problem,
            },
            Err(e) => ReplyProblem::Unreadable(e),
        };
        Err(RequestError::Reply {
            url: url.into(),
            status,
            problem,
        })
    }
}

/// A client that can also use the plain-HTTP servers tests run on this computer.
#[cfg(test)]
pub fn test_client() -> ureq::Agent {
    agent(false)
}

/// Runs `request`, and again after each of `RETRY_WAITS` if it fails in a way that may pass, with
/// an event, since the user waits meanwhile. File downloads have retries of their own.
fn with_retries<T>(
    report: &dyn Report,
    mut request: impl FnMut() -> Result<T, RequestError>,
) -> Result<T, RequestError> {
    let started = Instant::now();
    for (i, wait) in RETRY_WAITS.into_iter().enumerate() {
        match request() {
            Err(e) if may_pass(&e) && started.elapsed() < RETRY_FOR => {
                report.event(Event::RequestRetry {
                    error: &e,
                    attempt: i + 2,
                    attempts: RETRY_WAITS.len() + 1,
                });
                thread::sleep(wait);
            }
            result => return result,
        }
    }
    request()
}

/// Whether the request that failed with `e` may work when tried again: the connection failed or
/// broke, or the server had a problem of its own. An answer that says no doesn't change.
fn may_pass(e: &RequestError) -> bool {
    let server_problem = |status: u16| status == 429 || status >= 500;
    let e = match e {
        RequestError::Reply { status, .. } if !status.is_success() => {
            return server_problem(status.as_u16());
        }
        RequestError::Http(e) => e,
        RequestError::Reply {
            problem: ReplyProblem::Unreadable(e),
            ..
        } => e,
        RequestError::Reply { .. } => return false,
    };
    match e {
        ureq::Error::StatusCode(status) => server_problem(*status),
        // A connection that broke while JSON was being read from it.
        ureq::Error::Json(e) => e.is_io() || e.is_eof(),
        _ => matches!(
            e,
            ureq::Error::Io(_)
                | ureq::Error::Timeout(_)
                | ureq::Error::HostNotFound
                | ureq::Error::ConnectionFailed
                | ureq::Error::Protocol(_)
        ),
    }
}

/// Stops unless `url`, the one the API gave for `address`, is HTTPS. Files are checked only
/// with CRC-64, which can be forged on purpose, so they're only as safe as the connection.
fn require_https(address: Address, url: &str) -> Result<()> {
    if !url
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        return Err(Error::NotHttps {
            address,
            url: url.into(),
        });
    }
    Ok(())
}

/// The HTTP client for the API and the CDNs: with `https_only`, HTTPS only, redirects included,
/// since files are only checked with CRC-64 (see [`require_https`]). No limit on a whole request,
/// since large files take minutes, but 15 seconds to connect, and an attempt fails when no
/// data arrives for 30 seconds. TLS is rustls everywhere; the system checks certificates (the
/// certificate store on Windows, the CA certificates on Linux), so trusted proxies keep working.
/// Proxies come from `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`.
fn agent(https_only: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(https_only)
        .user_agent(USER_AGENT)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .root_certs(RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(Arc::new(aws_lc_rs::default_provider()))
                .build(),
        )
        .build()
        .into()
}

/// The `data` of a reply, or what's wrong with it: `code` is checked before `data` is read
/// as `T`.
fn unwrap_reply<T: DeserializeOwned>(reply: ApiResponse) -> Result<T, ReplyProblem> {
    if reply.code != 200 {
        return Err(ReplyProblem::Refused {
            code: reply.code,
            msg: reply.msg,
        });
    }
    if reply.data.is_null() {
        return Err(ReplyProblem::NoData);
    }
    serde_json::from_value(reply.data).map_err(ReplyProblem::Unexpected)
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The text of the update feed at `url`, if it arrives within [`FEED_TIMEOUT`].
fn read_feed(client: &ureq::Agent, url: &str) -> Result<String, ureq::Error> {
    let request = client
        .get(url)
        .config()
        .timeout_global(Some(FEED_TIMEOUT))
        .build();
    request.call()?.body_mut().read_to_string()
}

/// The `version:` line of a `latest.yml` feed, if it looks like a version: it goes into the
/// signed JSON header unescaped.
fn feed_version(feed: &str) -> Option<String> {
    let value = feed
        .lines()
        .find_map(|line| line.strip_prefix("version:"))?;
    let value = value.trim().trim_matches(['"', '\'']);
    let ok = !value.is_empty()
        && value.len() <= 32
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    ok.then(|| value.to_string())
}

/// The signed `Authorization` header. All requests are GETs, so the signed body is empty.
fn auth_header(tag: &str, version: &str, time: u64) -> String {
    let head = format!(r#"{{"game_tag":"{tag}","time":{time},"version":"{version}"}}"#);
    let sign: String = Md5::digest(format!("{head}{SALT}"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!(r#"{{"head":{head},"sign":"{sign}"}}"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::test_util::{Recorder, serve};

    #[test]
    fn api_replies() {
        let unwrap =
            |json: &str| unwrap_reply::<Cdn>(serde_json::from_str::<ApiResponse>(json).unwrap());

        let ok = unwrap(r#"{"code":200,"msg":"","data":{"primary_cdn":"a","back_up_cdn":"b"}}"#);
        assert_eq!(ok.unwrap().back_up_cdn, "b");
        // An error's data doesn't fit, but its message still comes through.
        let err = unwrap(r#"{"code":500,"msg":"try again later","data":{}}"#).err();
        assert!(
            matches!(&err, Some(ReplyProblem::Refused { code: 500, msg }) if msg == "try again later"),
            "{err:?}"
        );
        let err = unwrap(r#"{"code":401}"#).err();
        assert!(
            matches!(&err, Some(ReplyProblem::Refused { code: 401, msg }) if msg.is_empty()),
            "{err:?}"
        );
        // Success without data, or with data of the wrong shape.
        let err = unwrap(r#"{"code":200,"msg":"ok"}"#).err();
        assert!(matches!(err, Some(ReplyProblem::NoData)), "{err:?}");
        let err = unwrap(r#"{"code":200,"data":{"primary_cdn":1}}"#).err();
        assert!(matches!(err, Some(ReplyProblem::Unexpected(_))), "{err:?}");
    }

    /// The server's message in an error reply.
    fn message(e: &RequestError) -> Option<&str> {
        match e {
            RequestError::Reply {
                problem: ReplyProblem::Refused { msg, .. },
                ..
            } => Some(msg),
            _ => None,
        }
    }

    #[test]
    fn requests_are_retried() {
        let ok = r#"{"code":200,"data":{"primary_cdn":"a","back_up_cdn":"b"}}"#.as_bytes();
        let get = |responses| {
            let (url, server) = serve(responses);
            let report = Recorder::default();
            let api = Api::for_tests(Server::EN, &report);
            let result = with_retries(&report, || api.request::<Cdn>(&url, &[]));
            // The server ends once every response is sent: each was asked for.
            let requests = server.join().unwrap().len();
            assert_eq!(report.request_retries(), requests - 1);
            result.map(|cdn| cdn.primary_cdn)
        };
        // The server's own problems, with and without the envelope, then an answer.
        let failed = br#"{"code":500,"msg":"try later","data":{}}"#;
        let responses = vec![
            ("503 Service Unavailable", "", &b"busy"[..]),
            ("500 Internal Server Error", "", failed),
            ("200 OK", "", ok),
        ];
        assert_eq!(get(responses).unwrap(), "a");
        // An answer that says no is final, and keeps the server's message.
        let refused = br#"{"code":100400,"msg":"bad sign"}"#;
        for status in ["200 OK", "400 Bad Request"] {
            let err = get(vec![(status, "", &refused[..])]).unwrap_err();
            assert_eq!(message(&err), Some("bad sign"), "{err:?}");
        }
        // So does the last attempt's error.
        let err = get(vec![("500 Internal Server Error", "", &failed[..]); 3]).unwrap_err();
        assert_eq!(message(&err), Some("try later"), "{err:?}");
        // A connection that fails.
        let refused = test_client().get("http://127.0.0.1:1/").call().unwrap_err();
        assert!(may_pass(&refused.into()));
    }

    #[test]
    fn https_only() {
        require_https(Address::Cdn, "https://cdn.example").unwrap();
        require_https(Address::Cdn, "HTTPS://cdn.example/x").unwrap();
        for bad in ["http://cdn.example", "cdn.example", "", "ftp://cdn.example"] {
            let err = require_https(Address::Cdn, bad).unwrap_err();
            assert!(
                matches!(&err, Error::NotHttps { address: Address::Cdn, url } if url == bad),
                "{err:?}"
            );
        }
        // The client itself refuses plain HTTP, redirects included, before connecting.
        let err = agent(true).get("http://127.0.0.1:1/").call().unwrap_err();
        assert!(matches!(err, ureq::Error::RequireHttpsOnly(_)), "{err}");
    }

    #[test]
    fn auth_header_matches_reference() {
        // Reference computed independently of lancet, from the official launcher's algorithm.
        assert_eq!(
            auth_header("Arknights_EN", "1.8.1", 1_800_000_000),
            r#"{"head":{"game_tag":"Arknights_EN","time":1800000000,"version":"1.8.1"},"sign":"3ab7ed77c77917ded089a8cec0143aad"}"#
        );
    }

    #[test]
    fn launcher_feed_version() {
        let feed = "version: 1.8.1\nfiles:\n  - url: x-1.8.1-setup.exe\n    version: 9\n";
        assert_eq!(feed_version(feed).as_deref(), Some("1.8.1"));
        assert_eq!(
            feed_version("version: '2.0.0-beta'\n").as_deref(),
            Some("2.0.0-beta")
        );
        for bad in ["", "files: []", "version:", "version: 1\"2", "version: a b"] {
            assert_eq!(feed_version(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_silent_feed_is_given_up_on() {
        // Connections are accepted, but never answered.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/latest.yml", listener.local_addr().unwrap());
        let started = std::time::Instant::now();
        let err = read_feed(&test_client(), &url).unwrap_err();
        assert!(matches!(err, ureq::Error::Timeout(_)), "{err:?}");
        assert!(started.elapsed() < FEED_TIMEOUT * 2);
    }

    /// Reads each server's real feed. Runs only when `LANCET_LIVE_TESTS` is set.
    #[test]
    fn live_launcher_feed() {
        if std::env::var_os("LANCET_LIVE_TESTS").is_none() {
            return;
        }
        let client = agent(true);
        for server in Server::ALL {
            let feed = client
                .get(server.launcher_feed)
                .call()
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap();
            assert!(feed_version(&feed).is_some(), "{}: {feed}", server.name);
        }
    }
}
