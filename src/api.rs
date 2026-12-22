//! The launcher API: signed requests and what they return.

use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use md5::{Digest, Md5};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::http::StatusCode;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::report::Report;
use crate::server::Server;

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

/// The official launcher's current version, once read from its update feed.
static LAUNCHER_VERSION: OnceLock<String> = OnceLock::new();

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

/// The CDN hosts and the file list of the version in `game`.
pub fn fetch_manifest(
    client: &ureq::Agent,
    server: Server,
    game: &GameConfig,
    report: &dyn Report,
) -> Result<Release> {
    let cdn: Cdn = api_get(
        client,
        server,
        "/api/launcher/advanced/game/download/cdn",
        report,
    )?;
    require_https("the CDN", &cdn.primary_cdn)?;
    require_https("the backup CDN", &cdn.back_up_cdn)?;
    let manifest = fetch_file_list(
        client,
        server,
        &game.game_latest_version,
        &game.game_latest_file_path,
        report,
    )?;
    Ok(Release { cdn, manifest })
}

/// The file list of a version, given by its version and `basis` (`game_latest_file_path`).
pub fn fetch_file_list(
    client: &ureq::Agent,
    server: Server,
    version: &str,
    basis: &str,
    report: &dyn Report,
) -> Result<Manifest> {
    // Both may come from the local manifest.json, so ureq encodes them: a `&`, `#` or space must
    // stay part of the value.
    let query = [("version", version), ("file_path", basis)];
    let path = "/api/launcher/game/config/json";
    let manifest_url: ManifestUrl = api_get_query(client, server, path, &query, report)?;
    // A version the server doesn't know gets a reply without a URL, not an error.
    if manifest_url.url.is_empty() {
        bail!("the server has no file list for {version}");
    }
    require_https("the file list", &manifest_url.url)?;
    with_retries(report, || {
        let mut response = client.get(&manifest_url.url).call()?;
        Ok(response.body_mut().read_json()?)
    })
}

/// Runs `request`, and again after each of `RETRY_WAITS` if it fails in a way that may pass, with
/// a warning, since the user waits meanwhile. File downloads have retries of their own.
fn with_retries<T>(report: &dyn Report, mut request: impl FnMut() -> Result<T>) -> Result<T> {
    let started = Instant::now();
    for (i, wait) in RETRY_WAITS.into_iter().enumerate() {
        match request() {
            Err(e) if may_pass(&e) && started.elapsed() < RETRY_FOR => {
                report.warning(&format!(
                    "Request failed: {e:#}; retrying (attempt {} of {})",
                    i + 2,
                    RETRY_WAITS.len() + 1
                ));
                thread::sleep(wait);
            }
            result => return result,
        }
    }
    request()
}

/// Whether the request that failed with `e` may work when tried again: the connection failed or
/// broke, or the server had a problem of its own. An answer that says no doesn't change.
fn may_pass(e: &anyhow::Error) -> bool {
    match e.downcast_ref::<ureq::Error>() {
        Some(ureq::Error::StatusCode(status)) => *status == 429 || *status >= 500,
        // A connection that broke while JSON was being read from it.
        Some(ureq::Error::Json(e)) => e.is_io() || e.is_eof(),
        Some(e) => matches!(
            e,
            ureq::Error::Io(_)
                | ureq::Error::Timeout(_)
                | ureq::Error::HostNotFound
                | ureq::Error::ConnectionFailed
                | ureq::Error::Protocol(_)
        ),
        None => false,
    }
}

/// Stops unless `url`, an address the API gave for `what`, is HTTPS. Files are checked only
/// with CRC-64, which can be forged on purpose, so they're only as safe as the connection.
fn require_https(what: &str, url: &str) -> Result<()> {
    if !url
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        bail!(
            "the server gave {what} as {url}, which isn't HTTPS; lancet only downloads over HTTPS"
        );
    }
    Ok(())
}

