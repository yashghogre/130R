//! Overpass fetching with on-disk caching and retry on HTTP 502.
//!
//! The importer shells out to `curl` so the workspace needs no TLS crate.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Public Overpass API interpreter endpoint used for fresh pulls.
pub const OVERPASS_ENDPOINT: &str = "https://overpass-api.de/api/interpreter";
/// Total attempts for one Overpass request (first try plus retries).
pub const FETCH_ATTEMPTS: usize = 4;
/// First retry waits this many seconds; each further retry doubles the wait.
const BACKOFF_BASE_SECONDS: u64 = 1;
/// Maximum duration of one `curl` Overpass request, in seconds.
const CURL_TIMEOUT_SECONDS: u64 = 180;

/// Status code and body returned by one HTTP attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    /// HTTP status code.
    pub status: u16,
    /// Response body as text.
    pub body: String,
}

/// A cached Overpass response together with the cache file it came from.
#[derive(Debug, Clone)]
pub struct CachedOverpass {
    /// Raw Overpass JSON text.
    pub body: String,
    /// Path of the cache file backing this response.
    pub path: PathBuf,
}

fn is_transient(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

/// Runs `attempt` until it returns HTTP 200 or a non-transient failure.
///
/// Transient statuses (502, 503, 504, 429) and transport errors are retried up
/// to `FETCH_ATTEMPTS` times. `sleep` receives the backoff in seconds.
pub fn fetch_with_retry<F, S>(mut attempt: F, mut sleep: S) -> Result<String, String>
where
    F: FnMut() -> Result<HttpReply, String>,
    S: FnMut(u64),
{
    let mut last_error = String::new();
    for try_index in 0..FETCH_ATTEMPTS {
        let retryable = match attempt() {
            Ok(reply) if reply.status == 200 => return Ok(reply.body),
            Ok(reply) if is_transient(reply.status) => {
                last_error = format!("Overpass returned HTTP {}", reply.status);
                true
            }
            Ok(reply) => {
                return Err(format!(
                    "Overpass returned HTTP {}: {}",
                    reply.status,
                    reply.body.trim().chars().take(200).collect::<String>()
                ));
            }
            Err(error) => {
                last_error = error;
                true
            }
        };
        if retryable && try_index + 1 < FETCH_ATTEMPTS {
            sleep(BACKOFF_BASE_SECONDS << try_index);
        }
    }
    Err(format!(
        "Overpass request failed after {FETCH_ATTEMPTS} attempts: {last_error}"
    ))
}

/// One Overpass POST request through `curl`.
pub fn curl_overpass(query: &str) -> Result<HttpReply, String> {
    let timeout = CURL_TIMEOUT_SECONDS.to_string();
    let data = format!("data={query}");
    let output = std::process::Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            &timeout,
            "-A",
            concat!("one30r-track-import/", env!("CARGO_PKG_VERSION")),
            "-H",
            "Accept: application/json",
            "-w",
            "\n%{http_code}",
            "--data-urlencode",
            &data,
            OVERPASS_ENDPOINT,
        ])
        .output()
        .map_err(|error| format!("failed to run curl: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "curl exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8(output.stdout).map_err(|_| "curl output is not UTF-8")?;
    let (body, code) = text
        .rsplit_once('\n')
        .ok_or("unexpected curl output (no status line)")?;
    let status = code
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("unexpected HTTP status from curl: {code:?}"))?;
    Ok(HttpReply {
        status,
        body: body.to_string(),
    })
}

/// Fetches an Overpass query through `curl`, retrying transient failures.
pub fn fetch_overpass(query: &str) -> Result<String, String> {
    fetch_with_retry(
        || curl_overpass(query),
        |seconds| std::thread::sleep(Duration::from_secs(seconds)),
    )
}

/// Returns the cached Overpass response for `file_name`, fetching it when the
/// file is missing, empty, or `refresh` is set.
pub fn load_or_fetch(
    cache_dir: &Path,
    file_name: &str,
    query: &str,
    refresh: bool,
) -> Result<CachedOverpass, String> {
    let path = cache_dir.join(file_name);
    if !refresh
        && let Ok(text) = fs::read_to_string(&path)
        && !text.trim().is_empty()
    {
        return Ok(CachedOverpass { body: text, path });
    }
    let body = fetch_overpass(query)?;
    fs::create_dir_all(cache_dir)
        .map_err(|error| format!("cannot create cache dir {}: {error}", cache_dir.display()))?;
    let tmp = cache_dir.join(format!("{file_name}.tmp"));
    fs::write(&tmp, &body).map_err(|error| format!("cannot write {}: {error}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|error| format!("cannot move cache file: {error}"))?;
    Ok(CachedOverpass { body, path })
}