/// The HTTP client for the API and the CDNs: HTTPS only, redirects included, since files are
/// only checked with CRC-64 (see [`require_https`]). No limit on a whole request,
/// since large files take minutes, but 15 seconds to connect, and an attempt fails when no
/// data arrives for 30 seconds. TLS is rustls everywhere; the system checks certificates (the
/// certificate store on Windows, the CA certificates on Linux), so trusted proxies keep working.
/// Proxies come from `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`.
pub fn client() -> ureq::Agent {
    agent(true)
}

/// [`client`], but also for the plain-HTTP servers tests run on this computer.
#[cfg(test)]
pub fn test_client() -> ureq::Agent {
    agent(false)
}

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
                .build(),
        )
        .build()
        .into()
}

/// GET an API endpoint and unwrap its `{code, msg, data}` envelope.
pub fn api_get<T: DeserializeOwned>(
    client: &ureq::Agent,
    server: Server,
    path: &str,
    report: &dyn Report,
) -> Result<T> {
    api_get_query(client, server, path, &[], report)
}

/// [`api_get`] with query parameters, which ureq encodes.
fn api_get_query<T: DeserializeOwned>(
    client: &ureq::Agent,
    server: Server,
    path: &str,
    query: &[(&str, &str)],
    report: &dyn Report,
) -> Result<T> {
    let url = format!("{}{path}", server.api());
    with_retries(report, || api_request(client, server, &url, query))
}

/// One attempt at an API request.
fn api_request<T: DeserializeOwned>(
    client: &ureq::Agent,
    server: Server,
    url: &str,
    query: &[(&str, &str)],
) -> Result<T> {
    // An HTTP error status may still carry the envelope, with the server's message.
    let mut response = client
        .get(url)
        .query_pairs(query.iter().copied())
        .config()
        .http_status_as_error(false)
        .build()
        .header(
            "Authorization",
            auth_header(server.tag(), launcher_version(), unix_time()),
        )
        .call()?;
    let status = response.status();
    let reply = match response.body_mut().read_json::<ApiResponse>() {
        Ok(reply) => reply,
        Err(_) if !status.is_success() => return Err(status_error(status, url.to_string())),
        Err(e) => return Err(e).with_context(|| format!("unexpected response from {url}")),
    };
    unwrap_reply(url, reply).map_err(|e| match status.is_success() {
        true => e,
        false => status_error(status, format!("{e:#}")),
    })
}

/// An error for an HTTP error status, described by `what`: the status says whether it may pass.
fn status_error(status: StatusCode, what: String) -> anyhow::Error {
    anyhow::Error::new(ureq::Error::StatusCode(status.as_u16())).context(what)
}

/// The `data` of a reply from `url`, or the server's error: `code` is checked before `data` is
/// read as `T`.
fn unwrap_reply<T: DeserializeOwned>(url: &str, reply: ApiResponse) -> Result<T> {
    if reply.code != 200 {
        bail!("{url}: server error {}: {}", reply.code, reply.msg);
    }
    if reply.data.is_null() {
        bail!("{url}: response has no data");
    }
    serde_json::from_value(reply.data).with_context(|| format!("unexpected response from {url}"))
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Reads the official launcher's current version from its update feed for `server`, to send
/// in signed requests as the official launcher does. If the feed can't be
/// read, requests carry `FALLBACK_LAUNCHER_VERSION`.
pub fn read_launcher_version(client: &ureq::Agent, server: Server, report: &dyn Report) {
    let url = server.launcher_feed();
    let version =
        read_feed(client, url).and_then(|feed| feed_version(&feed).context("no version in it"));
    match version {
        Ok(version) => {
            report.detail(&format!("Official launcher version {version}, from {url}"));
            let _ = LAUNCHER_VERSION.set(version);
        }
        Err(e) => report.detail(&format!(
            "Couldn't read {url}, so sending launcher version {FALLBACK_LAUNCHER_VERSION}: {e:#}"
        )),
    }
}

/// The text of the update feed at `url`, if it arrives within [`FEED_TIMEOUT`].
fn read_feed(client: &ureq::Agent, url: &str) -> Result<String> {
    let request = client
        .get(url)
        .config()
        .timeout_global(Some(FEED_TIMEOUT))
        .build();
    Ok(request.call()?.body_mut().read_to_string()?)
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

fn launcher_version() -> &'static str {
    LAUNCHER_VERSION
        .get()
        .map_or(FALLBACK_LAUNCHER_VERSION, String::as_str)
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

    use crate::test_util::{Recorder, serve};

    #[test]
    fn api_replies() {
        let url = "https://api.example/x";
        let reply = |json: &str| serde_json::from_str::<ApiResponse>(json).unwrap();
        let unwrap = |json: &str| unwrap_reply::<Cdn>(url, reply(json));

        let ok = unwrap(r#"{"code":200,"msg":"","data":{"primary_cdn":"a","back_up_cdn":"b"}}"#);
        assert_eq!(ok.unwrap().back_up_cdn, "b");
        // An error's data doesn't fit, but its message still comes through.
        let err = unwrap(r#"{"code":500,"msg":"try again later","data":{}}"#)
            .err()
            .unwrap();
        assert_eq!(
            err.to_string(),
            "https://api.example/x: server error 500: try again later"
        );
        let err = unwrap(r#"{"code":401}"#).err().unwrap();
        assert_eq!(err.to_string(), "https://api.example/x: server error 401: ");
        // Success without data, or with data of the wrong shape.
        let err = unwrap(r#"{"code":200,"msg":"ok"}"#).err().unwrap();
        assert!(err.to_string().ends_with("response has no data"), "{err:#}");
        let err = unwrap(r#"{"code":200,"data":{"primary_cdn":1}}"#)
            .err()
            .unwrap();
        assert!(
            err.to_string().starts_with("unexpected response"),
            "{err:#}"
        );
    }

    #[test]
    fn requests_are_retried() {
        let ok = r#"{"code":200,"data":{"primary_cdn":"a","back_up_cdn":"b"}}"#.as_bytes();
        let get = |responses| {
            let (url, server) = serve(responses);
            let report = Recorder::default();
            let result = with_retries(&report, || {
                api_request::<Cdn>(&test_client(), Server::EN, &url, &[])
            });
            // The server ends once every response is sent: each was asked for.
            let requests = server.join().unwrap().len();
            assert_eq!(report.warnings().len(), requests - 1);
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
            assert!(format!("{err:#}").contains("bad sign"), "{err:#}");
        }
        // So does the last attempt's error.
        let err = get(vec![("500 Internal Server Error", "", &failed[..]); 3]).unwrap_err();
        assert!(format!("{err:#}").contains("try later"), "{err:#}");
        // A connection that fails.
        let refused = test_client().get("http://127.0.0.1:1/").call().unwrap_err();
        assert!(may_pass(&refused.into()));
    }

    #[test]
    fn https_only() {
        require_https("the CDN", "https://cdn.example").unwrap();
        require_https("the CDN", "HTTPS://cdn.example/x").unwrap();
        for bad in ["http://cdn.example", "cdn.example", "", "ftp://cdn.example"] {
            let err = require_https("the CDN", bad).unwrap_err().to_string();
            assert!(err.contains("isn't HTTPS"), "{err}");
        }
        // The client itself refuses plain HTTP, redirects included, before connecting.
        let err = client().get("http://127.0.0.1:1/").call().unwrap_err();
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
        assert!(err.to_string().contains("timeout"), "{err:#}");
        assert!(started.elapsed() < FEED_TIMEOUT * 2);
    }

    /// Reads each server's real feed. Runs only when `LANCET_LIVE_TESTS` is set.
    #[test]
    fn live_launcher_feed() {
        if std::env::var_os("LANCET_LIVE_TESTS").is_none() {
            return;
        }
        let client = client();
        for server in Server::ALL {
            let feed = client
                .get(server.launcher_feed())
                .call()
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap();
            assert!(feed_version(&feed).is_some(), "{}: {feed}", server.name());
        }
    }
}
